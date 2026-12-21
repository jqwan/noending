//! Exercise project changes against the same scope used for a new
//! terminal, resume, automatic wake and the ongoing process lease.
use super::*;
use crate::{
    agent, storage::workspace::insert_workspace_path_conn, workspace::wiring::WorkspaceLayer,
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
        Self {
            db,
            home,
            actor,
            project: owner.id,
            archive,
            other,
            session,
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
}

#[test]
fn agent_can_start_and_resume_only_its_own_active_sessions() {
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
fn attached_paths_overlaps_and_archived_identities_never_borrow_identity() {
    let w = Workspace::new();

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
    assert!(resolve(&sibling, None).is_err());
    assert!(resolve(&sibling, Some(&ordinary)).is_err());
    assert!(resolve(&w.home.root, None).is_err());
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
fn archiving_its_identity_stops_it() {
    use crate::{
        adapters::AgentToolCommand,
        terminal::{spawn::PtyPair, Scrollback, TerminalRegistry, TerminalSummary},
    };
    use std::time::{Duration, Instant};
    let w = Workspace::new();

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

        std::thread::sleep(Duration::from_millis(700));
        assert!(registry.for_session(&w.session).is_some());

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

impl Workspace {
    fn roots(&self) -> [PathBuf; 3] {
        let parent = self.home.root.parent().unwrap();
        let p = parent.join("P");
        let linked = parent.join("linked");
        let q = p.join("Q");
        for path in [&q, &linked] {
            std::fs::create_dir_all(path).unwrap();
        }
        let tx = self.db.write();
        tx.execute(
            "INSERT INTO projects(id,name,created_at,updated_at) VALUES('q','Q','now','now')",
            [],
        )
        .unwrap();
        for (path, id) in [(&p, "ordinary"), (&linked, "ordinary"), (&q, "q")] {
            insert_workspace_path_conn(&tx, path.to_str().unwrap(), id).unwrap();
        }
        [p, linked, q]
    }
}

#[test]
fn shared_work_is_not_a_grant_to_foreign_files_history_or_management() {
    use crate::cli::access::Access;
    let w = Workspace::new();
    let [p, linked, q] = w.roots();
    let ordinary = Workspace::add_session(&w.db, &p);
    let same = Workspace::add_session(&w.db, &linked);
    let foreign = Workspace::add_session(&w.db, &q);
    let sibling = Workspace::add_session(&w.db, &w.archive);
    let private = Workspace::add_session(&w.db, &w.other);
    let task = crate::storage::new_id();
    {
        let tx = w.db.write();
        tx.execute(
            "INSERT INTO workstreams(id,title,owner_agent_id,lead_session_id,created_at,updated_at)
        VALUES(?1,'shared-marker',?2,?3,'now','now')",
            [&task, &w.actor.to_string(), &w.session],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO workstream_projects VALUES(?1,'ordinary'),(?1,'q')",
            [&task],
        )
        .unwrap();
    }
    let access = |id: &str| Access::load(&w.db, &w.home, id).unwrap();
    let card = |id: &str| {
        serde_json::to_string(
            &agent::public_card(&w.db, &w.home, w.actor, id, None)
                .unwrap()
                .unwrap(),
        )
        .unwrap()
    };
    let a = access(&ordinary);
    assert!(a.session_read(&same) && a.task_details(&task) && a.can_edit_documents(&task));
    assert!(!a.session_read(&foreign) && !a.session_read(&w.session) && !a.manages_task(&task));
    assert!(!card(&ordinary).contains("shared-marker"));
    assert!(card(&sibling).contains("shared-marker"));
    let lead = access(&w.session);
    assert!(lead.session_read(&sibling) && lead.session_read(&foreign) && lead.manages_task(&task));
    assert!(!lead.session_read(&private) && !access(&sibling).manages_task(&task));
    w.db.write()
        .execute(
            "UPDATE workstreams SET lead_session_id=?1 WHERE id=?2",
            [&sibling, &task],
        )
        .unwrap();
    assert!(!access(&w.session).manages_task(&task) && access(&sibling).manages_task(&task));
    w.db.write()
        .execute(
            "DELETE FROM workstream_projects WHERE project_id='ordinary'",
            [],
        )
        .unwrap();
    assert!(!access(&ordinary).task_details(&task) && !access(&ordinary).can_edit_documents(&task));
    assert!(access(&foreign).task_details(&task));
    std::fs::rename(&w.archive, w.archive.with_extension("gone")).unwrap();
    assert!(!access(&sibling).active_agent && !access(&sibling).manages_task(&task));
}

#[test]
fn ordinary_paths_are_open_while_internal_data_and_identity_stay_protected() {
    let w = Workspace::new();
    let [p, linked, q] = w.roots();
    let ordinary = Workspace::add_session(&w.db, &p);
    let resolve = || FileScope::resolve(&w.db, &w.home, &p, Some(&ordinary), true).unwrap();
    let local = resolve();
    let all = w.scope();
    assert!(!local.denies(&linked) && !local.denies(&q) && local.denies(&w.archive));
    assert!(
        !all.denies(&linked)
            && !all.denies(&q)
            && all.denies(&w.other)
            && all.denies(&w.home.db_path)
    );
    #[cfg(target_os = "macos")]
    {
        use crate::adapters::AgentToolCommand;
        let peer_hook = p.join(format!("noending-identity-{}", crate::storage::new_id()));
        std::fs::create_dir(&peer_hook).unwrap();
        std::fs::write(peer_hook.join("secret"), "peer").unwrap();
        let alias = p.join("alias");
        std::os::unix::fs::symlink(&q, &alias).unwrap();
        std::fs::write(q.join("secret"), "protected").unwrap();
        let state = macos::tests::stage_at(
            w.home
                .root
                .join("terminal-state")
                .join(crate::storage::new_id()),
            AgentTool::Codex,
        );
        let cmd = AgentToolCommand {
            program: "/bin/sh".into(),
            cwd: Some(p.clone()),
            args: vec![
                "-c".into(),
                r#"
              echo ok > allowed && echo ok > "$1/allowed" || exit 2
              /bin/cat Q/secret alias/secret >/dev/null || exit 5
              echo ok >> Q/secret && echo ok > ../unregistered || exit 6
              for name in "$2/IDENTITY.md" "$3/secret" "$4" "$5/IDENTITY.md"; do
                if ( : <"$name" ) 2>/dev/null; then exit 3; fi
                if ( : >>"$name" ) 2>/dev/null; then exit 4; fi
              done
              exit 0
            "#
                .into(),
                "scope".into(),
                linked.to_string_lossy().into(),
                w.archive.to_string_lossy().into(),
                peer_hook.to_string_lossy().into(),
                w.home.db_path.to_string_lossy().into(),
                w.other.to_string_lossy().into(),
            ],
        };
        let result =
            macos::tests::execute(macos::Prepared::prepare(&cmd, &local, &state).unwrap(), &p);
        assert!(result.status.success(), "{result:?}");
    }
    std::fs::rename(&linked, linked.with_extension("old")).unwrap();
    std::fs::create_dir(&linked).unwrap();
    assert!(local.retains(&resolve()) && all.retains(&w.scope()));
    #[cfg(unix)]
    {
        std::fs::remove_dir(&linked).unwrap();
        std::os::unix::fs::symlink(&w.other, &linked).unwrap();
        assert!(resolve().denies(&linked.canonicalize().unwrap()) && w.scope().denies(&w.other));
    }
    let before = w.scope();
    w.db.write()
        .execute("UPDATE projects SET visibility='archived' WHERE id='q'", [])
        .unwrap();
    assert!(before.retains(&w.scope()) && !w.scope().denies(&q));
    std::fs::rename(&p, p.with_extension("old")).unwrap();
    std::fs::create_dir(&p).unwrap();
    assert!(!local.retains(&resolve()));
}
