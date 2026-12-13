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
    create_storage_directory(&directory(&home)).unwrap();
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
fn retired_template_references_keep_only_the_local_duties() {
    let (_root, home, db) = fixture();
    let path = workspace_team_path(&home);
    let source = v3().replacen(
        "prompt = \"本地分工\"",
        &format!("prompt = \"本地分工\"\ntemplate_id = \"{CUSTOM_DEVELOPMENT}\"\ntemplate_baseline = \"old\""),
        1,
    );
    let backup = directory(&home).join(format!(
        "workspace.v3-{}.toml",
        files::document_hash(&source)
    ));
    fs::write(&path, &source).unwrap();
    for _ in 0..2 {
        let team = list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let chief = &team.positions[0];
        assert_eq!(chief.role.content.prompt, "本地分工");
        assert_eq!(chief.members, [MORA]);
        assert_eq!(
            chief.role.content.description,
            "统筹工作区团队，兼领总务处。"
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("template_id"));
        assert!(!text.contains("template_baseline"));
    }
    assert_eq!(fs::read_to_string(backup).unwrap(), source);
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
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let shipped = workspace_preset().unwrap();
    let view = list_teams(&db, &home).unwrap().teams.pop().unwrap();
    assert_eq!(view.positions.len(), 1);
    assert_eq!(view.positions[0].members, [MORA]);
    assert_eq!(view.member_ids, [MORA, TET]);
    assert_eq!(view.content.name, "我的团队");
    assert_eq!(view.content.guidelines, "本地约定");
    assert_eq!(view.content.description, shipped.team.description);
    assert_eq!(view.positions[0].role.content.prompt, "本地分工");
    assert_eq!(
        view.positions[0].role.content.description,
        shipped.chief.description
    );
    let backup = directory(&home).join(format!("workspace.v3-{version}.toml"));
    assert_eq!(fs::read_to_string(backup).unwrap(), original);
    assert_eq!(
        load(&directory(&home))
            .unwrap()
            .unwrap()
            .stored
            .schema_version,
        5
    );
}

#[test]
fn v4_ignores_old_archive_flags_and_keeps_members_and_duties() {
    let (_root, home, db) = fixture();
    add_project(&db, "project");
    let preset = workspace_preset().unwrap();
    let mut stored: StoredTeam = parse("fixture", &v3()).unwrap();
    stored.schema_version = 4;
    let mut old = Defaults::shipped(&preset);
    old.0.insert(
        "position".into(),
        Fields::role(&stored.positions[1].role.content()),
    );
    stored.preset = Some(old);
    stored.positions[0].members.clear();
    let mut role = preset.project_lead.clone();
    role.prompt = "本地项目职责".into();
    role.description.clear();
    let mut seat = StoredPosition::fixed(
        TeamPositionKind::ProjectLead,
        target_position_id(TeamPositionKind::ProjectLead, "project"),
        Some("project".into()),
        role,
    );
    seat.members = vec![TET];
    stored.positions.push(seat);
    let original = toml_edit::ser::to_string_pretty(&stored)
        .unwrap()
        .replace(
            "kind = \"chief\"",
            "kind = \"chief\"\nfile_permissions = { vault = true }",
        )
        .replace('\n', "\r\n");
    let path = workspace_team_path(&home);
    fs::write(&path, &original).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let view = list_teams(&db, &home).unwrap().teams.pop().unwrap();
    assert_eq!(view.member_ids, [MORA, TET]);
    assert_eq!(view.positions.len(), 2);
    assert!(view.positions[0].members.is_empty());
    assert!(serde_json::to_value(&view).unwrap()["positions"][0]
        .get("file_permissions")
        .is_none());
    assert_eq!(view.positions[1].members, [TET]);
    assert_eq!(view.positions[1].role.content.prompt, "本地项目职责");
    assert_eq!(view.positions[1].role.content.description, "");
    assert_eq!(view.content.guidelines, "本地约定");
    assert!(change_team(
        &db,
        &home,
        view.version.clone(),
        TeamEdit::Appoint {
            agent_id: MORA,
            position_id: CUSTOM_DEVELOPMENT
        }
    )
    .is_err());
    let backup = directory(&home).join(format!(
        "workspace.v4-{}.toml",
        files::document_hash(&original)
    ));
    assert_eq!(fs::read_to_string(backup).unwrap(), original);
    let upgraded = fs::read_to_string(&path).unwrap();
    assert!(!upgraded.contains("specialist") && !upgraded.contains("office"));
    prepare_workspace_team_locked(&db, &home, Some(MORA)).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), upgraded);
    let corrupt = upgraded.replace("kind = \"chief\"", "kind = \"specialist\"");
    fs::write(&path, &corrupt).unwrap();
    assert!(list_teams(&db, &home).is_err());
}

