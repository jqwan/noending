//! Exercise desktop appointment edits against the same scope used for a new
//! terminal, resume, automatic wake and the ongoing process lease.
use super::*;
use crate::{
    agent::{self, TeamEdit, TeamPositionKind},
    storage::workspace::insert_workspace_path_conn,
    workspace::{
        file_permissions::{save, ProjectFilePermissions as Grant},
        wiring::WorkspaceLayer,
    },
};
use uuid::Uuid;

struct Workspace {
    db: Db,
    home: NoEndingHome,
    actor: Uuid,
    project: String,
    archive: PathBuf,
    other: PathBuf,
    session: String,
    chief: Uuid,
    project_lead: Uuid,
    task_lead: Uuid,
    _tmp: tempfile::TempDir,
}

impl Workspace {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        #[cfg(target_os = "macos")]
        crate::workspace::vault::mac::migrate(&home).unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        let tools = crate::skills::Roots {
            home: root.clone(),
            codex: root.join("codex"),
            claude: root.join("claude"),
            pi: root.join("pi"),
            dsh: root.join("dsh"),
        };
        let create = |name: &str| {
            agent::create_user_profile(
                &db,
                &home,
                &layer,
                &tools,
                agent::AgentProfileInput {
                    name: name.into(),
                    soul_md: None,
                    intro: None,
                    specialty: Some("档案管理员".into()),
                },
            )
            .unwrap()
        };
        let (actor, owner) = create("本地智能体");
        let archive = agent::directory(&home).join(actor.to_string());
        let other = agent::directory(&home).join(create("其他智能体").0.to_string());
        let session = Self::add_session(&db, &archive);
        let sample = crate::domain::Project {
            id: "ordinary".into(),
            name: "档案管理员".into(),
            git_id: None,
            name_customized: true,
            visibility: "normal".into(),
            created_at: "now".into(),
            updated_at: "now".into(),
        };
        db.upsert_project(&sample).unwrap();
        crate::workspace::workstream::create_workstream(&db, "one", "", &[sample.id]).unwrap();
        let team = agent::list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let seat = |kind| {
            let position = team.positions.iter().find(|p| p.kind == kind).unwrap();
            assert!(!position.file_permissions.vault);
            assert!(position.members.is_empty());
            position.role.version.id.parse().unwrap()
        };
        Self {
            db,
            home,
            actor,
            project: owner.id,
            archive,
            other,
            session,
            chief: seat(TeamPositionKind::Chief),
            project_lead: seat(TeamPositionKind::ProjectLead),
            task_lead: seat(TeamPositionKind::TaskLead),
            _tmp: tmp,
        }
    }
    fn add_session(db: &Db, cwd: &Path) -> String {
        let path = cwd.to_str().unwrap();
        db.upsert_logical_session_unchecked(
            AgentTool::Codex,
            &crate::storage::new_id(),
            None,
            Some(path),
            Some(&crate::workspace::path_identity_of(path).unwrap()),
            None,
            None,
            None,
        )
        .unwrap()
        .0
    }
    fn edit(&self, edit: TeamEdit) -> agent::Team {
        let version = agent::list_teams(&self.db, &self.home)
            .unwrap()
            .teams
            .pop()
            .unwrap()
            .version;
        agent::change_team(&self.db, &self.home, version, edit).unwrap()
    }
    fn appoint(&self, position_id: Uuid) {
        self.edit(TeamEdit::Appoint {
            agent_id: self.actor,
            position_id,
        });
    }
    fn dismiss(&self, position_id: Uuid) {
        self.edit(TeamEdit::Dismiss {
            agent_id: self.actor,
            position_id,
        });
    }
    fn set(&self, position_id: Uuid, vault: bool) {
        self.edit(TeamEdit::SetPositionPermissions {
            position_id,
            file_permissions: Grant { vault },
        });
    }
    fn project_grant(&self, enabled: bool) {
        save(
            &self.db,
            &self.home,
            &self.project,
            Grant { vault: !enabled },
            Grant { vault: enabled },
        )
        .unwrap();
    }
    fn scope(&self) -> FileScope {
        FileScope::resolve(
            &self.db,
            &self.home,
            &self.archive,
            Some(&self.session),
            false,
        )
        .unwrap()
    }
    fn verify(&self, allowed: bool) {
        let scope = self.scope();
        assert_eq!(scope.agent, Some(self.actor));
        assert_eq!(
            scope,
            FileScope::resolve(&self.db, &self.home, &self.archive, None, true).unwrap()
        );
        assert_eq!(!scope.denies(&self.home.db_path), allowed);
        assert_eq!(!scope.denies(&self.other.canonicalize().unwrap()), allowed);
        assert!(!scope.denies(&self.archive.canonicalize().unwrap()));
        #[cfg(target_os = "macos")]
        {
            let file = agent::workspace_team_path(&self.home);
            let before = std::fs::read(&file).unwrap();
            macos::tests::check_project_files(&scope, &self.home, &self.other, allowed, allowed);
            assert_eq!(std::fs::read(&file).unwrap(), before);
        }
        #[cfg(windows)]
        assert_eq!(
            scope
                .windows_layout(&self.home.root.canonicalize().unwrap(), &[])
                .unwrap(),
            if allowed {
                windows::Layout::Granted
            } else {
                windows::Layout::Owner(self.actor)
            }
        );
    }
}

