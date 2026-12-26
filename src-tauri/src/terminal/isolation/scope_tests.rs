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
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        let create = |name: &str| {
            agent::create_user_profile(
                &db,
                &home,
                &layer,
                agent::AgentCreate {
                    agents: None,
                    name: name.into(),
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
fn verified_start_rejects_invalid_messages_before_claiming_the_request() {
    use crate::session_control::{dispatch_verified, ControlCommand, StartSession};
    let w = Workspace::new();
    let cwd = w.home.root.join("ordinary");
    std::fs::create_dir(&cwd).unwrap();
    let cwd = cwd.to_str().unwrap();
    insert_workspace_path_conn(&w.db.write(), cwd, "ordinary").unwrap();
    let start = |message: &str| {
        let command = ControlCommand::Start(StartSession {
            tool: "codex".into(),
            cwd: cwd.into(),
            message: message.into(),
            runtime: None,
            member_origin: None,
        });
        dispatch_verified(&w.home, &w.db, &w.session, command, Some("start"), |_| {
            assert_eq!(message, "ready");
            Ok(serde_json::json!({"terminal_id":"pty"}))
        })
    };
    for message in [" \u{0085}", "a\0b"] {
        assert_eq!(start(message).unwrap_err().code, "invalid_arguments");
    }
    assert_eq!(start("ready").unwrap()["terminal_id"], "pty");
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
                    assert_eq!(options.message, "独立核对");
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
    assert!(resolve(&w.other, None).unwrap().denies(&w.archive));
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
fn protected_paths_survive_launch_resume_and_project_merge() {
    let w = Workspace::new();
    let [project, _, archived] = w.roots();
    let home = &w.home;
    let agents = home.root.join("agents");
    for path in [&home.root, &agents] {
        insert_workspace_path_conn(&w.db.write(), path.to_str().unwrap(), "ordinary").unwrap();
    }
    // Make the archived project the older, surviving side of the merge.
    w.db.write()
        .execute(
            "UPDATE projects SET visibility='archived', name_customized=1, created_at='2025-01-01' WHERE id='q'",
            [],
        )
        .unwrap();
    let resolve = |cwd: &Path, session: Option<&str>| {
        FileScope::resolve(&w.db, home, cwd, session, session.is_none())
    };
    let member = w.scope();
    let normal = resolve(&project, None).unwrap();
    let parent = resolve(&home.root, None).unwrap();
    let agents_root = resolve(&agents, None).unwrap();
    assert_eq!(parent.excluded, agents_root.excluded);
    for scope in [&member, &normal, &parent, &agents_root] {
        for path in [
            &project,
            &archived,
            &home.runtime_dir,
            &agents,
            &home.root.join("data-sibling"),
        ] {
            assert!(!scope.denies(path), "{path:?}");
        }
        for path in [
            &w.other,
            &agents.join("not-yet-registered"),
            &home.root.join("vault/new"),
            &home.db_path,
            &home.data_dir,
            &home.data_dir.join("noending.db-wal"),
            &home.data_dir.join("backups/ordinary.txt"),
        ] {
            assert!(scope.denies(path), "{path:?}");
        }
        #[cfg(windows)]
        assert!(scope.denies(&home.root.join("VAULT/data/backup")));
        #[cfg(target_os = "macos")]
        macos::tests::check_project_files(scope, home, &w.other, false);
    }
    assert!(!member.denies(&w.archive));
    assert!(normal.denies(&w.archive));
    assert!(resolve(&home.data_dir, None).is_err());

    let session = Workspace::add_session(&w.db, &project);
    let resume = |path: &Path| resolve(path, Some(&session));
    assert_eq!(resume(&project).unwrap(), normal);
    assert!(resume(&w.archive).is_err());
    let merged = crate::workspace::project::merge_projects(&w.db, "ordinary", "q").unwrap();
    assert_eq!(merged.loser, "ordinary");
    assert!(resume(&project).is_err());
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows desktop terminal that can start restricted child processes"]
fn windows_terminal_integration_enforces_agent_and_project_access() {
    let w = Workspace::new();
    let [project, ..] = w.roots();
    let normal = FileScope::resolve(&w.db, &w.home, &project, None, true).unwrap();
    windows::check_access(&w._tmp, &w.home, &normal, &w.scope(), &w.other);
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
            "INSERT INTO workstreams(id,title,lead_session_id,created_at,updated_at)
        VALUES(?1,'shared-marker',?2,'now','now')",
            [&task, &w.session],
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
    assert!(a.session_read(&same) && a.task_details(&task));
    assert!(!a.session_read(&foreign) && !a.session_read(&w.session) && !a.manages_task(&task));
    for reader in [&ordinary, &sibling, &w.session] {
        let contact = card(reader);
        assert!(contact.contains(&w.session));
        assert!(!contact.contains("shared-marker"));
    }
    assert!(access(&sibling).task_details(&task));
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
    assert!(!access(&ordinary).task_details(&task));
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
              for name in "$2/AGENTS.md" "$3/secret" "$4" "$5/AGENTS.md"; do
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

#[test]
fn agent_git_worktrees_share_identity_not_the_protected_boundary() {
    use crate::cli::access::Access;
    let w = Workspace::new();
    let layer = WorkspaceLayer::new(&w.home);
    let projection = layer.projection();
    let attach = |path: &Path| {
        projection
            .ensure_path_outcome(&w.db.write(), path.to_str().unwrap())
            .unwrap()
            .unwrap()
            .path
    };
    let docs = w.archive.join("docs");
    std::fs::create_dir(&docs).unwrap();
    assert_eq!(attach(&docs).project_id, w.project);
    let git = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", w.home.root.join("empty-config"))
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let outside = w.home.root.parent().unwrap().join("external");
    let inside = w.archive.join("worktrees/dev");
    git(&w.archive, &["init", "-q"]);
    git(
        &w.archive,
        &["commit", "-q", "--allow-empty", "-m", "fixture"],
    );
    for path in [&inside, &outside] {
        git(
            &w.archive,
            &[
                "worktree",
                "add",
                "--detach",
                path.to_str().unwrap(),
                "HEAD",
            ],
        );
    }
    let probe = crate::workspace::probe::probe_workspace_path(
        &w.db,
        projection.observer(),
        projection.policy(),
        outside.to_str().unwrap(),
    )
    .unwrap();
    assert_eq!(probe.project.unwrap().id.as_ref(), Some(&w.project));
    // Copying the pointer doesn't make a directory a registered checkout.
    let impostor = outside.with_file_name("unrelated");
    std::fs::create_dir(&impostor).unwrap();
    std::fs::copy(outside.join(".git"), impostor.join(".git")).unwrap();
    assert!(!crate::workspace::archive_git::linked(
        &w.archive, &impostor
    ));
    assert!(projection
        .ensure_path_outcome(&w.db.write(), impostor.to_str().unwrap())
        .is_err());
    assert_eq!(attach(&outside).project_id, w.project);
    let root = attach(&w.archive);
    assert_eq!(root.project_id, w.project);
    assert_eq!(root.git_state, "detected");
    assert!(w
        .db
        .get_project(&w.project)
        .unwrap()
        .unwrap()
        .git_id
        .is_some());
    let registered = w.db.list_workspace_paths_for_project(&w.project).unwrap();
    assert_eq!(registered.len(), 4, "{registered:?}");
    // Refresh from the archive as well, with no prior observation of the
    // new checkout. The same agent must retain ownership of all three.
    let later = outside.with_file_name("discovered-later");
    git(
        &w.archive,
        &[
            "worktree",
            "add",
            "--detach",
            later.to_str().unwrap(),
            "HEAD",
        ],
    );
    projection
        .reconcile_workspace_path(&w.db, &root.id)
        .unwrap();
    let added = w
        .db
        .get_workspace_path(&crate::workspace::path_identity_of(later.to_str().unwrap()).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(added.project_id, w.project);
    let [ordinary, _, _] = w.roots();
    let outsider = Workspace::add_session(&w.db, &ordinary);
    let foreign = Workspace::add_session(&w.db, &w.other);
    let plain = FileScope::resolve(&w.db, &w.home, &ordinary, Some(&outsider), false).unwrap();
    assert!(!plain.denies(&outside));
    assert!(plain.denies(&inside) && plain.denies(&w.archive));
    assert!(
        !Access::load(&w.db, &w.home, &outsider)
            .unwrap()
            .active_agent
    );
    let mut members = Vec::new();
    for dir in [&docs, &inside, &outside] {
        assert_eq!(attach(dir).project_id, w.project);
        let session = Workspace::add_session(&w.db, dir);
        let access = Access::load(&w.db, &w.home, &session).unwrap();
        assert_eq!(access.agent_id, Some(w.actor), "{dir:?}");
        assert!(
            access.active_agent
                && access.session_read(&w.session)
                && access.session_read(&outsider)
        );
        assert!(!access.session_read(&foreign));
        assert!(!Access::load(&w.db, &w.home, &outsider)
            .unwrap()
            .session_read(&session));
        for bound in [None, Some(session.as_str())] {
            let scope = FileScope::resolve(&w.db, &w.home, dir, bound, false).unwrap();
            assert_eq!(scope.agent, Some(w.actor));
            assert_eq!(scope.own_archives, w.scope().own_archives);
            assert_eq!(scope.excluded, w.scope().excluded);
            assert!(scope.denies(&w.other) && scope.denies(&w.home.db_path));
            assert!(!scope.denies(&w.archive));
        }
        crate::cli::authority::check_resume(&w.db, &w.home, &access, &w.session).unwrap();
        let root_access = Access::load(&w.db, &w.home, &w.session).unwrap();
        crate::cli::authority::check_resume(&w.db, &w.home, &root_access, &session).unwrap();
        assert!(crate::cli::authority::check_resume(&w.db, &w.home, &access, &foreign).is_err());
        assert!(crate::workspace::dispatch::supports_instruction(&w.db.read(), &session).unwrap());
        members.push(session);
    }
    let card = serde_json::to_string(
        &agent::public_card(&w.db, &w.home, w.actor, &w.session, None).unwrap(),
    )
    .unwrap();
    for session in &members {
        assert!(card.contains(session), "{card}");
    }
    assert!(FileScope::resolve(&w.db, &w.home, &w.archive, Some(&members[2]), false).is_err());
    #[cfg(target_os = "macos")]
    {
        let scope = FileScope::resolve(&w.db, &w.home, &outside, Some(&members[2]), false).unwrap();
        super::macos::tests::check_project_files(&scope, &w.home, &w.other, false);
        super::macos::tests::check_project_files(&scope, &w.home, &w.archive, true);
        super::macos::tests::check_project_files(&plain, &w.home, &outside, true);
        super::macos::tests::check_project_files(&plain, &w.home, &w.archive, false);
    }
    git(
        &w.archive,
        &["worktree", "remove", "--force", outside.to_str().unwrap()],
    );
    assert!(
        !Access::load(&w.db, &w.home, &members[2])
            .unwrap()
            .active_agent
    );
    assert!(FileScope::resolve(&w.db, &w.home, &outside, Some(&members[2]), false).is_err());
    std::fs::create_dir(&outside).unwrap();
    assert!(
        !Access::load(&w.db, &w.home, &members[2])
            .unwrap()
            .active_agent
    );
    assert_eq!(agent::session_agent_id(&w.db, &members[2]).unwrap(), None);
    assert!(FileScope::resolve(&w.db, &w.home, &outside, None, false).is_err());
}

#[test]
fn first_input_respects_existing_sessions_and_project_ownership() {
    let w = Workspace::new();
    let path = w.archive.to_str().unwrap();
    let original = w.db.get_session(&w.session).unwrap().unwrap();
    let register = |native: &str, project: &str, source: &str| {
        w.db.register_terminal_session(
            &crate::storage::new_id(),
            AgentTool::Codex,
            native,
            project,
            path,
            source,
            "2026-12-12T00:00:00Z",
        )
        .unwrap()
    };
    assert!(register("new", "ordinary", "wrong-project").is_none());
    assert!(w
        .db
        .find_session_by_root_native_id(AgentTool::Codex, "new")
        .unwrap()
        .is_none());
    assert!(register(&original.root_native_session_id, &w.project, "other-source").is_none());
    let same = register(
        &original.root_native_session_id,
        &w.project,
        &original.source_path,
    )
    .unwrap();
    assert_eq!(same.id, w.session);
    assert_eq!(same.source_kind, original.source_kind);
    assert_eq!(same.last_activity_at, original.last_activity_at);
}
