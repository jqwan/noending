use super::*;
use crate::{
    agent::{self, RoleContent, TeamEdit, TeamPositionKind},
    domain::AgentTool,
    storage::Db,
    workspace::{file_permissions as grants, home::migrate_data_root, wiring::WorkspaceLayer},
};

fn home(path: &Path) -> NoEndingHome {
    NoEndingHome::new(path.to_str().unwrap(), None).unwrap()
}

pub(crate) fn plan(from: &NoEndingHome, to: &NoEndingHome) -> PendingMigration {
    let path = from.root.parent().unwrap().join("bootstrap.json");
    BootstrapPointer {
        current_home: Some(from.root_str()),
        pending_home: Some(to.root_str()),
    }
    .save(&path)
    .unwrap();
    PendingMigration {
        from: from.root.clone(),
        to: to.root.clone(),
        pointer_path: path,
    }
}

#[test]
fn only_authenticated_stages_can_be_recovered_and_retries_take_a_fresh_copy() {
    for phase in ["copying", "published", "modified", "incomplete"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (old, new) = (home(&root.join("old")), home(&root.join("new")));
        old.ensure_dirs().unwrap();
        let db = Db::open(&old.db_path).unwrap();
        db.set_setting("stamp", "latest").unwrap();
        drop(db);
        let pending = plan(&old, &new);
        let pointer = BootstrapPointer::load(&pending.pointer_path).0;
        old.access_lock_path().unwrap();
        new.access_lock_path().unwrap();
        let mut journal = Journal {
            nonce: Uuid::new_v4(),
            target: new.root.canonicalize().unwrap(),
            entries: BTreeMap::new(),
        };
        let record = journal_path(&old.root.canonicalize().unwrap(), &journal.target);
        let stage = journal.stage();
        fs::create_dir_all(stage.join("data")).unwrap();
        fs::write(stage.join("data/old"), "outdated").unwrap();
        journal
            .entries
            .insert("data".into(), files::digest(&stage.join("data")).unwrap());
        if phase == "copying" {
            fs::write(record.with_extension("unfinished"), b"{").unwrap();
            assert!(migrate_data_root(&pending)
                .unwrap_err()
                .to_string()
                .contains("空目录"));
            assert!(stage.join("data/old").is_file());
        } else if phase == "incomplete" {
            fs::write(&record, b"{").unwrap();
            assert!(migrate_data_root(&pending).is_err());
            assert!(stage.join("data/old").is_file());
        } else {
            journal.record(&record).unwrap();
            publish(&stage.join("data"), &new.data_dir).unwrap();
            if phase == "modified" {
                fs::write(new.data_dir.join("old"), "mine").unwrap();
                assert!(migrate_data_root(&pending).is_err());
                assert_eq!(fs::read(new.data_dir.join("old")).unwrap(), b"mine");
                assert!(protected_homes(&old).unwrap().contains(&journal.target));
            } else {
                migrate_data_root(&pending).unwrap();
                let db = Db::open(&new.db_path).unwrap();
                assert_eq!(db.get_setting("stamp").unwrap().as_deref(), Some("latest"));
                assert!(!new.data_dir.join("old").exists());
                assert!(!stage.exists());
                assert!(!record.exists());
                continue;
            }
        }
        assert_eq!(BootstrapPointer::load(&pending.pointer_path).0, pointer);
        assert!(old.db_path.is_file());
    }
}

