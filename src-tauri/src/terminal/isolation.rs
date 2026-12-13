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

const DATA_CONTROLS: &[&str] = &[
    crate::workspace::file_permissions::DIRECTORY,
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
    cwd: PathBuf,
    excluded: BTreeSet<PathBuf>,
    archive_root: Option<PathBuf>,
    own_archives: BTreeSet<PathBuf>,
}

fn real_directory(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok().filter(|path| path.is_dir())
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
                } else if path.starts_with(&home_root) {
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
        // Use the same SQLite snapshot for the session, project, archive and
        // current appointments. No second reader or agent lock inside it.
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
        // Only the registered archive itself can carry a position grant.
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
        let owner = crate::storage::workspace::get_project_conn(&read, project)?
            .ok_or_else(|| other("无法确认当前工作目录所属项目。"))?;
        let permissions =
            crate::workspace::file_permissions::for_terminal(&read, home, &owner, agent)?;
        read.commit()?;
        drop(connection);
        let mut excluded = BTreeSet::new();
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
        if !permissions.vault {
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
        if !permissions.vault {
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
        }
        let result = Self {
            project: project.into(),
            agent,
            cwd,
            excluded,
            archive_root: (!permissions.vault).then_some(archives),
            own_archives,
        };
        if result.denies(&result.cwd) {
            return Err(other(
                "工作目录位于受保护的 NoEnding 档案中，请核对所属项目的「NoEnding 档案权限」。",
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
            || self.own_archives.iter().any(|own| path.starts_with(own))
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
            Err(other("终端身份或档案权限已变更，请重新启动。"))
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
            if let Ok(current) = stamp(self, db, home) {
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
            && (current.archive_root.is_none()
                || (self.archive_root == current.archive_root
                    && self.own_archives.is_subset(&current.own_archives)))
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
        if self.archive_root.is_none() {
            return Ok(windows::Layout::Granted);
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

type FileStamp = (std::time::SystemTime, u64);

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ScopeStamp {
    database: i64,
    project: Option<FileStamp>,
    team: Option<FileStamp>,
}

pub(super) fn stamp(scope: &FileScope, db: &Db, home: &NoEndingHome) -> Result<ScopeStamp> {
    fn revision(path: PathBuf) -> Result<Option<FileStamp>> {
        match std::fs::symlink_metadata(path) {
            Ok(file) => Ok(Some((file.modified()?, file.len()))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
    let database = db
        .read()
        .pragma_query_value(None, "data_version", |r| r.get(0))?;
    let grant = home
        .data_dir
        .join(crate::workspace::file_permissions::DIRECTORY)
        .join(crate::workspace::file_permissions::filename(&scope.project));
    let project = revision(grant)?;
    let team = if scope.agent.is_some() {
        revision(crate::agent::workspace_team_path(home))?
    } else {
        None
    };
    Ok(ScopeStamp {
        database,
        project,
        team,
    })
}

#[cfg(target_os = "macos")]
pub(super) fn unavailable(tool: AgentTool) -> crate::error::AppError {
    other(format!(
        "此平台暂不支持 {} 的内嵌终端文件隔离，已拒绝启动。",
        tool.display_name()
    ))
}

#[cfg(test)]
mod position_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::Project, storage::workspace};

    #[test]
    fn project_file_grants_are_independent_and_revocation_closes_only_affected_terminals() {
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
        // the exact same sandbox and grant checks before the next cold start.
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
            let grant = Grants { vault: true };
            save(&db, &home, "linked", Grants::default(), grant).unwrap();
            check_legacy(&linked, true);
            save(&db, &home, "linked", grant, Grants::default()).unwrap();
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
        check(&resolve(&home.root.join("agents")), false, false);
        let normal = resolve(&linked);
        let parent_scope = resolve(&home.root);
        for scope in [&member_scope, &normal, &parent_scope] {
            for path in [
                &parent,
                &linked,
                &archived_worktree,
                &home.runtime_dir,
                &home.root.join("agents"),
                &attached,
            ] {
                assert!(!scope.denies(path));
            }
            assert!(scope.denies(&other_archive.canonicalize().unwrap()));
            assert!(scope.denies(&home.root.join("agents/not-yet-registered")));
            assert!(scope.denies(&home.root.join("vault/not-yet-registered")));
            assert!(scope.denies(&home.db_path));
            assert!(scope.denies(&home.data_dir.join("noending.db-wal")));
            assert!(scope.denies(&home.data_dir));
            assert!(scope.denies(&home.data_dir.join("backups/ordinary.txt")));
            assert!(!scope.denies(&home.root.join("data-sibling")));
        }
        assert!(FileScope::resolve(&db, &home, &home.data_dir, None, true).is_err());
        assert!(normal.denies(&archive.canonicalize().unwrap()));
        assert!(!member_scope.denies(&archive.canonicalize().unwrap()));
        assert_eq!(resolve(&attached).agent, None);
        assert!(resolve(&attached).denies(&archive.canonicalize().unwrap()));
        assert!(FileScope::resolve(&db, &home, &home.root.join("agents"), None, false).is_ok());
        db.write()
            .execute(
                "UPDATE projects SET visibility='archived' WHERE id='stranger'",
                [],
            )
            .unwrap();
        assert!(resolve(&archive).denies(&other_archive.canonicalize().unwrap()));
        assert!(FileScope::resolve(&db, &home, &other_archive, None, true).is_err());
        use crate::workspace::file_permissions::{save, ProjectFilePermissions as Grants};
        let none = Grants::default();
        let both = Grants { vault: true };
        let set = |id, current, next| save(&db, &home, id, current, next);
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
        let legacy_file = home
            .data_dir
            .join(crate::workspace::file_permissions::DIRECTORY)
            .join(crate::workspace::file_permissions::filename("linked"));
        std::fs::create_dir_all(legacy_file.parent().unwrap()).unwrap();
        for (database, agent_archives, allowed) in [
            (true, false, false),
            (false, true, false),
            (false, false, false),
            (true, true, true),
        ] {
            let json = serde_json::json!({"project_id":"linked","created_at":"2026-01-01","permissions":{"database":database,"agent_archives":agent_archives}});
            std::fs::write(&legacy_file, json.to_string()).unwrap();
            check(&resolve(&linked), allowed, allowed);
        }
        set("linked", both, none).unwrap();
        let before = stamp(&normal, &db, &home).unwrap();
        set("linked", none, both).unwrap();
        assert_ne!(before, stamp(&normal, &db, &home).unwrap());
        assert!(set("linked", none, both).is_err());
        assert!(set("missing", none, both).is_err());
        let granted = resolve(&linked);
        #[cfg(windows)]
        windows::check_access(
            &fixture,
            &db,
            &home,
            &normal,
            &member_scope,
            &granted,
            &other_archive,
        );
        assert_eq!(resume(&linked).unwrap(), granted);
        assert!(resume(&archive).is_err());
        assert!(normal.retains(&granted));
        assert!(!granted.retains(&normal));
        check(&granted, true, true);
        assert_eq!(resolve(&archive), member_scope);
        check(&resolve(&home.root), false, false);
        set("member", none, both).unwrap();
        check(&resolve(&archive), true, true);
        check(&resolve(&attached), true, true);
        assert_eq!(resolve(&attached).agent, None);
        set("home", none, both).unwrap();
        check(&resolve(&home.data_dir), true, true);
        set("home", both, none).unwrap();
        assert!(FileScope::resolve(&db, &home, &home.data_dir, None, false).is_err());
        check(&resolve(&home.root.join("agents")), false, false);
        assert_eq!(
            resolve(&home.root).excluded,
            resolve(&home.root.join("agents")).excluded
        );
        set("linked", both, none).unwrap();
        assert_eq!(resume(&linked).unwrap(), normal);
        assert_eq!(resolve(&linked), normal);
        set("member", both, none).unwrap();
        assert_eq!(resolve(&archive), member_scope);

        // An automatically absorbed project may not export its permissions.
        set("linked", none, both).unwrap();
        let merged = crate::workspace::project::merge_projects(&db, "linked", "archived").unwrap();
        assert_eq!(merged.loser, "linked");
        check(&resolve(&linked), false, false);
        assert!(!granted.retains(&resolve(&linked)));

        // Corrupt settings fail closed for this project without taking down
        // unrelated projects. Read from disk afresh, never a cached grant.
        let record = home
            .data_dir
            .join(crate::workspace::file_permissions::DIRECTORY)
            .join(crate::workspace::file_permissions::filename("home"));
        std::fs::write(record, "{").unwrap();
        assert!(FileScope::resolve(&db, &home, &home.root, None, true).is_err());
        assert_eq!(resolve(&archive), member_scope);
    }
}
