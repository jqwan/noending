//! Only durable, application-owned entries cross the boundary. Walk real
//! directories only. Recreate Skill links as links, never copy their targets.
use super::*;
#[cfg(test)]
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::collections::BTreeSet;

#[cfg(all(test, unix))]
type SharedFiles = BTreeMap<(u64, u64), Vec<(PathBuf, PathBuf)>>;

pub(super) fn redirect(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

#[cfg(test)]
fn children(path: &Path) -> Result<Vec<PathBuf>> {
    let mut entries = fs::read_dir(path)?
        .map(|e| e.map(|v| v.path()))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    Ok(entries)
}

pub(super) fn input(path: &Path) -> Result<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let f = options.open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || redirect(&meta) {
        return Err(other("迁移来源不是普通文件。"));
    }
    Ok(f)
}

#[cfg(test)]
fn hash_entry(path: &Path, hash: &mut Sha256) -> Result<()> {
    let meta = path.symlink_metadata()?;
    hash.update(path.file_name().unwrap().as_encoded_bytes());
    hash.update([0]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hash.update(meta.dev().to_be_bytes());
        hash.update(meta.ino().to_be_bytes());
        hash.update(meta.mode().to_be_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        hash.update(meta.creation_time().to_be_bytes());
        hash.update(meta.file_attributes().to_be_bytes());
    }
    if redirect(&meta) {
        hash.update(b"L");
        hash.update(path.read_link()?.as_os_str().as_encoded_bytes());
        hash.update([0]);
    } else if meta.is_dir() {
        hash.update(b"D");
        for child in children(path)? {
            hash_entry(&child, hash)?;
        }
        hash.update(b"E");
    } else if meta.is_file() {
        hash.update(b"F");
        hash.update(meta.len().to_be_bytes());
        io::copy(&mut input(path)?, hash)?;
    } else {
        return Err(other("中转目录出现了非常规文件。"));
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn digest(path: &Path) -> Result<String> {
    let mut h = Sha256::new();
    hash_entry(path, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}

// A terminal's private HOME also contains temporary credentials, trust files,
// sockets and links to external tool resources. Only retain native histories.
#[cfg(test)]
fn persistent(rel: &Path) -> bool {
    if let Ok(tail) = rel.strip_prefix("runtime") {
        return tail.as_os_str().is_empty()
            || tail == Path::new("stop-on-window-close")
            || tail.starts_with("cli-requests")
            || tail.starts_with("remote/requests")
            || tail == Path::new("remote")
            || tail == Path::new("remote/clients.json")
            || tail == Path::new("remote/devices.json")
            || tail == Path::new("remote/peers.json");
    }
    if let Ok(tail) = rel.strip_prefix("data") {
        if tail.extension().is_some_and(|s| s == "tmp") && tail.parent() == Some(Path::new("")) {
            return false;
        }
        return !matches!(
            tail.to_str(),
            Some(
                "noending.open.lock"
                    | "noending.db-shm"
                    | "desktop-connector"
                    | "zcode-mailbox-plugin"
            )
        );
    }
    if let Ok(tail) = rel.strip_prefix("terminal-state") {
        let mut it = tail.components();
        let Some(id) = it.next() else {
            return true;
        };
        let item = it.as_path();
        if Uuid::parse_str(&id.as_os_str().to_string_lossy()).is_err() {
            return false;
        }
        if item.as_os_str().is_empty() || item == Path::new(".noending-transcript.json") {
            return true;
        }
        return [
            "home/.pi/agent/sessions",
            "home/.codex/sessions",
            "home/.codex/archived_sessions",
            "home/.claude/projects",
            "home/.gemini/antigravity-cli/conversations",
            "home/.gemini/antigravity-cli/brain",
        ]
        .iter()
        .any(|root| item.starts_with(root) || Path::new(root).starts_with(item));
    }
    true
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct Snapshot {
    locks: Vec<File>,
    archives: BTreeSet<String>,
    originals: Vec<(PathBuf, fs::Metadata)>,
    #[cfg(unix)]
    linked: SharedFiles,
    #[cfg(target_os = "macos")]
    pub(super) unreported: BTreeMap<(u64, u64), Vec<PathBuf>>,
}

#[cfg(test)]
impl Snapshot {
    // Raw transcripts and personal files can also have writers outside the
    // app. Detect a change even after copying a file but before publication.
    pub(super) fn verify(&self) -> Result<()> {
        for (path, before) in &self.originals {
            let after = path.symlink_metadata()?;
            if !unchanged(before, &after)? {
                return Err(other(format!(
                    "迁移期间来源有变化，未切换：{}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    fn copy_entry(&mut self, home: &NoEndingHome, rel: &Path, dst: &Path) -> Result<()> {
        if !persistent(rel) {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        let src = vault::physical(&home.root, rel);
        #[cfg(not(target_os = "macos"))]
        let src = home.root.join(rel);
        let meta = src.symlink_metadata()?;
        let name = rel.file_name().unwrap();
        if rel.parent() == Some(Path::new("agents"))
            && !self.archives.contains(name.to_string_lossy().as_ref())
        {
            // An ordinary project under agents/ isn't an archive merely by location.
            return Ok(());
        }
        self.originals.push((src.clone(), meta.clone()));
        if redirect(&meta) {
            let in_archive = rel.strip_prefix("agents").ok().map(|tail| {
                let mut parts = tail.components();
                parts.next();
                parts.as_path()
            });
            if in_archive.and_then(Path::parent).is_some_and(|dir| {
                [
                    ".agents/skills",
                    ".pi/skills",
                    ".claude/skills",
                    ".workbuddy/skills",
                ]
                .iter()
                .any(|name| dir == Path::new(name))
            }) {
                let link = src.read_link()?;
                if link.is_absolute() {
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(link, dst)?;
                    #[cfg(windows)]
                    if std::os::windows::fs::symlink_dir(&link, dst).is_err() {
                        junction::create(link, dst)?;
                    }
                    return Ok(());
                }
            }
            return Err(other(format!(
                "遇到无法确认的链接，未迁移：{}",
                src.display()
            )));
        }
        if meta.is_dir() {
            private_dir(dst)?;
            if rel.parent() == Some(Path::new("terminal-state")) {
                let lock = src.join(".noending-terminal.lock");
                if exists(&lock)? {
                    real(&lock, false)?;
                    self.locks.push(
                        file_lock::exclusive(&lock)
                            .map_err(|_| other("隔离终端仍在运行，请先完全退出。"))?,
                    );
                    // A fresh inode remains the scanner's stage marker, not an inherited lease.
                    File::create_new(dst.join(".noending-terminal.lock"))?.sync_all()?;
                }
            }
            for child in children(&src)? {
                let part = child.file_name().unwrap();
                self.copy_entry(home, &rel.join(part), &dst.join(part))?;
            }
            sync_dir(dst)?;
            return Ok(());
        }
        if !meta.is_file() {
            return Err(other(format!("无法搬迁特殊文件：{}", src.display())));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() > 1 {
                if !rel.starts_with("terminal-state")
                    || rel.extension().is_none_or(|ext| ext != "jsonl")
                {
                    return Err(other(format!(
                        "拒绝搬迁未经核验的硬链接：{}",
                        src.display()
                    )));
                }
                self.linked
                    .entry((meta.dev(), meta.ino()))
                    .or_default()
                    .push((src, dst.to_owned()));
                return Ok(());
            }
        }
        if rel.parent() == Some(Path::new("data")) && rel.extension().is_some_and(|x| x == "json") {
            if let Some(clean) = crate::external_session::trusted_launch::relocated_authorization(
                home,
                rel,
                &input(&src)?,
            )? {
                let mut target = File::create_new(dst)?;
                target.write_all(&clean)?;
                target.set_permissions(meta.permissions())?;
                target.sync_all()?;
                return Ok(());
            }
        }
        copy_file(&src, dst, &meta)
    }

    #[cfg(unix)]
    fn share_histories(&mut self, from: &NoEndingHome) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        for paths in self.linked.values() {
            let (src, first) = &paths[0];
            let meta = src.symlink_metadata()?;
            if meta.nlink() == paths.len() as u64 {
                // All names are in this snapshot. Copy the head once, even
                // across volumes, and reconstitute only the internal aliases.
                copy_file(src, first, &meta)?;
            } else {
                // A native tool still owns another name for this writable
                // head. Never leave it and the resumed session on two forks.
                #[cfg(target_os = "macos")]
                if !paths.iter().any(|(path, _)| {
                    matches!(
                        crate::terminal::isolated_transcript(
                            &from.root.join("terminal-state"),
                            path
                        ),
                        Some(Ok(_))
                    )
                }) {
                    // Seeding precedes the first identity event. Do not publish
                    // any unadmitted alias or mint a new admission. The original
                    // session must prove this exact inode before we may commit.
                    self.unreported.insert(
                        (meta.dev(), meta.ino()),
                        paths.iter().map(|(path, _)| path.clone()).collect(),
                    );
                    continue;
                }
                fs::hard_link(src, first).map_err(|e| {
                    other(format!(
                        "无法继续共享原生历史，原目录保持有效。请选择记录所在卷的空目录：{e}"
                    ))
                })?;
            }
            for (_, dst) in paths.iter().skip(1) {
                fs::hard_link(first, dst)?;
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn watch_external(&mut self, path: &Path, meta: fs::Metadata) {
        self.originals.push((path.to_owned(), meta));
    }
}

#[cfg(test)]
fn unchanged(a: &fs::Metadata, b: &fs::Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if a.dev() != b.dev() || a.ino() != b.ino() || a.mode() != b.mode() {
            return Ok(false);
        }
    }
    Ok(a.file_type() == b.file_type() && a.len() == b.len() && a.modified()? == b.modified()?)
}

#[cfg(test)]
fn copy_file(src: &Path, dst: &Path, meta: &fs::Metadata) -> Result<()> {
    let mut source = input(src)?;
    let mut target = File::create_new(dst)?;
    let len = io::copy(&mut source, &mut target)?;
    if len != meta.len() || !unchanged(meta, &source.metadata()?)? {
        return Err(other(format!("复制期间来源已变化：{}", src.display())));
    }
    target.set_permissions(meta.permissions())?;
    target.sync_all()?;
    Ok(())
}

#[cfg(test)]
pub(super) fn copy(
    from: &NoEndingHome,
    staged: &NoEndingHome,
    report: &mut MigrationReport,
) -> Result<Snapshot> {
    let mut snapshot = Snapshot::default();
    for name in MIGRATABLE_DIRS {
        let rel = Path::new(name);
        let path = from.root.join(rel);
        let outcome = if exists(&path)? {
            #[cfg(target_os = "macos")]
            let path = vault::physical(&from.root, rel);
            real(&path, true)?;
            snapshot.copy_entry(from, rel, &staged.root.join(name))?;
            DirOutcome::Copied
        } else {
            DirOutcome::NothingToMove
        };
        report.dirs.push((name.to_owned(), outcome));
        if name == "data" && exists(&staged.db_path)? {
            let conn = records::database(staged)?;
            for agent in crate::storage::agent_profiles::registered_agents(&conn, true)? {
                let expected = from.root.join("agents").join(agent.id.to_string());
                if !identity::same_location(&expected.to_string_lossy(), &agent.path) {
                    return Err(other("登记的档案目录不属于原工作区，请先核对。"));
                }
                real(&expected, true)?;
                snapshot.archives.insert(agent.id.to_string());
            }
        }
    }
    #[cfg(unix)]
    snapshot.share_histories(from)?;
    Ok(snapshot)
}