#[test]
fn only_live_appointments_grant_and_the_last_revocation_invalidates_the_scope() {
    let w = Workspace::new();
    // Neither the public specialty nor the project name grants archive access.
    w.appoint(w.project_lead);
    assert!(agent::board_profiles(&w.db, &w.home)
        .unwrap()
        .iter()
        .any(|p| p.id == w.actor && p.specialty == "档案管理员"));
    w.set(w.task_lead, true);
    w.verify(false);
    let limited = w.scope();
    let stamp_before = stamp(&limited, &w.db, &w.home).unwrap();
    w.appoint(w.task_lead);
    assert_ne!(stamp_before, stamp(&limited, &w.db, &w.home).unwrap());
    w.verify(true);
    let full = w.scope();
    assert!(limited.retains(&full));
    assert!(!full.retains(&limited));
    // Resolution must not acquire the agent lock or persist implicit project grants.
    {
        let _lock = agent::lock(&w.home).unwrap();
        assert_eq!(w.scope(), full);
        let project = w.db.get_project(&w.project).unwrap().unwrap();
        assert!(
            !crate::workspace::file_permissions::load(&w.home, &project)
                .unwrap()
                .vault
        );
    }
    w.set(w.project_lead, true);
    w.dismiss(w.task_lead);
    assert!(full.retains(&w.scope()));
    w.set(w.project_lead, false);
    assert!(!full.retains(&w.scope()));
    w.verify(false);
    w.set(w.project_lead, true);
    w.project_grant(true);
    w.dismiss(w.project_lead);
    assert!(full.retains(&w.scope()));
    w.project_grant(false);
    assert!(!full.retains(&w.scope()));
}

