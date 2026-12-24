//! An upgrade is tentative until the new desktop can accept work. The old
//! helper owns the backup and the rollback decision, never a client request.
use super::*;
use crate::{platform::file_lock, storage::schema};
use rusqlite::{
    backup::{Backup, StepResult},
    Connection, OpenFlags,
};
use std::fs::File;

const ATTEMPT: &str = "--noending-upgrade-start=";

// This is a process-local launch argument, never inherited by a terminal.
pub(crate) fn trial() -> bool {
    attempt_id().is_some()
}

fn attempt_id() -> Option<String> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    let arg = if first == login::ARG {
        args.next()?
    } else {
        first
    };
    let id = arg.to_str()?.strip_prefix(ATTEMPT)?;
    (args.next().is_none() && uuid::Uuid::parse_str(id).is_ok()).then(|| id.to_owned())
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Attempt {
    helper: ProcessIdentity,
    build: String,
    id: String,
}

fn marker(path: &Path) -> PathBuf {
    path.with_extension("upgrade-pending")
}

fn read(path: &Path) -> Result<Option<Attempt>> {
    let path = marker(path);
    if !path.try_exists()? {
        return Ok(None);
    }
    ordinary(&path)?;
    // A Windows Home can expose data through the managed vault junction.
    let physical = path.canonicalize()?;
    Ok(Some(serde_json::from_slice(&file_lock::read_control(
        &physical,
    )?)?))
}

// Called under the existing database open lock. Unrelated CLI/MCP processes
// must not migrate, write, or observe the tentative schema.
/// Only the matching, still uncommitted desktop trial may consume a
/// build-time conversion. A launch argument by itself is not admission.
pub(crate) fn admit(path: &Path) -> Result<bool> {
    if let Some(attempt) = read(path)? {
        if !attempt.helper.is_live() {
            // A dead helper can no longer roll anything back. Keep its backup
            // and let the ordinary schema gate decide whether opening is safe.
            if trial() && !accepting() {
                return Err(other("升级助手已退出，取消试启动"));
            }
            fs::remove_file(marker(path))?;
            return Ok(false);
        }
        if !attempt.matches() {
            return Err(other("工作区正在升级，请待后台就绪后重试。"));
        }
        return Ok(!accepting());
    } else if trial() && !accepting() {
        return Err(other("工作区与升级记录不匹配，未打开数据库"));
    }
    Ok(false)
}

impl Attempt {
    fn matches(&self) -> bool {
        attempt_id().as_ref() == Some(&self.id) && service::build_id() == self.build
    }
}

static COMMITTED: AtomicBool = AtomicBool::new(false);

pub(crate) fn accepting() -> bool {
    COMMITTED.load(Ordering::Acquire)
}

pub(crate) fn commit(home: &NoEndingHome) -> Result<()> {
    if !trial() {
        return Ok(());
    }
    confirm(home, |a| a.matches())?;
    COMMITTED.store(true, Ordering::Release);
    Ok(())
}

fn confirm(home: &NoEndingHome, matches: impl FnOnce(&Attempt) -> bool) -> Result<()> {
    let _open = file_lock::exclusive_wait(
        &home.db_path.with_extension("open.lock"),
        Duration::from_secs(5),
    )?;
    let path = &home.db_path;
    if !read(path)?.is_some_and(|a| matches(&a) && a.helper.is_live()) {
        return Err(other("无法确认本次升级交接，未开放工作区。"));
    }
    fs::remove_file(marker(path))?;
    Ok(())
}

pub(super) struct Exclusive {
    #[cfg(windows)]
    _vault: Vec<File>,
    _access: File,
    _open: File,
}

impl Exclusive {
    // Caller holds the service handoff lock. A stopped desktop alone is
    // insufficient: a standalone client can still own the Home.
    pub(super) fn acquire(home: &NoEndingHome) -> Result<Self> {
        if service::owner(home).map_err(other)? {
            return Err(other("后台仍在运行，未覆盖工作区"));
        }
        let _access = file_lock::exclusive_wait(&home.access_lock_path()?, Duration::from_secs(5))?;
        #[cfg(windows)]
        let _vault = crate::workspace::vault::windows::validate(&home.root)?;
        let _open = file_lock::exclusive_wait(
            &home.db_path.with_extension("open.lock"),
            Duration::from_secs(5),
        )?;
        Ok(Self {
            _access,
            _open,
            #[cfg(windows)]
            _vault,
        })
    }
}

fn open(path: &Path, flags: OpenFlags) -> Result<Connection> {
    if !ordinary(path)?.is_file() {
        return Err(other("升级数据库路径无效"));
    }
    Ok(Connection::open_with_flags(path, flags)?)
}
fn validate(c: &Connection) -> Result<()> {
    if c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? != "ok"
        || c.prepare("PRAGMA foreign_key_check")?.exists([])?
    {
        return Err(other("升级数据库完整性检查失败"));
    }
    Ok(())
}