#[test]
fn early_show_then_profile_seeding_is_once_even_after_removal() {
    let (_temp, home, db) = fixture();
    let read = || list_teams(&db, &home).unwrap().teams.pop().unwrap();
    assert!(read().member_ids.is_empty());
    prepare_workspace_team_locked(&db, &home, Some(MORA)).unwrap();
    assert_eq!(read().member_ids, [MORA]);
    assert!(seed_team_members_locked(&db, &home, &[TET, Uuid::new_v4()]).is_err());
    assert_eq!(read().member_ids, [MORA]);
    seed_team_members_locked(&db, &home, &[MORA, TET, TET]).unwrap();
    let seeded = read();
    assert_eq!(seeded.member_ids, [MORA, TET]);
    change_team(
        &db,
        &home,
        seeded.version,
        TeamEdit::RemoveMember { agent_id: TET },
    )
    .unwrap();
    let revision = read().version.revision;
    let reopened = Db::open(&home.db_path).unwrap();
    seed_team_members_locked(&reopened, &home, &[MORA, TET]).unwrap();
    assert_eq!(read().version.revision, revision);
    assert_eq!(read().member_ids, [MORA]);
}

#[test]
fn later_presets_update_untouched_fields_including_materialized_leads_only() {
    let mut preset = workspace_preset().unwrap();
    let mut team = new_team(&preset);
    team.team.name = "由用户命名".into();
    let mut content = preset.project_lead.clone();
    content.description.clear();
    content.name = "项目甲".into();
    team.positions.push(StoredPosition::fixed(
        TeamPositionKind::ProjectLead,
        target_position_id(TeamPositionKind::ProjectLead, "a"),
        Some("a".into()),
        content,
    ));
    preset.chief.prompt = "更新的说明".into();
    preset.team.guidelines = "新约定".into();
    preset.project_lead.description = "新职责".into();
    preset.project_lead.prompt = "新提示".into();
    assert!(refresh(&mut team, &preset).unwrap());
    assert!(!refresh(&mut team, &preset).unwrap());
    assert_eq!(team.team.name, "由用户命名");
    assert_eq!(team.team.guidelines, preset.team.guidelines);
    assert_eq!(team.positions[0].role.content().prompt, preset.chief.prompt);
    assert_eq!(team.positions[1].role.content().name, "项目甲");
    assert_eq!(team.positions[1].role.content().description, "");
    assert_eq!(
        team.positions[1].role.content().prompt,
        preset.project_lead.prompt
    );
}

