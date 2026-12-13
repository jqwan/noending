use super::*;
use std::fs;

const MORA: Uuid = uuid::uuid!("82fd0703-470e-4bb4-b1e5-fc6d1add1400");
const TET: Uuid = uuid::uuid!("b6bf6922-fb13-48b7-9061-300019acf53d");
const CUSTOM_DEVELOPMENT: Uuid = uuid::uuid!("88119fca-305a-41cd-8e2c-55f9b60f29a9");

fn v3() -> String {
    format!(
        r#"schema_version = 3
id = "{WORKSPACE_TEAM}"

[team]
name = "我的团队"
description = "帮助用户和智能体使用 NoEnding、找回工作脉络，并建立可长期协作的智能体与团队。"
guidelines = "本地约定"

[[positions]]
kind = "chief"
members = ["{MORA}"]
[positions.role]
id = "{CHIEF}"
name = "总负责人"
description = "统筹工作区团队，兼领总务处。"
prompt = "本地分工"

[[positions]]
kind = "specialist"
members = ["{MORA}"]
[positions.role]
id = "{WORKSPACE_STEWARD}"
name = "工作区管家"
description = "提供 NoEnding 使用帮助、工作区管理与记录接续，负责智能体设计与管理，以及团队和职位设计。"
prompt = "我的补充"

[[positions]]
kind = "office"
members = ["{TET}"]
[positions.role]
id = "{CUSTOM_DEVELOPMENT}"
name = "开发总监"
description = "Tet 牵头"
prompt = "跟进现有项目"

[[positions]]
kind = "office"
[positions.role]
id = "07062d1b-456a-4c4d-a043-77ffe0b683ad"
name = "ux总监"
"#
    )
}

fn add_project(db: &Db, id: &str) {
    db.upsert_project(&crate::domain::Project {
        id: id.into(),
        name: id.into(),
        git_id: None,
        name_customized: true,
        visibility: "normal".into(),
        created_at: "2025-01-01".into(),
        updated_at: "2025-01-01".into(),
    })
    .unwrap();
}

