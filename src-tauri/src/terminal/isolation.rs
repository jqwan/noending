//! The host resolves the launch identity from registered directories.
//! The OS protects internal data independently of ordinary project boundaries.
#[cfg(target_os = "macos")]
mod antigravity;
#[cfg(target_os = "macos")]
pub(super) mod macos;
#[cfg(windows)]
pub(super) mod windows;
#[cfg(target_os = "macos")]
pub(crate) use macos::{
    clean_stale_credentials, isolated_transcript, native_source_is_physical,
    native_sqlite_is_physical,
};

#[cfg(any(target_os = "macos", test))]
use crate::domain::AgentTool;
use crate::{
    error::{other, Result},
    storage::Db,
    workspace::home::NoEndingHome,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[cfg(target_os = "macos")]
const DATA_CONTROLS: &[&str] = &[
    "project-permissions",
    "desktop-connector",
    "zcode-mailbox-plugin",
    "codex-desktop-mailbox.json",
    "dsh-desktop-session.json",
    "zcode-native-session.json",
    "qoder-cn-native-session.json",
    "antigravity-native-session.json",
    "workbuddy-native-session.json",
    "codex-windows-desktop-mailbox.json",
    "qoder-windows-desktop-mailbox.json",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileScope {
    pub(super) project: String,
    pub(super) agent: Option<uuid::Uuid>,
    pub(super) cwd: PathBuf,
    // Replacing the launch directory invalidates the session even at the same path.
    cwd_identity: (u64, u64),
    excluded: BTreeSet<PathBuf>,
    archive_root: Option<PathBuf>,
    own_archives: BTreeSet<PathBuf>,
}

fn real_directory(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok().filter(|path| path.is_dir())
}

fn directory_stamp(path: &Path) -> Result<(u64, u64)> {
    let m = path.symlink_metadata()?;
    if !m.is_dir() {
        return Err(other("项目目录已被替换。"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Ok((m.creation_time(), m.file_attributes() as u64))
    }
}

impl FileScope {
    pub(super) fn resolve(
        db: &Db,
        home: &NoEndingHome,
        cwd: &Path,
        session_id: Option<&str>,
        _user_initiated: bool,
    ) -> Result<Self> {
        use rusqlite::OptionalExtension;
        let requested = cwd;
        let cwd =
            real_directory(requested).ok_or_else(|| other("隔离终端需要一个存在的项目目录。"))?;
        let home_root =
            real_directory(&home.root).ok_or_else(|| other("NoEnding 存储目录不可用。"))?;
        let connection = db.read();
        let read = connection.unchecked_transaction()?;
        let registered = crate::storage::workspace::list_workspace_paths_conn(&read)?;
        let agents = crate::storage::agent_profiles::registered_agents(&read, true)?;
        let physical: Vec<_> = registered
            .iter()
            .filter_map(|row| {
                let raw = Path::new(&row.canonical_path);
                let path = real_directory(raw)?;
                if let Ok(relative) = raw
                    .strip_prefix(&home.root)
                    .or_else(|_| raw.strip_prefix(&home_root))
                {
                    if path != home_root.join(relative) {
                        return None;
                    }
                } else if path.starts_with(&home_root)
                    || !crate::agent::registered_location(raw, &path)
                {
                    return None;
                }
                if !raw.starts_with(&home.root)
                    && std::fs::symlink_metadata(raw).is_ok_and(|meta| meta.is_symlink())
                {
                    return None;
                }
                Some((row, path))
            })
            .collect();
        let ordinary = {
            let mut stmt = read.prepare(
                "SELECT p.id FROM projects p LEFT JOIN project_agents a ON p.id=a.project_id
                WHERE a.agent_id IS NULL AND p.visibility='normal' AND p.id!='noending-system'",
            )?;
            let ids = stmt.query_map([], |r| r.get::<_, String>(0))?;
            ids.collect::<rusqlite::Result<BTreeSet<_>>>()?
        };
        let (owner_path, owner_root) = physical
            .iter()
            .filter(|(_, path)| cwd.starts_with(path))
            .max_by_key(|(_, path)| path.components().count())
            .ok_or_else(|| other("工作目录未归属已登记项目，无法隔离启动。"))?;
        let project = owner_path.project_id.as_str();
        let registration = agents.iter().find(|agent| agent.project_id == project);
        if registration.is_some_and(|agent| agent.archived) {
            return Err(other("智能体档案已归档，无法隔离启动。"));
        }
        // Use the same SQLite snapshot for the session, project and archive.
        crate::storage::workspace::get_project_conn(&read, project)?
            .ok_or_else(|| other("无法确认当前工作目录所属项目。"))?;
        let mut recorded_cwd = None;
        let agent = match session_id {
            Some(id) => {
                recorded_cwd = read
                    .query_row(
                        "SELECT s.cwd FROM sessions s
                         JOIN workspace_paths w ON w.id=s.workspace_path_id
                         WHERE s.id=?1 AND s.archived_at IS NULL AND w.project_id=?2",
                        [id, project],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .ok_or_else(|| other("会话已归档或没有当前项目的终端启动权限。"))?;
                crate::agent::session_agent_id_conn(&read, id)?
            }
            None => registration.map(|agent| agent.id),
        };
        if home_root.join("vault").is_symlink() {
            return Err(other("NoEnding 内部目录已重定向，无法安全启动。"));
        }
        let archives = home_root.join("agents");
        if archives
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_symlink())
        {
            return Err(other("智能体档案根已重定向，无法安全启动。"));
        }
        // Project membership grants the identity. Only its single, validated
        // archive root is exempt from the Home fence, never an external worktree.
        if let Some(id) = agent {
            let member = crate::agent::ContactProfile::load(&read, home, &owner_path.id)?;
            if registration.map(|a| a.id) != Some(id)
                || owner_root != &cwd
                || !member.is_some_and(|profile| {
                    profile.matches(requested.to_str())
                        && (session_id.is_none()
                            || (recorded_cwd.is_some() && profile.matches(recorded_cwd.as_deref())))
                })
            {
                return Err(other("当前会话没有此智能体工作目录的终端启动权限。"));
            }
        }
        if agent.is_none() && !ordinary.contains(project) {
            return Err(other("当前目录不属于可用的普通项目或本人档案。"));
        }
        read.commit()?;
        drop(connection);
        let mut excluded = BTreeSet::new();
        // Retired Homes are recovery copies, never extra authorizations. Preserve
        // access to ordinary projects and independently attached directories.
        for root in crate::workspace::home::relocation::protected_homes(home)? {
            if root != home_root {
                for sub in [
                    "agents",
                    "teams",
                    "vault",
                    "runtime",
                    "terminal-state",
                    "mailbox-images",
                    ".access",
                ] {
                    excluded.insert(root.join(sub));
                }
            }
        }
        {
            // Protect the current internal roots, including remote credentials.
            for part in ["vault", "teams"] {
                excluded.insert(home_root.join(part));
            }
            excluded.insert(home.remote_dir.canonicalize()?);
            let data = home.data_dir.canonicalize()?;
            excluded.insert(data.clone());
            // Keep the previous SQLite protection for a separately linked DB.
            let db_file = home.db_path.canonicalize()?;
            if !db_file.starts_with(data) {
                for suffix in ["", "-wal", "-shm", "-journal"] {
                    let mut file = db_file.as_os_str().to_owned();
                    file.push(suffix);
                    excluded.insert(PathBuf::from(file));
                }
            }
        }
        let mut own_archives = BTreeSet::new();
        for profile in &agents {
            let raw = Path::new(&profile.path);
            let path = protected_path(raw)?;
            if Some(profile.id) == agent {
                if physical
                    .iter()
                    .any(|(row, p)| row.project_id == project && p == &path)
                    && path.starts_with(&archives)
                    && path != archives
                {
                    own_archives.insert(path);
                }
            } else {
                excluded.insert(path);
            }
        }
        let result = Self {
            project: project.into(),
            agent,
            cwd_identity: directory_stamp(&cwd)?,
            cwd,
            excluded,
            archive_root: Some(archives),
            own_archives,
        };
        if result.denies(&result.cwd) {
            return Err(other(
                "此目录受 NoEnding 保护。请选择普通工作目录，或从智能体本人的档案目录启动。",
            ));
        }
        Ok(result)
    }

    fn denies(&self, path: &Path) -> bool {
        #[cfg(windows)]
        let within = |path: &Path, root: &Path| {
            crate::workspace::is_within(&path.to_string_lossy(), &root.to_string_lossy())
        };
        #[cfg(not(windows))]
        let within = |path: &Path, root: &Path| path.starts_with(root);
        if self
            .archive_root
            .as_deref()
            .is_some_and(|root| within(path, root) && within(root, path))
            || self.own_archives.iter().any(|own| within(path, own))
        {
            return false;
        }
        self.excluded.iter().any(|root| within(path, root))
            || self
                .archive_root
                .as_ref()
                .is_some_and(|root| within(path, root))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn revalidate(
        &self,
        db: &Db,
        home: &NoEndingHome,
        cwd: &Path,
        session: Option<&str>,
        user_initiated: bool,
    ) -> Result<()> {
        let current = Self::resolve(db, home, cwd, session, user_initiated)?;
        if self.retains(&current) {
            Ok(())
        } else {
            Err(other("终端身份或受保护目录已变更，请重新启动。"))
        }
    }

    // Keep the installed sandbox until a live binding changes or the effective
    // scope shrinks. A metadata change is a reason to recheck, never to kill
    // an unrelated terminal. Periodic re-resolution covers path replacement.
    #[cfg(target_os = "macos")]
    pub(super) fn watch(
        &self,
        registry: &super::TerminalRegistry,
        id: &str,
        db: &Db,
        home: &NoEndingHome,
        cwd: &Path,
        mut bound: Option<String>,
    ) {
        use std::time::{Duration, Instant};
        let mut previous = None;
        let mut checked_at = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let session = {
                let records = registry.records.lock().unwrap_or_else(|e| e.into_inner());
                let Some(record) = records.get(id) else { break };
                let record = record.lock().unwrap_or_else(|e| e.into_inner());
                if !record.summary.live {
                    break;
                }
                record.summary.session_id.clone()
            };
            if bound.is_some() && bound != session {
                registry.close(id);
                break;
            }
            if let Ok(current) = stamp(db) {
                if bound == session
                    && previous.as_ref() == Some(&current)
                    && checked_at.elapsed() < Duration::from_secs(3)
                {
                    continue;
                }
                if self
                    .revalidate(db, home, cwd, session.as_deref(), false)
                    .is_ok()
                {
                    previous = Some(current);
                    checked_at = Instant::now();
                    bound = session;
                    continue;
                }
            }
            registry.close(id);
            break;
        }
    }

    pub(super) fn retains(&self, current: &Self) -> bool {
        self.project == current.project
            && self.agent == current.agent
            && self.cwd == current.cwd
            && self.cwd_identity == current.cwd_identity
            && self.archive_root == current.archive_root
            && self.own_archives.is_subset(&current.own_archives)
            && current.excluded.iter().all(|path| {
                self.excluded.iter().any(|old| path.starts_with(old))
                    || (self.denies(path)
                        && !self.own_archives.iter().any(|own| own.starts_with(path)))
            })
    }

    #[cfg(windows)]
    pub(super) fn owns_project(&self, project: Option<&str>) -> bool {
        project == Some(self.project.as_str())
    }

    #[cfg(windows)]
    pub(super) fn windows_layout(
        &self,
        home: &Path,
        previous: &[PathBuf],
    ) -> Result<windows::Layout> {
        let covered = |path: &Path| {
            std::iter::once(home)
                .chain(previous.iter().map(PathBuf::as_path))
                .any(|root| {
                    crate::workspace::is_within(&path.to_string_lossy(), &root.to_string_lossy())
                })
        };
        if !self.excluded.iter().all(|path| covered(path))
            || previous.iter().any(|p| self.cwd.starts_with(p))
        {
            return Err(other("终端权限涉及未受保护的目录。"));
        }
        if self.agent.is_none() && !covered(&self.cwd) {
            return Ok(windows::Layout::Private);
        }
        if let (Some(agent), Some(own)) = (self.agent, self.own_archives.first()) {
            if self.own_archives.len() == 1 && own == &home.join("agents").join(agent.to_string()) {
                return Ok(windows::Layout::Owner(agent));
            }
        }
        Err(other("无法确认智能体对当前目录的独立访问权限。"))
    }
}

// Resolve the existing prefix (including /tmp on macOS) without silently
// dropping missing paths or treating permission errors as missing roots.
fn protected_path(path: &Path) -> Result<PathBuf> {
    for parent in path.ancestors() {
        match parent.canonicalize() {
            Ok(actual) if parent == path => return Ok(actual),
            Ok(actual) => return Ok(actual.join(path.strip_prefix(parent).map_err(other)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(other("无法解析智能体档案路径。"))
}

// Recheck the current identity and protected paths after SQLite writes.
pub(super) fn stamp(db: &Db) -> Result<i64> {
    Ok(db
        .read()
        .pragma_query_value(None, "data_version", |r| r.get(0))?)
}

#[cfg(target_os = "macos")]
pub(super) fn unavailable(tool: AgentTool) -> crate::error::AppError {
    other(format!(
        "此平台暂不支持 {} 的内嵌终端文件隔离，已拒绝启动。",
        tool.display_name()
    ))
}

#[cfg(test)]
mod scope_tests;