#[test]
fn dispatch_uses_only_the_recipients_scope_and_cannot_replay_after_removal() {
    use crate::session_control::{dispatch_verified, ControlCommand, StartAgentSession};
    use serde_json::json;
    let w = Workspace::new();
    let target: Uuid = w
        .other
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    w.appoint(w.chief);
    w.set(w.chief, true);
    assert!(!w.scope().denies(&w.home.db_path));
    let spec = StartAgentSession {
        agent_id: target.to_string(),
        tool: "codex".into(),
        message: "核对交付范围".into(),
    };
    let call = |request: &str| {
        dispatch_verified(
            &w.home,
            &w.db,
            &w.session,
            ControlCommand::StartAgent(spec.clone()),
            Some(request),
            |command| {
                let ControlCommand::Start(options) = command else {
                    panic!("unresolved request")
                };
                let path = Path::new(&options.cwd);
                assert_eq!(path, w.other.canonicalize().unwrap());
                let scope = FileScope::resolve(&w.db, &w.home, path, None, false).unwrap();
                assert_eq!(scope.agent, Some(target));
                assert!(!scope.denies(path));
                assert!(scope.denies(&w.home.db_path));
                assert!(scope.denies(&w.archive));
                #[cfg(target_os = "macos")]
                macos::tests::check_project_files(&scope, &w.home, &w.archive, false, false);
                let mut ordinary = serde_json::to_value(&options).unwrap();
                assert!(ordinary.get("member_origin").is_none());
                ordinary["member_origin"] =
                    json!({"sender":w.session, "chief":w.actor, "recipient":target});
                assert!(
                    serde_json::from_value::<crate::session_control::StartSession>(ordinary)
                        .is_err()
                );
                Ok(
                    json!({"launch":{"terminal_id":"new-pty"},"binding":"pending","session_id":null}),
                )
            },
        )
    };
    assert_eq!(call("not-a-member").unwrap_err().code, "permission_denied");
    w.edit(TeamEdit::AddMember { agent_id: target });
    assert_eq!(call("member").unwrap()["launch"]["terminal_id"], "new-pty");
    let assigned = spec.prepare(&w.db, &w.home, &w.session).unwrap();
    let mut raw = serde_json::to_value(&assigned).unwrap();
    raw["action"] = json!("start");
    let replay = serde_json::from_value(raw).unwrap();
    assert_eq!(
        dispatch_verified(
            &w.home,
            &w.db,
            &w.session,
            replay,
            Some("plain"),
            |_| panic!("ordinary start crossed into an archive")
        )
        .unwrap_err()
        .code,
        "permission_denied"
    );
    w.edit(TeamEdit::RemoveMember { agent_id: target });
    assert_eq!(call("member").unwrap_err().code, "permission_denied");
    w.edit(TeamEdit::AddMember { agent_id: target });
    #[cfg(unix)]
    {
        let saved = w.other.with_extension("saved");
        std::fs::rename(&w.other, &saved).unwrap();
        std::os::unix::fs::symlink(&w.archive, &w.other).unwrap();
        assert_eq!(call("redirected").unwrap_err().code, "permission_denied");
        std::fs::remove_file(&w.other).unwrap();
        std::fs::rename(&saved, &w.other).unwrap();
    }
    w.db.write()
        .execute(
            "UPDATE sessions SET archived_at='now' WHERE id=?",
            [&w.session],
        )
        .unwrap();
    assert_eq!(call("member").unwrap_err().code, "permission_denied");
}

#[test]
fn transfers_recompute_the_grant_for_each_position_kind() {
    let w = Workspace::new();
    let mut previous = None;
    for id in [w.chief, w.project_lead, w.task_lead] {
        if let Some(from) = previous {
            w.edit(TeamEdit::Transfer {
                agent_id: w.actor,
                from_position_ids: vec![from],
                to_position_id: id,
            });
        } else {
            w.appoint(id)
        }
        assert!(w.scope().denies(&w.home.db_path), "{id}");
        w.set(id, true);
        assert!(!w.scope().denies(&w.home.db_path), "{id}");
        previous = Some(id);
    }
}

