//! Compatibility for historical locations and interrupted snapshots.
//! Only test fixtures can construct and publish a legacy move.
pub(crate) mod connectors;
mod files;
mod records;
#[cfg(test)]
mod tests;

pub(crate) use records::historical_cwd;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use records::previous_session_cwds;

#[cfg(test)]
use super::{apply_relocation, DirOutcome, MigrationReport, PendingMigration, MIGRATABLE_DIRS};
use super::{BootstrapPointer, NoEndingHome};
use crate::error::{other, Result};
#[cfg(test)]
use crate::{
    platform::file_lock,
    workspace::{identity, vault},
};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::io::Write;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

fn exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn real(path: &Path, directory: bool) -> Result<()> {
    let meta = path.symlink_metadata()?;
    if files::redirect(&meta)
        || !(if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        })
    {
        return Err(other(format!(
            "目录或文件被重定向，迁移已中止：{}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
fn private_dir(path: &Path) -> io::Result<()> {
    let options = fs::DirBuilder::new();
    #[cfg(unix)]
    let options = {
        use std::os::unix::fs::DirBuilderExt;
        let mut options = options;
        options.mode(0o700);
        options
    };
    options.create(path)
}

#[cfg(test)]
fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

// rename() may silently replace even an unrelated empty directory on Unix.
#[cfg(test)]
fn publish(from: &Path, to: &Path) -> Result<()> {
    if exists(to)? {
        return Err(other(format!("目标已存在，未覆盖：{}", to.display())));
    }
    #[cfg(target_os = "macos")]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let name = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(other);
        let (a, b) = (name(from)?, name(to)?);
        // The two path buffers live through the call. RENAME_EXCL is atomic.
        if unsafe {
            libc::renameatx_np(
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_EXCL,
            )
        } != 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let name = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        let (a, b) = (name(from), name(to));
        // MoveFileW, unlike MoveFileExW with REPLACE_EXISTING, fails on a collision.
        if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(a.as_ptr(), b.as_ptr()) }
            == 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    fs::rename(from, to)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    target: PathBuf,
    nonce: Uuid,
    entries: BTreeMap<String, String>,
}

#[cfg(test)]
impl Journal {
    fn stage(&self) -> PathBuf {
        self.target
            .join(".access")
            .join(format!("noending-move-{}", self.nonce))
    }

    fn record(&self, journal: &Path) -> Result<()> {
        let tmp = journal.with_extension(self.nonce.to_string());
        let mut f = File::create_new(&tmp)?;
        f.write_all(&serde_json::to_vec(self)?)?;
        f.sync_all()?;
        drop(f);
        publish(&tmp, journal)?;
        sync_dir(journal.parent().unwrap())?;
        Ok(())
    }

    fn verify(&self, root: &Path) -> Result<()> {
        for (name, digest) in &self.entries {
            if files::digest(&root.join(name))? != *digest {
                return Err(other(format!("迁移副本已变化，原工作区仍保留：{name}")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
fn recover(journal: &Path, target: &Path) -> Result<()> {
    if !exists(journal)? {
        return Ok(());
    }
    real(journal, false)?;
    let pending: Journal = serde_json::from_slice(&fs::read(journal)?)
        .map_err(|_| other("搬迁记录不完整，未采用中转文件。请另选空目录。"))?;
    if pending.target != target
        || pending
            .entries
            .keys()
            .any(|name| name != vault::NAME && !MIGRATABLE_DIRS.contains(&name.as_str()))
    {
        return Err(other("搬迁记录与目标不符，保留两处数据。"));
    }
    let stage = pending.stage();
    real(&stage, true)?;
    for item in fs::read_dir(&stage)? {
        let item = item?;
        if !item
            .file_name()
            .to_str()
            .is_some_and(|name| pending.entries.contains_key(name))
        {
            return Err(other("中转副本出现未记录的内容，已保留。请另选空目录。"));
        }
    }
    for (name, digest) in &pending.entries {
        let staged = stage.join(name);
        let live = target.join(name);
        if exists(&staged)? {
            continue;
        }
        // Never withdraw an existing entry unless it is the exact entry published
        // by this specific interrupted move, including the identity of each inode.
        if !exists(&live)? || files::digest(&live)? != *digest {
            return Err(other(format!(
                "目标中的 {name} 已变化，无法自动恢复。请另选空目录。"
            )));
        }
        publish(&live, &staged)?;
    }
    pending.verify(&stage)?;
    sync_dir(target)?;
    fs::remove_file(journal)?;
    sync_dir(journal.parent().unwrap())?;
    fs::remove_dir_all(stage)?;
    Ok(())
}

#[cfg(test)]
fn check_pointer(plan: &PendingMigration) -> Result<()> {
    let (pointer, error) = BootstrapPointer::load(&plan.pointer_path);
    if error.is_some()
        || pointer
            .current_home
            .is_some_and(|root| !identity::same_location(&root, &plan.from.to_string_lossy()))
        || !pointer
            .pending_home
            .is_some_and(|root| identity::same_location(&root, &plan.to.to_string_lossy()))
    {
        return Err(other("存储位置计划已变化，请重新核对后再迁移。"));
    }
    Ok(())
}

#[cfg(test)]
fn overlap(a: &Path, b: &Path) -> bool {
    let (a, b) = (a.to_string_lossy(), b.to_string_lossy());
    identity::is_within(&a, &b) || identity::is_within(&b, &a)
}

// Windows canonicalize may add a verbatim prefix. Keep the workspace's
// normal spelling when comparing paths or persisting them for a future scan.
#[cfg(test)]
fn resolved(path: &Path) -> Result<PathBuf> {
    let physical = path.canonicalize()?;
    #[cfg(windows)]
    {
        let name = physical
            .to_str()
            .and_then(identity::normalize_path)
            .ok_or_else(|| other("存储目录编码无效"))?;
        Ok(PathBuf::from(name))
    }
    #[cfg(not(windows))]
    Ok(physical)
}

#[cfg(test)]
fn check_locks(home: &NoEndingHome) -> Result<()> {
    for rel in [".access", ".access/lock", ".access/background.lock"] {
        let path = home.root.join(rel);
        if exists(&path)? {
            real(&path, rel == ".access")?;
        }
    }
    Ok(())
}

fn journal_path(source: &Path, target: &Path) -> PathBuf {
    source.join(".access").join(format!(
        "move-{}.json",
        crate::agent::document_hash(target.as_os_str().as_encoded_bytes())
    ))
}

/// If recovery stopped because a published entry changed, the next launch
/// still uses the source. Keep the other copy outside terminal grants, even
/// when the user later picks a different empty directory for a fresh move.
pub(crate) fn protected_homes(home: &NoEndingHome) -> Result<std::collections::BTreeSet<PathBuf>> {
    let mut roots = records::previous_homes(home)?;
    let access = home.root.join(".access");
    if exists(&access)? {
        real(&access, true)?;
        for item in fs::read_dir(&access)? {
            let entry = item?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("move-") || !name.ends_with(".json") {
                continue;
            }
            let Ok(record) = serde_json::from_reader::<_, Journal>(files::input(&entry.path())?)
            else {
                continue;
            };
            if record.target.is_absolute()
                && journal_path(&home.root, &record.target) == entry.path()
            {
                roots.insert(record.target);
            }
        }
    }
    Ok(roots)
}

#[cfg(test)]
pub(super) fn run(
    plan: &PendingMigration,
    from: &NoEndingHome,
    to: &NoEndingHome,
    reserve: impl FnOnce(&NoEndingHome) -> Result<()>,
    report: &mut MigrationReport,
) -> Result<()> {
    check_pointer(plan)?;
    let source = from.root.canonicalize()?;
    // Resolve the nearest existing parent before creating any target or lock.
    let ancestor = to
        .root
        .ancestors()
        .find(|p| p.exists())
        .ok_or_else(|| other("目标磁盘不可用"))?;
    if overlap(&from.root, &to.root) || ancestor.canonicalize()?.starts_with(&source) {
        return Err(other("源和目标存储目录不能相同或互相包含。"));
    }
    if exists(&to.root)? {
        real(&to.root, true)?;
    }
    fs::create_dir_all(&to.root)?;
    let target = to.root.canonicalize()?;
    if overlap(&source, &target) {
        return Err(other("两个存储目录实际指向相同或嵌套的位置。"));
    }
    check_locks(from)?;
    check_locks(to)?;
    reserve(to)?;
    let _old = file_lock::exclusive(&from.access_lock_path()?)
        .map_err(|e| other(format!("当前目录仍在使用，迁移未执行：{e}")))?;
    let _new = file_lock::exclusive(&to.access_lock_path()?)
        .map_err(|e| other(format!("目标目录仍在使用，迁移未执行：{e}")))?;
    check_pointer(plan)?;
    if !from.db_path.try_exists()? {
        return Err(other("原数据库不存在，不能建立空工作区代替原工作区。"));
    }
    real(&from.db_path, false)?;
    let journal = journal_path(&source, &target);
    recover(&journal, &target)?;
    // A power failure before the complete journal was durably installed leaves
    // no proof that an apparent staging directory belongs to us.
    for entry in fs::read_dir(target.join(".access"))? {
        if entry?
            .file_name()
            .to_string_lossy()
            .starts_with("noending-move-")
        {
            return Err(other(
                "目标包含尚未核验的中转副本，已完整保留。请另选空目录。",
            ));
        }
    }
    for entry in fs::read_dir(&target)? {
        let entry = entry?;
        if entry.file_name() != ".access" && entry.file_name() != ".DS_Store" {
            return Err(other("目标存储目录已有内容，请选择空目录。"));
        }
    }
    #[cfg(target_os = "macos")]
    let managed = vault::mac::managed_layout(from)?;
    #[cfg(not(target_os = "macos"))]
    let managed = false;
    let mut receipt = Journal {
        target: target.clone(),
        nonce: Uuid::new_v4(),
        entries: BTreeMap::new(),
    };
    let stage = receipt.stage();
    private_dir(&stage)?;
    let result = (|| {
        let staged = NoEndingHome::new(
            stage.to_str().ok_or_else(|| other("目标路径编码无效"))?,
            None,
        )
        .ok_or_else(|| other("目标路径无效"))?;
        let mut snapshot = files::copy(from, &staged, report)?;
        #[cfg(target_os = "macos")]
        if managed || !cfg!(debug_assertions) {
            vault::mac::migrate(&staged)?;
            // This lock belongs to the unpublished private stage alone.
            fs::remove_file(stage.join(".access/lock"))?;
            fs::remove_dir(stage.join(".access"))?;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = managed;
        records::rebind(from, &staged, to, &mut snapshot)?;
        for name in MIGRATABLE_DIRS.into_iter().chain([vault::NAME]) {
            let file = stage.join(name);
            if exists(&file)? {
                receipt
                    .entries
                    .insert(name.to_string(), files::digest(&file)?);
            }
        }
        sync_dir(&stage)?;
        receipt.record(&journal)?;
        for name in receipt.entries.keys() {
            publish(&stage.join(name), &target.join(name))?;
        }
        sync_dir(&target)?;
        receipt.verify(&target)?;
        for entry in fs::read_dir(&target)? {
            let name = entry?.file_name();
            if name != ".access"
                && name != ".DS_Store"
                && !name
                    .to_str()
                    .is_some_and(|n| receipt.entries.contains_key(n))
            {
                return Err(other("目标目录中出现其他文件，请另选空目录。"));
            }
        }
        snapshot.verify()?;
        check_pointer(plan)?;
        if to.root.canonicalize()? != target || from.root.canonicalize()? != source {
            return Err(other("迁移过程中目录指向已变化，未切换。"));
        }
        apply_relocation(plan)?;
        Ok(())
    })();
    if let Err(error) = result {
        if exists(&journal)? {
            recover(&journal, &target)?;
        } else {
            let _ = fs::remove_dir_all(stage);
        }
        return Err(error);
    }
    // Pointer publication is the commit. Cleanup failure cannot select the old Home.
    if fs::remove_file(journal).is_ok() {
        let _ = fs::remove_dir(stage);
    }
    report.notes.push(format!(
        "存储位置已切换。原目录保留迁移时的副本：{}",
        from.root.display()
    ));
    Ok(())
}
