//! NTFS junctions preserve existing database and connector paths. All renames
//! stay on the same volume and refuse replacement. Only the desktop may move
//! a directory. A shared CLI/MCP opener never fills a gap after interruption.
use super::{NAME, PARTS};
use crate::{
    error::{other, Result},
    platform::file_lock,
    workspace::home::{NoEndingHome, DB_FILE_NAME},
};
use std::{
    fs, io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::Duration,
};
use windows_sys::Win32::Storage::FileSystem::*;

const READY: &str = ".noending-v1";
const PENDING: &str = ".noending-preparing";

fn meta(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn ordinary(path: &Path, dir: bool) -> Result<bool> {
    let Some(m) = meta(path)? else {
        return Ok(false);
    };
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !(if dir { m.is_dir() } else { m.is_file() })
    {
        return Err(other(format!(
            "存储路径类型不符或被重定向：{}",
            path.display()
        )));
    }
    Ok(true)
}

fn points_to(link: &Path, dest: &Path) -> bool {
    let Ok(target) = link.read_link() else {
        return false;
    };
    let Some(path) = dest.to_str() else {
        return false;
    };
    target == dest || target == Path::new(path.strip_prefix(r"\\?\").unwrap_or(path))
}

pub(super) fn alias(root: &Path, old: &str, name: &str) -> bool {
    let Ok(base) = root.canonicalize() else {
        return false;
    };
    let vault = base.join(NAME);
    let dest = vault.join(name);
    let link = base.join(old);
    ordinary(&vault, true).ok() == Some(true)
        && (ordinary(&vault.join(READY), false).ok() == Some(true)
            || ordinary(&vault.join(PENDING), false).ok() == Some(true))
        && ordinary(&dest, true).ok() == Some(true)
        && points_to(&link, &dest)
        && link.canonicalize().is_ok_and(|actual| actual == dest)
}

// Older installations published this junction. Recognize it only for the
// terminal fence. Never create it or include it in new vault migrations.
pub(crate) fn legacy_teams_alias(root: &Path) -> io::Result<bool> {
    let path = root.join("teams");
    let Some(info) = meta(&path)? else {
        return Ok(false);
    };
    if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(false);
    }
    if junction::exists(&path)? && alias(root, "teams", "teams") {
        return Ok(true);
    }
    Err(io::ErrorKind::InvalidInput.into())
}

// Validate before taking a shared lock as well, so opening the lock itself
// cannot follow an unexpected junction out of the Home.
pub(crate) fn check_lock(root: &Path) -> Result<()> {
    let access = root.join(".access");
    if ordinary(&access, true)? {
        ordinary(&access.join("lock"), false)?;
    }
    Ok(())
}

// Pin both names while the app or a CLI owns the Home. Opening the
// reparse point itself without write/delete sharing prevents retargeting.
fn pin(path: &Path, link: bool) -> io::Result<fs::File> {
    let handle = fs::File::options()
        // Attribute-only opens do not participate in Windows share checks.
        .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .share_mode(if link {
            FILE_SHARE_READ
        } else {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        })
        .open(path)?;
    let meta = handle.metadata()?;
    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0) != link
        || !link && !meta.is_dir()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(handle)
}

pub(crate) fn validate(root: &Path) -> Result<Vec<fs::File>> {
    let mut pins = Vec::new();
    let vault = root.join(NAME);
    let exists = ordinary(&vault, true)?;
    if !exists || (!ordinary(&vault.join(READY), false)? && !ordinary(&vault.join(PENDING), false)?)
    {
        // An unmarked legacy Home must not silently follow a foreign link.
        ordinary(&root.join("runtime"), true)?;
        for (old, _) in PARTS {
            ordinary(&root.join(old), true)?;
        }
        if exists && !root.join("data").try_exists()? && vault.join("data").try_exists()? {
            return Err(other("缺少存储目录标记，已保留原数据库。"));
        }
        return Ok(pins);
    }
    if ordinary(&vault.join(PENDING), false)? {
        return Err(other("存储目录整理尚未完成，请先启动正式桌面应用恢复。"));
    }

    pins.push(pin(&vault, false)?);
    pins.push(pin(&root.join("runtime"), false)?);
    ordinary(&root.join("agents"), true)?;
    for (old, name) in PARTS {
        if old == "role-templates"
            && meta(&root.join(old))?.is_none()
            && meta(&vault.join(name))?.is_none()
        {
            continue;
        }
        pins.push(pin(&root.join(old), true)?);
        pins.push(pin(&vault.join(name), false)?);
        if !alias(root, old, name) {
            return Err(other(format!(
                "存储目录联接缺失或不可信，已停止打开：{old}"
            )));
        }
    }
    ordinary(&vault.join("data").join(DB_FILE_NAME), false)?;
    Ok(pins)
}

fn publish(from: &Path, to: &Path) -> io::Result<()> {
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    // SAFETY: both paths are NUL terminated and live until the call returns.
    if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

struct Part {
    src: PathBuf,
    dest: PathBuf,
    stage: PathBuf,
}

pub(crate) fn prepare(home: &NoEndingHome) -> Result<Option<&'static str>> {
    fs::create_dir_all(&home.root)?;
    ordinary(&home.root, true)?;
    check_lock(&home.root)?;
    let root = home.root.canonicalize()?;
    let _root = pin(&root, false)?;
    let vault = root.join(NAME);
    let pending = vault.join(PENDING);
    let ready = vault.join(READY);
    if ordinary(&vault, true)? && ordinary(&ready, false)? {
        validate(&root)?;
        return Ok(None);
    }
    let _lock =
        match file_lock::exclusive_wait(&home.access_lock_path()?, Duration::from_millis(200)) {
            Ok(lock) => lock,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let _shared = home.acquire_access()?;
                if !ordinary(&home.db_path, false)? {
                    return Err(other("工作区正在使用且原数据库不可用。"));
                }
                return Ok(Some("工作区正在使用，暂时沿用原目录，下次启动再整理。"));
            }
            Err(e) => return Err(e.into()),
        };
    let exists = ordinary(&vault, true)?;
    if exists && ordinary(&ready, false)? {
        validate(&root)?;
        return Ok(None);
    }
    let recovering = exists && ordinary(&pending, false)?;
    if exists && !recovering && fs::read_dir(&vault)?.next().is_some() {
        return Err(other("vault 中已有未识别的文件，未覆盖。"));
    }
    ordinary(&root.join("agents"), true)?;
    ordinary(&root.join("runtime"), true)?;
    let mut work = Vec::new();
    for (old, name) in PARTS {
        let src = root.join(old);
        let dest = vault.join(name);
        let stage = vault.join(format!(".link-{name}"));
        if recovering && alias(&root, old, name) {
            continue;
        }
        let source = ordinary(&src, true)?;
        let target = ordinary(&dest, true)?;
        if target && (source || !recovering) || meta(&stage)?.is_some() && !points_to(&stage, &dest)
        {
            return Err(other(format!("档案目录位置冲突，已保留两处数据：{old}")));
        }
        if old == "role-templates" && !source && !target {
            continue;
        }
        if old == "data" {
            if recovering && !target && !source {
                return Err(other("无法确认原数据目录，已停止恢复。"));
            }
            let dir = if target { &dest } else { &src };
            ordinary(&dir.join(DB_FILE_NAME), false)?;
        }
        work.push(Part { src, dest, stage });
    }
    if !exists {
        fs::create_dir(&vault)?;
    }
    let _vault = pin(&vault, false)?;
    fs::create_dir_all(root.join("runtime"))?;
    let _runtime = pin(&root.join("runtime"), false)?;
    if !recovering {
        // Establish the source even on first launch. Recovery must never
        // invent a data directory when both names are missing.
        fs::create_dir_all(root.join("data"))?;
        fs::File::create_new(&pending)?.sync_all()?;
    }
    for Part { src, dest, stage } in work {
        if meta(&stage)?.is_none() {
            junction::create(&dest, &stage)?;
        }
        if !points_to(&stage, &dest) {
            return Err(other("临时目录联接发生变化。"));
        }
        if !ordinary(&dest, true)? {
            if ordinary(&src, true)? {
                publish(&src, &dest)?;
            } else {
                fs::create_dir(&dest)?;
            }
        }
        publish(&stage, &src)?;
    }
    publish(&pending, &ready)?;
    validate(&root)?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Db;

    fn fixture() -> (tempfile::TempDir, NoEndingHome) {
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().join("工作区").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        Db::open(&home.db_path)
            .unwrap()
            .set_setting("check", "before")
            .unwrap();
        (tmp, home)
    }

    #[test]
    fn vault_preserves_database_pairing_and_live_shared_clients() {
        let (_tmp, home) = fixture();
        let root = &home.root;
        for part in ["agents/member", "runtime/remote", "project"] {
            fs::create_dir_all(root.join(part)).unwrap();
            fs::write(root.join(part).join("file"), part).unwrap();
        }
        let _client = home.acquire_access().unwrap();
        assert!(prepare(&home).unwrap().is_some());
        assert!(!root.join(NAME).exists());
        drop(_client);
        for _ in 0..2 {
            assert!(prepare(&home).unwrap().is_none());
            home.ensure_dirs().unwrap();
            let db = Db::open(&home.db_path).unwrap();
            assert_eq!(db.get_setting("check").unwrap().as_deref(), Some("before"));
            for (old, new) in [
                ("data", "vault/data"),
                ("runtime/remote", "vault/remote"),
                ("agents/member", "agents/member"),
                ("project", "project"),
            ] {
                assert_eq!(
                    root.join(old).canonicalize().unwrap(),
                    root.canonicalize().unwrap().join(new)
                );
                assert_eq!(
                    crate::workspace::vault::physical(root, Path::new(old)),
                    root.join(new)
                );
                if old != "data" {
                    assert_eq!(
                        fs::read_to_string(root.join(new).join("file")).unwrap(),
                        old
                    );
                }
            }
            assert!(meta(&root.join("role-templates")).unwrap().is_none());
        }
    }

    #[test]
    fn interrupted_vault_never_creates_a_second_database_or_adopts_a_redirect() {
        let (tmp, home) = fixture();
        let vault = home.root.join(NAME);
        fs::create_dir(&vault).unwrap();
        fs::write(vault.join("unknown"), b"keep").unwrap();
        assert!(prepare(&home).is_err());
        assert!(home.db_path.is_file());
        fs::File::create_new(vault.join(PENDING)).unwrap();
        let saved = home.root.join("saved");
        publish(&home.data_dir, &saved).unwrap();
        assert!(prepare(&home).is_err());
        assert!(!home.data_dir.exists() && !vault.join("data").exists());
        publish(&saved, &home.data_dir).unwrap();
        publish(&home.data_dir, &vault.join("data")).unwrap();
        assert!(home.ensure_dirs().is_err());
        assert!(home.acquire_access().is_err());
        assert!(!home.data_dir.exists());
        prepare(&home).unwrap();
        assert_eq!(
            Db::open(&home.db_path)
                .unwrap()
                .get_setting("check")
                .unwrap()
                .as_deref(),
            Some("before")
        );
        let other = tmp.path().join("outside");
        fs::create_dir(&other).unwrap();
        let client = home.acquire_access().unwrap();
        assert!(fs::remove_dir(&home.data_dir).is_err());
        drop(client);
        fs::remove_dir(&home.data_dir).unwrap();
        junction::create(&other, &home.data_dir).unwrap();
        assert!(prepare(&home).is_err());
        assert!(home.ensure_dirs().is_err());
        assert!(home.acquire_access().is_err());
        assert!(other.read_dir().unwrap().next().is_none());
        assert_eq!(fs::read(vault.join("unknown")).unwrap(), b"keep");
    }
}