#[test]
fn attached_paths_overlaps_and_archived_identities_never_borrow_positions() {
    let w = Workspace::new();
    w.set(w.chief, true);
    w.appoint(w.chief);
    let full = w.scope();
    assert!(!full.denies(&w.home.db_path));
    let sibling = w.home.root.join("attached");
    std::fs::create_dir(&sibling).unwrap();
    for path in [&sibling, &w.home.root] {
        insert_workspace_path_conn(&w.db.write(), path.to_str().unwrap(), &w.project).unwrap();
    }
    let ordinary = Workspace::add_session(&w.db, &sibling);
    let resolve = |path: &Path, session: Option<&str>| {
        FileScope::resolve(&w.db, &w.home, path, session, false)
    };
    for scope in [
        resolve(&sibling, None),
        resolve(&sibling, Some(&ordinary)),
        resolve(&w.home.root, None),
    ] {
        let scope = scope.unwrap();
        assert!(scope.agent.is_none());
        assert!(scope.denies(&w.home.db_path));
        assert!(scope.denies(&w.archive.canonicalize().unwrap()));
    }
    let resume = |path: &Path| resolve(path, Some(&w.session));
    assert!(resume(&sibling).is_err());
    assert!(resume(&w.other).is_err());
    assert!(resolve(&w.archive, Some(&ordinary)).is_err());
    assert_eq!(resume(&w.archive).unwrap(), full);
    #[cfg(unix)]
    {
        let alias = w.home.root.join("alias");
        std::os::unix::fs::symlink(&w.archive, &alias).unwrap();
        assert!(resume(&alias).is_err());
        assert!(resolve(&alias, None).is_err());
    }
    let set_cwd = |path: &Path| {
        w.db.write()
            .execute(
                "UPDATE sessions SET cwd=? WHERE id=?",
                [path.to_str().unwrap(), &w.session],
            )
            .unwrap()
    };
    set_cwd(&sibling);
    assert!(resume(&w.archive).is_err());
    set_cwd(&w.archive);
    w.db.write()
        .execute(
            "UPDATE sessions SET archived_at='now' WHERE id=?",
            [&w.session],
        )
        .unwrap();
    assert!(resume(&w.archive).is_err());
    w.db.write()
        .execute(
            "UPDATE sessions SET archived_at=NULL WHERE id=?",
            [&w.session],
        )
        .unwrap();
    assert_eq!(resume(&w.archive).unwrap(), full);
    w.db.write()
        .execute(
            "UPDATE projects SET visibility='archived' WHERE id=?",
            [&w.project],
        )
        .unwrap();
    assert!(resume(&w.archive).is_err());
    assert!(resolve(&w.archive, None).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn dismissing_the_last_grant_terminates_the_live_sandboxed_pty() {
    use crate::{
        adapters::AgentToolCommand,
        terminal::{spawn::PtyPair, Scrollback, TerminalRegistry, TerminalSummary},
    };
    use std::time::{Duration, Instant};
    let w = Workspace::new();
    w.set(w.chief, true);
    w.appoint(w.chief);
    let scope = w.scope();
    let id = crate::storage::new_id();
    let state = macos::tests::stage_at(
        w.home.root.join("terminal-state").join(&id),
        AgentTool::Codex,
    );
    let cmd = AgentToolCommand {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            r#"
            : 3<>"$1" || exit 3
            printf ready > "$2/ready" || exit 4
            exec /bin/sleep 10
        "#
            .into(),
            "fixture".into(),
            w.home.db_path.to_string_lossy().into(),
            w.other.to_string_lossy().into(),
        ],
        cwd: Some(w.archive.clone()),
    };
    let policy = macos::Prepared::prepare(&cmd, &scope, &state).unwrap();
    let registry = TerminalRegistry::new(None);
    let pty = PtyPair::open().unwrap();
    let reader = pty.take_reader().unwrap();
    let writer = pty.take_writer().unwrap();
    let child = pty.spawn_command(&policy.command).unwrap();
    let pid = child.process_id().unwrap();
    let group = macos::ProcessGroup::start(Some(pid)).unwrap();
    registry
        .register(
            registry.identity_mutations.lock().unwrap(),
            TerminalSummary {
                terminal_id: id.clone(),
                session_id: Some(w.session.clone()),
                identity_revision: 0,
                activity: Default::default(),
                agent: AgentTool::Codex,
                cwd: w.archive.to_str().map(str::to_owned),
                created_at: crate::storage::now(),
                live: true,
                exit_code: None,
                session_title: None,
            },
            None,
            None,
            crate::storage::new_id(),
            None,
            Scrollback::default(),
            true,
            pty.into_master(),
            writer,
            Box::new(group.clone()),
            reader,
            child,
            Some(group),
            Some(state),
            None,
        )
        .unwrap();
    let wait = |condition: &dyn Fn() -> bool| {
        let until = Instant::now() + Duration::from_secs(4);
        while !condition() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        condition()
    };
    assert!(wait(&|| w.other.join("ready").exists()));
    std::thread::scope(|threads| {
        let watcher = threads.spawn(|| {
            scope.watch(
                &registry,
                &id,
                &w.db,
                &w.home,
                &w.archive,
                Some(w.session.clone()),
            )
        });
        w.project_grant(true);
        w.dismiss(w.chief);
        std::thread::sleep(Duration::from_millis(700));
        assert!(registry.for_session(&w.session).is_some());
        w.appoint(w.chief);
        w.project_grant(false);
        assert!(scope.retains(&w.scope()));
        w.dismiss(w.chief);
        let stopped = wait(&|| registry.attach(&id).is_err());
        if !stopped {
            registry.close(&id);
        }
        watcher.join().unwrap();
        assert!(stopped);
    });
    assert!(wait(&|| unsafe {
        libc::kill(pid as i32, 0) == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }));
    w.verify(false);
}