fn identity(c: &Connection) -> Result<(i64, i64, String, String)> {
    Ok(c.query_row(
        "SELECT application_id,user_version,
        (SELECT value FROM settings WHERE key='database.baseline'),
        (SELECT value FROM settings WHERE key='database.definition')
        FROM pragma_application_id,pragma_user_version",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?)
}

fn copy_database(source: &Connection, dest: &mut Connection) -> Result<()> {
    // SQLite owns the transaction and WAL, including rollback on BUSY or I/O failure.
    match Backup::new(source, dest)?.step(-1)? {
        StepResult::Done => Ok(()),
        _ => Err(other("数据库正在使用，未完成升级快照复制")),
    }
}

fn snapshot(source: &Connection, home: &NoEndingHome, label: &str) -> Result<PathBuf> {
    let file = tempfile::Builder::new()
        .prefix(label)
        .suffix(".sqlite")
        .tempfile_in(&home.runtime_dir)?
        .into_temp_path();
    let mut dest = open(&file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    copy_database(source, &mut dest)?;
    dest.pragma_update(None, "journal_mode", "DELETE")?;
    drop(dest);
    File::options().write(true).open(&file)?.sync_all()?;
    Ok(file.keep().map_err(|e| e.error)?)
}

pub(super) struct RestorePoint {
    path: PathBuf,
    digest: String,
    attempt: Attempt,
    pub(super) previous_digest: String,
}

impl RestorePoint {
    pub(super) fn create(
        home: &NoEndingHome,
        build: &str,
        previous_digest: String,
        _lock: &Exclusive,
    ) -> Result<Self> {
        let source = open(&home.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let path = snapshot(&source, home, "pre-upgrade-")?;
        let check = open(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate(&check)?;
        schema::open_or_create(&check)?;
        if identity(&check)? != identity(&source)? {
            return Err(other("备份与工作区不一致"));
        }
        let digest = service::fingerprint(&path)?;
        let attempt = Attempt {
            helper: ProcessIdentity::for_pid(std::process::id())
                .ok_or_else(|| other("无法核验升级进程"))?,
            build: build.into(),
            id: crate::storage::new_id(),
        };
        let mut tmp = tempfile::NamedTempFile::new_in(
            home.db_path.parent().ok_or_else(|| other("缺少数据目录"))?,
        )?;
        serde_json::to_writer(tmp.as_file_mut(), &attempt)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(marker(&home.db_path))
            .map_err(|e| e.error)?;
        Ok(Self {
            path,
            digest,
            attempt,
            previous_digest,
        })
    }

    pub(super) fn configure(&self, cmd: &mut Command) {
        cmd.arg(format!("{ATTEMPT}{}", self.attempt.id));
    }

    pub(super) fn pending(&self, home: &NoEndingHome) -> Result<bool> {
        Ok(read(&home.db_path)?.as_ref() == Some(&self.attempt))
    }

    pub(super) fn disarm(&self, home: &NoEndingHome, _lock: &Exclusive) -> Result<()> {
        if !self.pending(home)? {
            return Err(other("升级已确认或交接标识变化，保留现场"));
        }
        fs::remove_file(marker(&home.db_path))?;
        Ok(())
    }

    pub(super) fn rollback(&self, home: &NoEndingHome, _lock: &Exclusive) -> Result<()> {
        if !self.pending(home)? {
            return Err(other("升级已确认或交接标识变化，拒绝回滚"));
        }
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sidecar = self.path.as_os_str().to_owned();
            sidecar.push(suffix);
            if Path::new(&sidecar).try_exists()? {
                return Err(other("升级备份存在额外日志文件，拒绝回滚"));
            }
        }
        if service::fingerprint(&self.path)? != self.digest {
            return Err(other("升级备份已变化，拒绝回滚"));
        }
        let saved = open(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate(&saved)?;
        schema::open_or_create(&saved)?;
        let mut live = open(&home.db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        // SQLite's exclusive locking mode also detects a live SQLite client
        // outside NoEnding before we take the failure snapshot.
        live.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        live.execute_batch("BEGIN EXCLUSIVE; COMMIT;")?;
        let old = identity(&saved)?;
        let current = identity(&live)?;
        if current.0 != old.0 || current.2 != old.2 || current.1 < old.1 {
            return Err(other("工作区数据库身份或版本异常，拒绝回滚"));
        }
        if current != old {
            snapshot(&live, home, "failed-upgrade-")?;
            live.pragma_update(None, "synchronous", "FULL")?;
            copy_database(&saved, &mut live)?;
        }
        validate(&live)?;
        if identity(&live)? != old {
            return Err(other("恢复后数据库版本不匹配"));
        }
        schema::open_or_create(&live)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
