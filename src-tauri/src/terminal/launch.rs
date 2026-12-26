//! The host resolves the launch identity from registered directories.
//! Track identity and directory replacement independently of OS file access.
#[cfg(target_os = "macos")]
mod antigravity;
#[cfg(target_os = "macos")]
pub(super) mod macos;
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
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LaunchScope {
    pub(super) project: String,
    pub(super) agent: Option<uuid::Uuid>,
    pub(super) cwd: PathBuf,
    // Replacing the launch directory invalidates the session even at the same path.
    cwd_identity: (u64, u64),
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

impl LaunchScope {
    pub(super) fn resolve(
        db: &Db,
        home: &NoEndingHome,
        cwd: &Path,
        session_id: Option<&str>,
        _user_initiated: bool,
    ) -> Result<Self> {
        use rusqlite::OptionalExtension;
        let requested = cwd;
        let cwd = real_directory(requested).ok_or_else(|| other("终端需要一个存在的项目目录。"))?;
        let home_root =
            real_directory(&home.root).ok_or_else(|| other("NoEnding 存储目录不可用。"))?;
        let connection = db.read();
        let read = connection.unchecked_transaction()?;
        let registered = crate::storage::workspace::list_workspace_paths_conn(&read)?;
        let (owner_path, owner_root) = registered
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
            .filter(|(_, path)| cwd.starts_with(path))
            .max_by_key(|(_, path)| path.components().count())
            .ok_or_else(|| other("工作目录未归属已登记项目，无法启动。"))?;
        let project = owner_path.project_id.as_str();
        // Resolve identity and directory membership from the same SQLite snapshot.
        let registration =
            crate::storage::agent_profiles::registration_for_project(&read, project)?
                .map(|(agent, _)| agent);
        let owner = crate::storage::workspace::get_project_conn(&read, project)?
            .ok_or_else(|| other("无法确认当前工作目录所属项目。"))?;
        if owner.visibility != "normal" || project == "noending-system" {
            return Err(other("当前项目不可用，无法启动。"));
        }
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
            None => registration,
        };
        if let Some(id) = agent {
            let member = crate::agent::ContactProfile::load(&read, home, &owner_path.id)?;
            if registration != Some(id)
                || owner_root != cwd
                || !member.is_some_and(|profile| {
                    profile.matches(requested.to_str())
                        && (session_id.is_none()
                            || (recorded_cwd.is_some() && profile.matches(recorded_cwd.as_deref())))
                })
            {
                return Err(other("当前会话没有此智能体工作目录的终端启动权限。"));
            }
        }
        if agent != registration {
            return Err(other("当前目录不属于可用的普通项目或本人档案。"));
        }
        read.commit()?;
        Ok(Self {
            project: project.into(),
            agent,
            cwd_identity: directory_stamp(&cwd)?,
            cwd,
        })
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
            Err(other("终端身份或工作目录已变更，请重新启动。"))
        }
    }

    // Recheck membership after writes and periodically for path replacement.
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
        self == current
    }

    #[cfg(windows)]
    pub(super) fn owns_project(&self, project: Option<&str>) -> bool {
        project == Some(self.project.as_str())
    }
}

// Recheck identity after SQLite writes.
pub(super) fn stamp(db: &Db) -> Result<i64> {
    Ok(db
        .read()
        .pragma_query_value(None, "data_version", |r| r.get(0))?)
}

#[cfg(target_os = "macos")]
pub(super) fn unavailable(tool: AgentTool) -> crate::error::AppError {
    other(format!(
        "此平台暂不支持 {} 的内嵌终端身份核验。",
        tool.display_name()
    ))
}

#[cfg(test)]
mod scope_tests;