#[test]
fn archive_move_preserves_appointments_permissions_and_native_session_after_rescan() {
    for vault in [false, true] {
        let root = tempfile::tempdir().unwrap();
        move_profile(root.path(), vault);
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires NE_TEST_OTHER_VOLUME pointing at a disposable directory on a different volume"]
fn cross_volume_archive_move_keeps_private_history_and_refuses_external_shared_heads() {
    use std::os::unix::fs::MetadataExt;
    let volume = PathBuf::from(std::env::var_os("NE_TEST_OTHER_VOLUME").unwrap());
    assert_ne!(
        std::env::temp_dir().metadata().unwrap().dev(),
        volume.metadata().unwrap().dev()
    );
    for managed in [false, true] {
        move_profile(&volume, managed);
    }
    let base = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir_in(volume).unwrap();
    let old = home(&base.path().join("old"));
    let next = home(&dest.path().join("new"));
    old.ensure_dirs().unwrap();
    let file = base.path().join("selected.jsonl");
    let native = storage_id();
    let header = serde_json::json!({"type":"session", "version":3, "id":native, "cwd":base.path()})
        .to_string();
    fs::write(&file, &header).unwrap();
    let stage = old.root.join("terminal-state").join(storage_id());
    let sessions = stage.join("home/.pi/agent/sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(stage.join(".noending-terminal.lock"), "").unwrap();
    fs::hard_link(&file, sessions.join(format!("{native}.jsonl"))).unwrap();
    let db = Db::open(&old.db_path).unwrap();
    db.add_ingest_source(AgentTool::Pi, sessions.to_str().unwrap())
        .unwrap();
    db.upsert_logical_session(
        AgentTool::Pi,
        &native,
        None,
        None,
        base.path().to_str(),
        None,
        None,
        None,
        None,
        "pi_session_transcript",
        file.to_str().unwrap(),
        &serde_json::json!({}),
    )
    .unwrap();
    drop(db);
    let pending = plan(&old, &next);
    assert!(migrate_data_root(&pending)
        .unwrap_err()
        .to_string()
        .contains("同一磁盘卷"));
    assert_eq!(
        BootstrapPointer::load(&pending.pointer_path).0.current_home,
        Some(old.root_str())
    );
    assert!(old.db_path.exists() && !next.db_path.exists());
    assert_eq!(fs::read_to_string(file).unwrap(), header);
}

fn storage_id() -> String {
    Uuid::new_v4().to_string()
}

fn move_profile(destination: &Path, managed: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir_in(destination).unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let old = home(&base.join("原 Home"));
    let new = home(&target.path().canonicalize().unwrap().join("新 Home"));
    let roots = crate::skills::Roots {
        home: base.join("user"),
        codex: base.join("user/.codex"),
        claude: base.join("user/.claude"),
        pi: base.join("user/.pi/agent"),
        dsh: base.join("user/.dsh"),
    };
    old.ensure_dirs().unwrap();
    let db = Db::open(&old.db_path).unwrap();
    let layer = WorkspaceLayer::new(&old);
    agent::prepare_preset_profiles(&db, &old, &layer, &roots).unwrap();
    let (owner, project) = agent::create_user_profile(
        &db,
        &old,
        &layer,
        &roots,
        agent::AgentProfileInput {
            name: "Owner".into(),
            soul_md: None,
            intro: None,
            specialty: None,
        },
    )
    .unwrap();
    let task = crate::workspace::workstream::create_workstream(&db, "Operations", "", &[]).unwrap();
    let team = agent::list_teams(&db, &old).unwrap().teams.remove(0);
    assert!(!team.member_ids.contains(&owner));
    let position_id = team
        .positions
        .iter()
        .find(|p| p.kind == TeamPositionKind::TaskLead && p.target_id.as_ref() == Some(&task.id))
        .unwrap()
        .role
        .version
        .id
        .parse()
        .unwrap();
    let role = RoleContent {
        name: "Operations".into(),
        description: "Workspace".into(),
        prompt: "Check".into(),
    };
    // Existing user files survive a move even after their editor was retired.
    let legacy = old.root.join("role-templates");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("local.toml"), "local content").unwrap();
    let team = agent::change_team(
        &db,
        &old,
        team.version,
        TeamEdit::UpdatePosition {
            position_id,
            input: role,
        },
    )
    .unwrap();
    let team = agent::change_team(
        &db,
        &old,
        team.version,
        TeamEdit::Appoint {
            agent_id: owner,
            position_id,
        },
    )
    .unwrap();
    let permissions = grants::ProjectFilePermissions { vault: true };
    let assigned = agent::change_team(
        &db,
        &old,
        team.version,
        TeamEdit::SetPositionPermissions {
            position_id,
            file_permissions: permissions,
        },
    )
    .unwrap();
    assert!(assigned.member_ids.contains(&owner));
    grants::save(&db, &old, &project.id, Default::default(), permissions).unwrap();
    let rel = PathBuf::from("agents").join(owner.to_string());
    let archive = old.root.join(&rel);
    fs::write(archive.join("personal/.note"), "private").unwrap();
    let path = identity::path_identity(archive.to_str().unwrap());
    let native = storage_id();
    let stage = PathBuf::from("terminal-state").join(storage_id());
    let state = old.root.join(&stage);
    let sessions = state.join("home/.pi/agent/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let file = sessions.join(format!("2026-01-01_{native}.jsonl"));
    let raw = format!(
        "{}\n{}\n",
        serde_json::json!({"type":"session","version":3,"id":native,"cwd":archive,"timestamp":"2026-01-01T00:00:00Z"}),
        serde_json::json!({"type":"message","id":"aa11bb22","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"selected history","timestamp":1000}})
    );
    fs::write(&file, &raw).unwrap();
    fs::write(state.join(".noending-terminal.lock"), "old lock").unwrap();
    fs::write(state.join("home/.pi/agent/auth.json"), "temporary").unwrap();
    let manifest = serde_json::json!({"agent":"pi","native_id":native,"source":file,"cwd":archive,"project":project.id,"resume_session":null});
    fs::write(
        state.join(".noending-transcript.json"),
        manifest.to_string(),
    )
    .unwrap();
    let source = db
        .add_ingest_source(AgentTool::Pi, sessions.to_str().unwrap())
        .unwrap();
    let sid = db
        .upsert_logical_session(
            AgentTool::Pi,
            &native,
            None,
            None,
            archive.to_str(),
            Some(&path),
            None,
            None,
            None,
            "pi_session_transcript",
            file.to_str().unwrap(),
            &serde_json::json!({}),
        )
        .unwrap()
        .0;
    db.mailbox_send(&sid, None, "unread").unwrap();
    #[cfg(unix)]
    let second = {
        let stage = PathBuf::from("terminal-state").join(storage_id());
        let other = old.root.join(&stage);
        let rel = PathBuf::from("home/.pi/agent/sessions").join(format!("{native}.jsonl"));
        let alias = other.join(&rel);
        fs::create_dir_all(alias.parent().unwrap()).unwrap();
        fs::hard_link(&file, &alias).unwrap();
        fs::write(other.join(".noending-terminal.lock"), "").unwrap();
        let mut resumed = manifest.clone();
        resumed["source"] = serde_json::json!(alias);
        resumed["resume_session"] = serde_json::json!(sid);
        fs::write(other.join(".noending-transcript.json"), resumed.to_string()).unwrap();
        stage.join(rel)
    };
    let ordinary = old.root.join("workspace/repository");
    fs::create_dir_all(&ordinary).unwrap();
    fs::write(ordinary.join("file"), "user").unwrap();
    fs::write(old.runtime_dir.join("desktop-control.json"), "ephemeral").unwrap();
    fs::write(old.runtime_dir.join("stop-on-window-close"), "").unwrap();
    fs::create_dir_all(old.runtime_dir.join("remote/requests")).unwrap();
    fs::write(old.runtime_dir.join("remote/requests/receipt"), "receipt").unwrap();
    drop(db);
    #[cfg(target_os = "macos")]
    if managed {
        vault::mac::migrate(&old).unwrap();
        // The user may have requested a Home move before installing the
        // build that returns the archives to an ordinary directory.
        fs::rename(old.root.join("agents"), old.root.join("vault/agents")).unwrap();
        std::os::unix::fs::symlink("vault/agents", old.root.join("agents")).unwrap();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = managed;
    let pending = plan(&old, &new);
    let lock = file_lock::exclusive(&state.join(".noending-terminal.lock")).unwrap();
    assert!(migrate_data_root(&pending).is_err());
    assert!(!new.db_path.exists());
    drop(lock);
    migrate_data_root(&pending).unwrap();
    #[cfg(target_os = "macos")]
    vault::mac::migrate(&new).unwrap();
    assert!(new.root.join("agents").symlink_metadata().unwrap().is_dir());
    assert!(new.root.join("vault/agents").symlink_metadata().is_err());
    assert_eq!(fs::read(ordinary.join("file")).unwrap(), b"user");
    assert!(!new.root.join("workspace").exists());
    assert!(!new.runtime_dir.join("desktop-control.json").exists());
    assert!(new.runtime_dir.join("stop-on-window-close").exists());
    assert_eq!(
        fs::read(new.runtime_dir.join("remote/requests/receipt")).unwrap(),
        b"receipt"
    );
    assert!(!new
        .root
        .join(&stage)
        .join("home/.pi/agent/auth.json")
        .exists());
    assert_eq!(
        fs::read(new.root.join(&stage).join(".noending-terminal.lock")).unwrap(),
        b""
    );
    assert_eq!(
        fs::read(new.root.join(&rel).join("personal/.note")).unwrap(),
        b"private"
    );
    let db = Db::open(&new.db_path).unwrap();
    let layer = WorkspaceLayer::new(&new);
    agent::prepare_preset_profiles(&db, &new, &layer, &roots).unwrap();
    let team = agent::list_teams(&db, &new).unwrap().teams.remove(0);
    assert_eq!(team.version.revision, assigned.version.revision);
    assert_eq!(team.member_ids, assigned.member_ids);
    let moved_seat = team
        .positions
        .iter()
        .find(|p| p.role.version.id == position_id.to_string())
        .unwrap();
    assert_eq!(moved_seat.members, [owner]);
    assert_eq!(moved_seat.target_id.as_ref(), Some(&task.id));
    assert_eq!(moved_seat.role.content.prompt, "Check");
    assert_eq!(moved_seat.file_permissions, permissions);
    assert_eq!(
        std::fs::read_to_string(new.root.join("role-templates/local.toml")).unwrap(),
        "local content"
    );
    assert_eq!(grants::load(&new, &project).unwrap(), permissions);
    assert_eq!(db.mailbox_unread(&sid).unwrap(), 1);
    let after = db.get_session(&sid).unwrap().unwrap();
    assert_eq!(after.project_id.as_ref(), Some(&project.id));
    assert_eq!(after.cwd.as_deref(), new.root.join(&rel).to_str());
    assert_eq!(agent::session_agent_id(&db, &sid).unwrap(), Some(owner));
    assert_eq!(fs::read_to_string(&after.source_path).unwrap(), raw);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let moved = fs::metadata(&after.source_path).unwrap();
        assert_eq!(moved.nlink(), 2);
        assert_eq!(
            moved.ino(),
            new.root.join(&second).metadata().unwrap().ino()
        );
        let original = file.metadata().unwrap();
        assert_ne!((moved.dev(), moved.ino()), (original.dev(), original.ino()));
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    let source = db
        .list_ingest_sources()
        .unwrap()
        .into_iter()
        .find(|s| s.id == source.id)
        .unwrap();
    assert!(
        Path::new(&source.path).starts_with(resolved(&new.root.join("terminal-state")).unwrap())
    );
    let members = crate::adapters::adapter_for(AgentTool::Pi)
        .discover_members_in(&[PathBuf::from(&source.path)], &|_| false)
        .unwrap();
    assert_eq!(members.len(), 1);
    for _ in 0..2 {
        let (session, created) = crate::ingestion::ensure_logical_session(&db, &members[0], &layer)
            .unwrap()
            .unwrap();
        assert!(!created);
        assert_eq!(session.id, sid);
        assert_eq!(session.workspace_path_id, after.workspace_path_id);
        crate::ingestion::ingest_session(&db, &session).unwrap();
    }
    assert_eq!(db.sessions_for_ingestion(AgentTool::Pi).unwrap().len(), 1);
    assert_eq!(db.message_count(&sid).unwrap(), 1);
    assert!(db.get_workspace_path(&path).unwrap().is_none());
    assert!(historical_cwd(&db, AgentTool::Pi, &native, &file, archive.to_str()).is_err());
}
