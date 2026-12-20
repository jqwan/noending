//! Filesystem grants for embedded CLIs. The host resolves registered projects;
//! the OS constrains the CLI and its descendants before they execute.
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
    project: String,
    pub(super) agent: Option<uuid::Uuid>,
    pub(super) cwd: PathBuf,
    // Keep physical identities as well as spellings so replacing a root
    // invalidates an existing lease, even if the new name is unchanged.
    pub(super) grants: std::collections::BTreeMap<PathBuf, (u64, u64)>,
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

fn registered_location(raw: &Path, path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    for alias in ["/tmp", "/var", "/etc"] {
        if let Ok(suffix) = raw.strip_prefix(alias) {
            return Path::new("/private").join(&alias[1..]).join(suffix) == path;
        }
    }
    #[cfg(windows)]
    return crate::workspace::is_within(&raw.to_string_lossy(), &path.to_string_lossy())
        && crate::workspace::is_within(&path.to_string_lossy(), &raw.to_string_lossy());
    #[cfg(not(windows))]
    {
        raw == path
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
                    if path != crate::workspace::vault::physical(&home_root, relative) {
                        return None;
                    }
                } else if path.starts_with(&home_root) || !registered_location(raw, &path) {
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
            None => registration
                .filter(|agent| real_directory(Path::new(&agent.path)).as_ref() == Some(&cwd))
                .map(|agent| agent.id),
        };
        if home_root.join("vault").is_symlink() {
            return Err(other("NoEnding 档案目录已重定向，无法安全启动。"));
        }
        let archives = crate::workspace::vault::physical(&home_root, Path::new("agents"));
        if archives
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_symlink())
        {
            return Err(other("智能体档案根已重定向，无法安全启动。"));
        }
        // Only a session in its own registered archive may access that archive.
        // A sibling path of the same project, a nested registration or a
        // redirected alias must never inherit an agent's identity.
        if let Some(id) = agent {
            let expected = crate::agent::archive_path_id(home, id)?;
            let is_archive = |path: &Path| {
                let logical = crate::workspace::vault::logical(&home_root, path);
                logical
                    .to_str()
                    .and_then(crate::workspace::path_identity_of)
                    .as_ref()
                    == Some(&expected)
            };
            if registration.map(|a| a.id) != Some(id)
                || owner_path.id != expected
                || owner_root != &cwd
                || !is_archive(Path::new(&owner_path.canonical_path))
                || cwd != archives.join(id.to_string())
                || !is_archive(requested)
                || (session_id.is_some()
                    && !recorded_cwd
                        .as_deref()
                        .is_some_and(|s| is_archive(Path::new(s))))
            {
                return Err(other("当前会话没有此智能体档案的终端启动权限。"));
            }
        }
        if agent.is_none() && !ordinary.contains(project) {
            return Err(other("当前目录不属于可用的普通项目或本人档案。"));
        }
        let mut grants = std::collections::BTreeMap::new();
        let mut foreign = BTreeSet::new();
        for (row, path) in &physical {
            if path.parent().is_none() || path.starts_with(&home_root) {
                continue;
            }
            if ordinary.contains(&row.project_id) && (agent.is_some() || row.project_id == project)
            {
                grants.insert(path.clone(), directory_stamp(path)?);
            } else {
                foreign.insert(path.clone());
            }
        }
        // Protect nested registrations even when currently missing. Do not
        // follow an alias to grant a directory outside its registered root.
        for row in &registered {
            if !ordinary.contains(&row.project_id) || (agent.is_none() && row.project_id != project)
            {
                let raw = Path::new(&row.canonical_path);
                if !raw.starts_with(&home.root) {
                    if let Ok(path) = protected_path(raw) {
                        foreign.insert(path);
                    }
                }
            }
        }
        if agent.is_some() {
            grants.insert(cwd.clone(), directory_stamp(&cwd)?);
        }
        read.commit()?;
        drop(connection);
        let mut excluded = BTreeSet::from([home_root.clone()]);
        // An unrelated project nested below an allowed root is an exception,
        // never an implicit addition to the parent's permission.
        excluded.extend(
            foreign
                .into_iter()
                .filter(|p| grants.keys().any(|r| p.starts_with(r))),
        );
        // Retired Homes are recovery copies, never extra authorizations. Preserve
        // access to ordinary projects and independently attached directories.
        for root in crate::workspace::home::relocation::protected_homes(home)? {
            if root != home_root {
                for sub in [
                    "vault",
                    "agents",
                    "teams",
                    "role-templates",
                    "data",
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
            // During an interrupted migration both legacy and vault paths
            // may be live. Protect both until every exchange is complete.
            for part in ["vault", "teams", "role-templates", "runtime/remote"] {
                excluded.insert(home_root.join(part));
            }
            // Include the whole active data tree and its registered location,
            // even if the directory has been relocated via a symlink.
            let data = home.data_dir.canonicalize()?;
            excluded.insert(home_root.join(crate::workspace::home::DATA_DIR_NAME));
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
            cwd,
            grants,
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
        if self.own_archives.iter().any(|own| within(path, own)) {
            return false;
        }
        !self.grants.keys().any(|root| within(path, root))
            || self.excluded.iter().any(|root| within(path, root))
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
            && self
                .grants
                .iter()
                .all(|(p, stamp)| current.grants.get(p) == Some(stamp))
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
    pub(super) fn nested_denials(&self) -> Vec<&Path> {
        self.excluded
            .iter()
            .filter(|p| self.grants.keys().any(|r| p.starts_with(r)))
            .map(PathBuf::as_path)
            .collect()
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
        if !self
            .excluded
            .iter()
            .all(|path| covered(path) || self.grants.keys().any(|r| path.starts_with(r)))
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

// SQLite writes trigger an early lease recheck.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::Project, storage::workspace};

    #[test]
    fn terminal_isolation_ignores_retired_grants_on_launch_resume_and_merge() {
        let fixture = tempfile::tempdir().unwrap();
        let parent = fixture.path().canonicalize().unwrap();
        let home = NoEndingHome::new(parent.join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let member = uuid::Uuid::new_v4();
        let stranger = uuid::Uuid::new_v4();
        let archive = home.root.join("agents").join(member.to_string());
        let other_archive = home.root.join("agents").join(stranger.to_string());
        let attached = home.root.join("attached");
        let archived_worktree = parent.join("another-worktree");
        let linked = parent.join("linked-project");
        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path().canonicalize().unwrap();
        for path in [
            &archive,
            &other_archive,
            &attached,
            &archived_worktree,
            &linked,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, home.root.join("redirect")).unwrap();
        #[cfg(windows)]
        junction::create(&outside, home.root.join("redirect")).unwrap();
        for (id, visibility) in [
            ("member", "normal"),
            ("stranger", "normal"),
            ("parent", "normal"),
            ("linked", "normal"),
            ("archived", "archived"),
            ("home", "normal"),
        ] {
            db.upsert_project(&Project {
                id: id.into(),
                name: id.into(),
                git_id: None,
                name_customized: true,
                visibility: visibility.into(),
                created_at: "2026-01-01".into(),
                updated_at: "2026-01-01".into(),
            })
            .unwrap();
        }
        let conn = db.write();
        for (path, project) in [
            (&archive, "member"),
            (&other_archive, "stranger"),
            (&attached, "member"),
            (&parent, "parent"),
            (&home.root, "home"),
            (&home.root.join("agents"), "home"),
            (&linked, "linked"),
            (&archived_worktree, "archived"),
            (&home.root.join("redirect"), "member"),
        ] {
            workspace::insert_workspace_path_conn(&conn, path.to_str().unwrap(), project).unwrap();
        }
        for (project, id, path) in [
            ("member", member, &archive),
            ("stranger", stranger, &other_archive),
        ] {
            let path_id = crate::workspace::path_identity(path.to_str().unwrap());
            conn.execute("INSERT INTO project_agents(agent_id, project_id, workspace_path_id) VALUES (?1,?2,?3)",
                rusqlite::params![id.to_string(), project, path_id]).unwrap();
        }
        drop(conn);
        // A long-running stdio MCP keeps the old layout in use. Exercise
        // the exact same sandbox checks before the next cold start.
        #[cfg(target_os = "macos")]
        {
            let _mcp = home.acquire_access().unwrap();
            assert!(crate::workspace::vault::mac::migrate(&home)
                .unwrap()
                .is_some());
            assert!(!home.root.join("vault").exists());
            let check_legacy = |cwd: &Path, allowed: bool| {
                let scope = FileScope::resolve(&db, &home, cwd, None, true).unwrap();
                macos::tests::check_project_files(&scope, &home, &other_archive, allowed, allowed);
            };
            check_legacy(&linked, false);
            check_legacy(&archive, false);
        }
        drop(db);
        #[cfg(target_os = "macos")]
        assert!(crate::workspace::vault::mac::migrate(&home)
            .unwrap()
            .is_none());
        let db = Db::open(&home.db_path).unwrap();
        let resolve = |cwd: &Path| FileScope::resolve(&db, &home, cwd, None, true).unwrap();
        // Never write test bytes to a live SQLite file: an O_RDWR open
        // without truncation suffices to verify the file permission.
        let check = |scope: &FileScope, db_access: bool, peer_access: bool| {
            #[cfg(target_os = "macos")]
            macos::tests::check_project_files(scope, &home, &other_archive, db_access, peer_access);
            // Policy decisions only. OS enforcement is a separate test.
            #[cfg(windows)]
            {
                assert_eq!(!scope.denies(&home.db_path), db_access);
                assert_eq!(!scope.denies(&other_archive), peer_access);
                assert_eq!(
                    !scope.denies(&home.root.join("VAULT/data/backup")),
                    db_access
                );
            }
        };
        let member_scope = resolve(&archive);
        assert_eq!(member_scope.agent, Some(member));
        assert_eq!(resolve(&archive.canonicalize().unwrap()), member_scope);
        check(&member_scope, false, false);

        let normal = resolve(&linked);
        assert!(member_scope.denies(&archived_worktree));
        assert!(!member_scope.denies(&linked));
        assert!(normal.denies(&parent));
        assert!(!normal.denies(&linked));
        for scope in [&member_scope, &normal] {
            for path in [
                &home.runtime_dir,
                &home.root.join("agents"),
                &attached,
                &home.root,
            ] {
                assert!(scope.denies(path));
            }
            assert!(scope.denies(&other_archive.canonicalize().unwrap()));
            assert!(scope.denies(&home.root.join("agents/not-yet-registered")));
            assert!(scope.denies(&home.root.join("vault/not-yet-registered")));
            assert!(scope.denies(&home.db_path));
            assert!(scope.denies(&home.data_dir.join("noending.db-wal")));
            assert!(scope.denies(&home.data_dir));
            assert!(scope.denies(&home.data_dir.join("backups/ordinary.txt")));
            assert!(scope.denies(&home.root.join("data-sibling")));
        }
        assert!(FileScope::resolve(&db, &home, &home.data_dir, None, true).is_err());
        assert!(normal.denies(&archive.canonicalize().unwrap()));
        assert!(!member_scope.denies(&archive.canonicalize().unwrap()));
        for dir in [&attached, &home.root, &home.root.join("agents")] {
            assert!(FileScope::resolve(&db, &home, dir, None, false).is_err());
        }
        db.write()
            .execute(
                "UPDATE projects SET visibility='archived' WHERE id='stranger'",
                [],
            )
            .unwrap();
        assert!(resolve(&archive).denies(&other_archive.canonicalize().unwrap()));
        assert!(FileScope::resolve(&db, &home, &other_archive, None, true).is_err());
        let registered_id = crate::workspace::path_identity(linked.to_str().unwrap());
        let (session, _) = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "fixture",
                None,
                linked.to_str(),
                Some(&registered_id),
                None,
                None,
                None,
            )
            .unwrap();
        let resume = |cwd: &Path| FileScope::resolve(&db, &home, cwd, Some(&session), false);
        // An existing project grant must have no effect, even on resume.
        let legacy = home.data_dir.join("project-permissions");
        std::fs::create_dir_all(&legacy).unwrap();
        let name = crate::agent::document_hash(b"linked");
        std::fs::write(
            legacy.join(format!("{name}.json")),
            r#"{"project_id":"linked","created_at":"2026-01-01","permissions":{"vault":true}}"#,
        )
        .unwrap();
        check(&resolve(&linked), false, false);
        #[cfg(windows)]
        windows::check_access(&fixture, &home, &normal, &member_scope, &other_archive);
        assert_eq!(resume(&linked).unwrap(), normal);
        assert!(resume(&archive).is_err());
        assert_eq!(resolve(&archive), member_scope);
        assert_eq!(resume(&linked).unwrap(), normal);
        assert_eq!(resolve(&linked), normal);
        assert_eq!(resolve(&archive), member_scope);

        let merged = crate::workspace::project::merge_projects(&db, "linked", "archived").unwrap();
        assert_eq!(merged.loser, "linked");
        assert!(
            FileScope::resolve(&db, &home, &linked, Some(&session), false)
                .map_or(true, |merged| !normal.retains(&merged))
        );
    }
}