fn fixture() -> (tempfile::TempDir, NoEndingHome, Db) {
    let root = tempfile::tempdir().unwrap();
    let home = NoEndingHome::new(root.path().to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    create_role_directory(&directory(&home)).unwrap();
    for (agent, project) in [(MORA, "mora-profile"), (TET, "tet-profile")] {
        add_project(&db, project);
        let archive = home.root.join("agents").join(agent.to_string());
        fs::create_dir_all(&archive).unwrap();
        let path = archive.to_str().unwrap();
        crate::storage::workspace::insert_workspace_path_conn(&db.write(), path, project).unwrap();
        db.write().execute(
            "INSERT INTO project_agents(agent_id, project_id, workspace_path_id) VALUES (?1,?2,?3)",
            rusqlite::params![agent.to_string(), project, crate::workspace::path_identity(path)],
        ).unwrap();
    }
    (root, home, db)
}

#[test]
fn upgrade_preserves_tet_mora_local_fields_and_exact_original_bytes() {
    let (_root, home, db) = fixture();
    let original = v3().replace('\n', "\r\n");
    let version = files::document_hash(&original);
    let path = workspace_team_path(&home);
    fs::write(&path, &original).unwrap();
    assert_eq!(
        relocation_team_revision(&home).unwrap(),
        Some(version.clone())
    );
    assert!(
        !position_file_permissions_conn(&db.read(), &home, MORA)
            .unwrap()
            .vault
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let shipped = workspace_preset().unwrap();
    let view = list_teams(&db, &home).unwrap().teams.pop().unwrap();
    assert_eq!(view.positions.len(), 5);
    assert_eq!(view.positions[1].members, [MORA]);
    assert_eq!(view.positions[2].members, [TET]);
    assert_eq!(
        view.positions[2].role.version.id,
        CUSTOM_DEVELOPMENT.to_string()
    );
    assert!(
        position_file_permissions_conn(&db.read(), &home, MORA)
            .unwrap()
            .vault
    );
    assert!(
        !position_file_permissions_conn(&db.read(), &home, TET)
            .unwrap()
            .vault
    );
    let migrated = load(&directory(&home)).unwrap().unwrap();
    assert_eq!(migrated.stored.team.name, "我的团队");
    assert_eq!(migrated.stored.team.guidelines, "本地约定");
    assert_eq!(migrated.stored.team.description, shipped.team.description);
    let roles = &migrated.stored.positions;
    assert_eq!(roles.len(), 5);
    assert_eq!(roles[0].role.content().prompt, "本地分工");
    assert_eq!(
        roles[0].role.content().description,
        shipped.chief.description
    );
    assert_eq!(roles[0].members, [MORA]);
    assert!(!roles[0].file_permissions.vault);
    assert_eq!(roles[1].role.content().name, "档案管理员");
    assert_eq!(
        roles[1].role.content().description,
        shipped.position.description
    );
    assert_eq!(roles[1].role.content().prompt, "我的补充");
    assert_eq!(roles[1].members, [MORA]);
    assert!(roles[1].file_permissions.vault);
    assert_eq!(roles[2].role.id, CUSTOM_DEVELOPMENT);
    assert_eq!(roles[2].role.content().description, "Tet 牵头");
    assert_eq!(roles[2].role.content().prompt, "跟进现有项目");
    assert_eq!(roles[2].members, [TET]);
    assert_eq!(roles[3].role.content().name, "ux总监");
    assert_eq!(roles[4].role.content().name, shipped.testing.name);
    assert!(roles[2..]
        .iter()
        .all(|p| p.kind == TeamPositionKind::Office && !p.file_permissions.vault));
    let backup = directory(&home).join(format!("workspace.v3-{version}.toml"));
    assert_eq!(fs::read_to_string(backup).unwrap(), original);
    let revision = migrated.revision;
    assert_ne!(revision, version);
    assert_eq!(
        presets::load_synced(&directory(&home))
            .unwrap()
            .unwrap()
            .revision,
        revision
    );

    // A stale v3 editor must not be able to apply a stale write after migration.
    assert!(
        files::write_document(&directory(&home), WORKSPACE_FILE, Some(&version), &original)
            .is_err()
    );
    assert_eq!(relocation_team_revision(&home).unwrap(), Some(revision));
}

#[test]
fn no_name_matching_grants_no_revival_or_bootstrap_of_repurposed_seats() {
    let preset = workspace_preset().unwrap();
    for text in [
        v3().replace(&WORKSPACE_STEWARD.to_string(), &Uuid::new_v4().to_string()),
        v3().replace("工作区管家", "自定义职责"),
    ] {
        let mut team: StoredTeam = parse("v3", &text).unwrap();
        assert!(refresh(&mut team, &preset).unwrap());
        assert!(team.positions.iter().all(|p| !p.file_permissions.vault));
        assert!(!team
            .positions
            .iter()
            .any(|p| p.role.content().name == "档案管理员"));
    }
    let mut team: StoredTeam = parse("v3", &v3()).unwrap();
    team.positions.remove(1);
    refresh(&mut team, &preset).unwrap();
    assert!(!team
        .positions
        .iter()
        .any(|p| p.role.id == WORKSPACE_STEWARD));
}

#[test]
fn later_presets_update_untouched_fields_including_materialized_leads_only() {
    let mut preset = workspace_preset().unwrap();
    let mut team = new_team(&preset);
    let ids: Vec<_> = team.positions.iter().map(|p| p.role.id).collect();
    assert_eq!(ids.len(), 5);
    assert!(team.positions[2..]
        .iter()
        .all(|p| p.members.is_empty() && !p.file_permissions.vault));
    team.positions[1].file_permissions.vault = false;
    team.positions[2].file_permissions.vault = true;
    team.positions[2].members.push(TET);
    team.positions.remove(3);
    team.team.name = "由用户命名".into();
    team.team.guidelines = team.team.guidelines.replace('\n', "\r\n");
    let mut content = preset.project_lead.clone();
    content.name = "项目甲".into();
    content.description = String::new();
    let kind = TeamPositionKind::ProjectLead;
    let id = target_position_id(kind, "a");
    team.positions
        .push(StoredPosition::fixed(kind, id, Some("a".into()), content));
    let mut content = preset.task_lead.clone();
    content.name = "任务乙".into();
    let kind = TeamPositionKind::TaskLead;
    let id = target_position_id(kind, "b");
    team.positions
        .push(StoredPosition::fixed(kind, id, Some("b".into()), content));

    preset.team.name = "新版默认名".into();
    preset.team.guidelines = "新版规则".into();
    preset.chief.prompt = "新版总负责人".into();
    preset.position.description = "新版管理员".into();
    preset.project_lead.description = "新版项目简介".into();
    preset.project_lead.prompt = "新版项目职责".into();
    preset.task_lead.description = "新版任务简介".into();
    preset.development.name = "开发协调".into();
    preset.ux.name = "体验总监".into();
    assert!(refresh(&mut team, &preset).unwrap());
    assert!(!refresh(&mut team, &preset).unwrap());
    let roles = &team.positions;
    assert_eq!(roles.len(), 6);
    assert_eq!(team.team.name, "由用户命名");
    assert_eq!(team.team.guidelines, preset.team.guidelines);
    assert_eq!(roles[0].role.content().prompt, preset.chief.prompt);
    assert_eq!(
        roles[1].role.content().description,
        preset.position.description
    );
    assert!(!roles[1].file_permissions.vault);
    assert_eq!(roles[2].role.id, ids[2]);
    assert_eq!(roles[2].role.content().name, "开发协调");
    assert!(roles[2].file_permissions.vault);
    assert_eq!(roles[2].members, [TET]);
    assert!(!roles.iter().any(|r| r.role.id == ids[3]));
    assert_eq!(roles[4].role.content().name, "项目甲");
    assert_eq!(roles[4].role.content().description, "");
    assert_eq!(roles[4].role.content().prompt, preset.project_lead.prompt);
    assert_eq!(roles[5].role.content().name, "任务乙");
    assert_eq!(
        roles[5].role.content().description,
        preset.task_lead.description
    );
}

#[test]
fn unreadable_or_newer_team_is_never_rewritten_or_granted() {
    let (_root, home, db) = fixture();
    for text in [
        v3().replace("schema_version = 3", "schema_version = 4"),
        v3().replace("schema_version = 3", "schema_version = 99"),
        v3().replace(
            "kind = \"chief\"",
            "kind = \"chief\"\nfile_permissions = {vault = true}",
        ),
        v3().replace("kind = \"specialist\"", "kind = \"office\""),
    ] {
        fs::write(workspace_team_path(&home), &text).unwrap();
        assert!(position_file_permissions_conn(&db.read(), &home, MORA).is_err());
        assert!(list_teams(&db, &home).is_err());
        assert_eq!(
            fs::read_to_string(workspace_team_path(&home)).unwrap(),
            text
        );
    }
}

#[test]
fn desktop_grants_are_revisioned_and_follow_current_project_and_task_seats() {
    use crate::workspace::{project::merge_projects, workstream};
    let (_root, home, db) = fixture();
    for id in ["a", "b"] {
        add_project(&db, id);
    }
    let task = workstream::create_workstream(&db, "本次任务", "", &[]).unwrap();
    let task_id = target_position_id(TeamPositionKind::TaskLead, &task.id);
    let a = target_position_id(TeamPositionKind::ProjectLead, "a");
    let b = target_position_id(TeamPositionKind::ProjectLead, "b");
    let read = || list_teams(&db, &home).unwrap().teams.pop().unwrap();
    let gui = |edit| change_team(&db, &home, read().version, edit);
    let set = |id: Uuid, vault: bool| {
        serde_json::from_value::<TeamEdit>(serde_json::json!({
            "action": "set_position_permissions",
            "position_id": id,
            "file_permissions": { "vault": vault }
        }))
        .unwrap()
    };
    let allowed = || {
        position_file_permissions_conn(&db.read(), &home, TET)
            .unwrap()
            .vault
    };
    let granted = |id: Uuid| {
        read()
            .positions
            .into_iter()
            .find(|p| p.role.version.id == id.to_string())
            .unwrap()
            .file_permissions
            .vault
    };

    let stale = read().version;
    assert!(!granted(a) && !granted(b) && !granted(task_id));
    gui(set(a, true)).unwrap();
    gui(set(b, true)).unwrap();
    assert!(change_team(&db, &home, stale, set(a, false)).is_err());
    assert!(!allowed());
    gui(TeamEdit::Appoint {
        agent_id: TET,
        position_id: b,
    })
    .unwrap();
    assert!(allowed() && granted(b));
    // The unoccupied survivor cannot give its grant to an imported member.
    assert_eq!(merge_projects(&db, "a", "b").unwrap().survivor, "a");
    assert!(!granted(a) && !allowed());
    assert!(gui(set(b, true)).is_err());
    gui(set(a, true)).unwrap();
    assert!(granted(a) && allowed());
    gui(TeamEdit::Transfer {
        agent_id: TET,
        from_position_ids: vec![a],
        to_position_id: task_id,
    })
    .unwrap();
    assert!(granted(a) && !allowed());
    gui(set(task_id, true)).unwrap();
    assert!(allowed());
    gui(set(task_id, false)).unwrap();
    assert!(!allowed());
    gui(set(task_id, true)).unwrap();
    workstream::archive_workstream(&db, &task.id).unwrap();
    workstream::delete_workstream_permanently(&db, &task.id).unwrap();
    assert!(!allowed());
    assert!(gui(set(task_id, true)).is_err());
}

#[test]
fn interrupted_upgrade_never_overwrites_an_unrelated_backup_and_can_resume() {
    let (_root, home, db) = fixture();
    let original = v3();
    let path = workspace_team_path(&home);
    let version = files::document_hash(&original);
    let backup = directory(&home).join(format!("workspace.v3-{version}.toml"));
    fs::write(&path, &original).unwrap();
    fs::write(&backup, "another document").unwrap();
    assert!(list_teams(&db, &home).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(fs::read_to_string(&backup).unwrap(), "another document");
    fs::write(&backup, &original).unwrap();
    list_teams(&db, &home).unwrap();
    assert_eq!(fs::read_to_string(backup).unwrap(), original);
    assert_ne!(fs::read_to_string(path).unwrap(), original);
}