#[test]
fn unreadable_or_newer_team_is_never_rewritten_or_granted() {
    let (_root, home, db) = fixture();
    for text in [
        v3().replace("schema_version = 3", "schema_version = 4"),
        v3().replace("schema_version = 3", "schema_version = 99"),
        v3().replace("kind = \"specialist\"", "kind = \"office\""),
    ] {
        fs::write(workspace_team_path(&home), &text).unwrap();
        assert!(list_teams(&db, &home).is_err());
        assert_eq!(
            fs::read_to_string(workspace_team_path(&home)).unwrap(),
            text
        );
    }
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

#[test]
fn promoted_or_removed_members_cannot_reactivate_deleted_or_conflicting_seats() {
    use crate::workspace::{project::merge_projects, workstream};
    use TeamEdit::*;
    for removal in [false, true] {
        let (_root, home, db) = fixture();
        let read = || list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let edit = |change| change_team(&db, &home, read().version, change).unwrap();
        let seat = |target| target_position_id(TeamPositionKind::ProjectLead, target);
        for (target, member) in [("a", MORA), ("b", TET)] {
            add_project(&db, target);
            edit(Appoint {
                agent_id: member,
                position_id: seat(target),
            });
        }
        let task = workstream::create_workstream(&db, "old", "", &[]).unwrap();
        let deleted = target_position_id(TeamPositionKind::TaskLead, &task.id);
        edit(Appoint {
            agent_id: MORA,
            position_id: deleted,
        });
        workstream::archive_workstream(&db, &task.id).unwrap();
        workstream::delete_workstream_permanently(&db, &task.id).unwrap();
        merge_projects(&db, "a", "b").unwrap();
        let vacant = || {
            read()
                .positions
                .into_iter()
                .find(|p| p.kind == TeamPositionKind::ProjectLead)
                .unwrap()
                .members
                .is_empty()
        };
        assert!(vacant());
        if removal {
            edit(RemoveMember { agent_id: MORA });
            assert_eq!(read().member_ids, [TET]);
        } else {
            edit(Appoint {
                agent_id: MORA,
                position_id: CHIEF,
            });
            assert_eq!(read().positions[0].members, [MORA]);
            edit(Dismiss {
                agent_id: MORA,
                position_id: CHIEF,
            });
        }
        assert!(vacant());
        let stored = load(&directory(&home)).unwrap().unwrap().stored;
        assert_eq!(stored.previous_project_positions.len(), 2);
        assert!(stored.positions.iter().all(|p| p.members.is_empty()));
        assert!(stored.positions.iter().any(|p| p.role.id == deleted));
    }
}

#[test]
fn v4_with_a_deleted_lead_for_the_current_chief_is_still_readable() {
    let (_root, home, db) = fixture();
    let preset = workspace_preset().unwrap();
    let mut stored: StoredTeam = parse("fixture", &v3()).unwrap();
    stored.schema_version = 4;
    let mut old = Defaults::shipped(&preset);
    old.0.insert(
        "position".into(),
        Fields::role(&stored.positions[1].role.content()),
    );
    stored.preset = Some(old);
    let kind = TeamPositionKind::ProjectLead;
    let mut previous = StoredPosition::fixed(
        kind,
        target_position_id(kind, "gone"),
        Some("gone".into()),
        preset.project_lead,
    );
    previous.members = vec![MORA];
    stored.positions.push(previous);
    write_toml(&directory(&home), WORKSPACE_FILE, None, &stored).unwrap();
    let read = || list_teams(&db, &home).unwrap().teams.pop().unwrap();
    assert_eq!(read().positions[0].members, [MORA]);
    add_project(&db, "gone");
    assert!(read().positions[1].members.is_empty());
}

#[test]
fn removing_a_migrated_member_before_first_preset_startup_is_respected() {
    let (_root, home, db) = fixture();
    fs::write(workspace_team_path(&home), v3()).unwrap();
    let read = || list_teams(&db, &home).unwrap().teams.pop().unwrap();
    let team = read();
    assert_eq!(team.member_ids, [MORA, TET]);
    change_team(
        &db,
        &home,
        team.version,
        TeamEdit::RemoveMember { agent_id: TET },
    )
    .unwrap();
    prepare_workspace_team_locked(&db, &home, Some(MORA)).unwrap();
    seed_team_members_locked(&db, &home, &[MORA, TET]).unwrap();
    assert_eq!(read().member_ids, [MORA]);
    assert!(load(&directory(&home))
        .unwrap()
        .unwrap()
        .stored
        .removed_before_seed
        .is_empty());
}

#[test]
fn membership_writer_rechecks_active_chief_and_rejects_non_membership_edits() {
    use crate::domain::AgentTool;
    use TeamEdit::*;
    let (_root, home, db) = fixture();
    prepare_workspace_team_locked(&db, &home, Some(MORA)).unwrap();
    let path = crate::workspace::path_identity(
        home.root
            .join("agents")
            .join(MORA.to_string())
            .to_str()
            .unwrap(),
    );
    let session = db
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "chief",
            None,
            None,
            Some(&path),
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let read = || list_teams(&db, &home).unwrap().teams.pop().unwrap();
    let apply =
        |edit| change_appointment_as_session(&db, &home, &session, &read().version.revision, edit);
    let add = || AddMember { agent_id: TET };
    let remove = || RemoveMember { agent_id: TET };
    apply(add()).unwrap();
    assert!(apply(Update {
        input: read().content
    })
    .is_err());
    assert!(apply(RemoveMember { agent_id: MORA }).is_err());
    let seat = CHIEF;
    let gui = |edit| change_team(&db, &home, read().version, edit).unwrap();
    gui(Dismiss {
        agent_id: MORA,
        position_id: seat,
    });
    assert!(apply(remove()).is_err());
    add_project(&db, "p");
    let project = target_position_id(TeamPositionKind::ProjectLead, "p");
    gui(Appoint {
        agent_id: MORA,
        position_id: project,
    });
    assert!(apply(remove()).is_err());
    gui(Transfer {
        agent_id: MORA,
        from_position_ids: vec![project],
        to_position_id: seat,
    });
    apply(remove()).unwrap();
    crate::lifecycle::archive_session(&db, &session).unwrap();
    assert!(apply(add()).is_err());
    assert_eq!(read().member_ids, [MORA]);
}

#[test]
fn old_default_introduction_clears_without_rewriting_user_text_or_labels() {
    let mut previous = workspace_preset().unwrap();
    assert_eq!(previous.team.description, "");
    previous.team.description = "上个版本的目标".into();
    let mut stored = new_team(&previous);
    stored.team.labels.chief = "主理人".into();
    let mut customized = new_team(&previous);
    customized.team.description = "个人工作室".into();
    let now = workspace_preset().unwrap();
    assert!(refresh(&mut stored, &now).unwrap());
    assert_eq!(stored.team.description, "");
    assert_eq!(stored.team.labels.chief, "主理人");
    assert!(refresh(&mut customized, &now).unwrap());
    assert_eq!(customized.team.description, "个人工作室");
}

#[test]
fn labels_follow_default_rules_across_edits_but_never_rewrite_custom_text() {
    let (_root, home, db) = fixture();
    let first = list_teams(&db, &home).unwrap().teams.pop().unwrap();
    let save = |team: Team, user: &str, chief: &str| {
        let mut input = team.content;
        input.labels.user = user.into();
        input.labels.chief = chief.into();
        change_team(&db, &home, team.version, TeamEdit::Update { input }).unwrap()
    };
    let mut first = save(first, "用户代表", "统筹");
    assert!(first.content.guidelines.starts_with("用户代表可以直接安排"));
    assert!(first.positions[0]
        .role
        .content
        .prompt
        .contains("作为用户代表的日常联系人"));
    let mut content = first.positions.remove(0).role.content;
    content.description = "用户本人写的文字，保留总负责人这个词。".into();
    let second = change_team(
        &db,
        &home,
        first.version,
        TeamEdit::UpdatePosition {
            position_id: CHIEF,
            input: content,
        },
    )
    .unwrap();
    let mut third = save(second, "委托人", "主理人");
    assert_eq!(
        third.positions[0].role.content.description,
        "用户本人写的文字，保留总负责人这个词。"
    );
    assert!(third.positions[0]
        .role
        .content
        .prompt
        .contains("作为委托人的日常联系人"));
    assert!(third
        .content
        .guidelines
        .starts_with("委托人可以直接安排任何成员。主理人"));
    third.content.guidelines = "用户指定的总负责人。".into();
    let fourth = save(third, "发起人", "统筹");
    assert_eq!(fourth.content.guidelines, "用户指定的总负责人。");
}
