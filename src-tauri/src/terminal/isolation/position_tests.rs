//! Exercise desktop appointment edits against the same scope used for a new
//! terminal, resume, automatic wake and the ongoing process lease.
use super::*;
use crate::{
    agent::{self, TeamEdit, TeamPositionKind},
    storage::workspace::insert_workspace_path_conn,
    workspace::wiring::WorkspaceLayer,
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
                    template: None,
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
    #[cfg(target_os = "macos")]
    fn dismiss(&self, position_id: Uuid) {
        self.edit(TeamEdit::Dismiss {
            agent_id: self.actor,
            position_id,
        });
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
            windows::Layout::Owner(self.actor)
        );
    }
}

#[test]
fn unappointed_agent_can_start_and_resume_only_its_own_active_sessions() {
    use crate::session_control::{dispatch_verified, ControlCommand, StartAgentSession};
    use serde_json::json;
    let w = Workspace::new();
    let own = Workspace::add_session(&w.db, &w.archive);
    let other = Workspace::add_session(&w.db, &w.other);
    let calls = std::cell::Cell::new(0);
    let call = |cmd, request| {
        dispatch_verified(&w.home, &w.db, &w.session, cmd, request, |command| {
            calls.set(calls.get() + 1);
            match command {
                ControlCommand::Start(options) => {
                    assert_eq!(
                        Path::new(&options.cwd).canonicalize().unwrap(),
                        w.archive.canonicalize().unwrap()
                    );
                    assert_eq!(options.message.as_deref(), Some("独立核对"));
                    assert!(options.runtime.is_none());
                    Ok(json!({"launch":{"terminal_id":"self-pty"},"binding":"pending"}))
                }
                ControlCommand::Resume { session } => {
                    assert_eq!(session, own);
                    Ok(json!({"session_id":own}))
                }
                ControlCommand::List { .. } => {
                    Ok(json!({"items":[{"terminal_id":"self-pty","session_id":own,"live":true}]}))
                }
                _ => panic!("unexpected command"),
            }
        })
    };
    let start = |agent_id: String| {
        ControlCommand::StartAgent(StartAgentSession {
            agent_id,
            tool: "codex".into(),
            message: "独立核对".into(),
        })
    };
    let resume = |session: &str| ControlCommand::Resume {
        session: session.into(),
    };
    for _ in 0..2 {
        assert_eq!(
            call(start(w.actor.to_string()), Some("self-start")).unwrap()["binding"],
            "pending"
        );
    }
    assert_eq!(calls.get(), 1);
    assert_eq!(
        call(
            ControlCommand::AgentSessionStatus {
                id: "self-start".into()
            },
            None
        )
        .unwrap()["binding"],
        "bound"
    );
    assert_eq!(
        call(resume(&own), Some("self-resume")).unwrap()["session_id"],
        own
    );
    assert_eq!(
        call(
            start(w.other.file_name().unwrap().to_str().unwrap().into()),
            Some("other")
        )
        .unwrap_err()
        .code,
        "permission_denied"
    );
    for denied in [&other, &w.session] {
        assert_eq!(
            call(resume(denied), Some("deny")).unwrap_err().code,
            "permission_denied"
        );
    }
    crate::lifecycle::archive_session(&w.db, &own).unwrap();
    assert_eq!(
        call(resume(&own), Some("self-resume")).unwrap_err().code,
        "permission_denied"
    );
    crate::lifecycle::archive_session(&w.db, &w.session).unwrap();
    assert_eq!(
        call(start(w.actor.to_string()), Some("self-start"))
            .unwrap_err()
            .code,
        "permission_denied"
    );
    assert_eq!(calls.get(), 3);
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
    assert!(w.scope().denies(&w.home.db_path));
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
                assert_eq!(
                    path.canonicalize().unwrap(),
                    w.other.canonicalize().unwrap()
                );
                #[cfg(windows)]
                {
                    // npm launchers run via cmd.exe. Check its real working
                    // directory, not just the path in the dispatch record.
                    use std::os::windows::process::CommandExt;
                    let cmd = crate::adapters::AgentToolCommand {
                        program: "cmd.exe".into(),
                        args: vec!["/d".into(), "/c".into(), "cd".into()],
                        cwd: Some(path.to_owned()),
                    };
                    let wrapped = crate::terminal::spawn::wrapped_command(&cmd, true);
                    let args = wrapped.get_argv();
                    let out = std::process::Command::new(&args[0])
                        .args(&args[1..])
                        .creation_flags(0x08000000)
                        .output()
                        .unwrap();
                    assert!(out.status.success(), "{out:?}");
                    let actual = String::from_utf8(out.stdout).unwrap();
                    assert_eq!(
                        Path::new(actual.trim()).canonicalize().unwrap(),
                        w.other.canonicalize().unwrap()
                    );
                }
                let scope = FileScope::resolve(&w.db, &w.home, path, None, false).unwrap();
                assert_eq!(scope.agent, Some(target));
                assert_eq!(scope.cwd, w.other.canonicalize().unwrap());
                assert!(!scope.denies(&scope.cwd));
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
fn changing_positions_never_expands_archive_access() {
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
        w.verify(false);
        previous = Some(id);
    }
}

#[test]
fn attached_paths_overlaps_and_archived_identities_never_borrow_positions() {
    let w = Workspace::new();
    w.appoint(w.chief);
    let full = w.scope();
    assert!(full.denies(&w.home.db_path));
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
fn role_changes_keep_the_pty_but_archiving_its_identity_stops_it() {
    use crate::{
        adapters::AgentToolCommand,
        terminal::{spawn::PtyPair, Scrollback, TerminalRegistry, TerminalSummary},
    };
    use std::time::{Duration, Instant};
    let w = Workspace::new();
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
            if ( : 3<>"$1" ) 2>/dev/null; then exit 3; fi
            printf ready > "$2/ready" || exit 4
            exec /bin/sleep 10
        "#
            .into(),
            "fixture".into(),
            w.home.db_path.to_string_lossy().into(),
            w.archive.to_string_lossy().into(),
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
    assert!(wait(&|| w.archive.join("ready").exists()));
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
        w.dismiss(w.chief);
        std::thread::sleep(Duration::from_millis(700));
        assert!(registry.for_session(&w.session).is_some());
        w.appoint(w.chief);
        assert!(scope.retains(&w.scope()));
        w.db.write()
            .execute(
                "UPDATE sessions SET archived_at='now' WHERE id=?",
                [&w.session],
            )
            .unwrap();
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
}
