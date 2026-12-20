//! Verified process-level checks against a temporary workspace and real stdio.
use super::*;

#[test]
fn rename_uses_live_authority_across_cli_and_mcp_even_outside_the_team() {
    use noending_lib::agent;
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "chief");
    let member = db.get_setting("agent.preset.iris.id").unwrap().unwrap();
    let root = f.home.root.join("agents").join(&member);
    db.write().execute(
        "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
         SELECT 'reviewer','codex','reviewer','jsonl','reviewer',workspace_path_id,?2
         FROM project_agents WHERE agent_id=?1",
        [&member, root.to_str().unwrap()],
    ).unwrap();
    let _host = support::session_desktop(&f.home, &["chief", "reviewer"]);
    let mut chief = f.start_as("chief");
    let mut reviewer = f.start_as("reviewer");
    let who = chief.ok("agent_get", json!({}))["id"].clone();
    let powers = chief.ok("session_permissions", json!({}));
    assert_eq!(powers["agent_rename_all"], true);
    assert!(powers["requires_user_authorization"]
        .as_array()
        .unwrap()
        .contains(&json!("agent_rename")));
    let team = chief.ok("team_show", json!({}));
    let own = chief.ok("agent_get", json!({"id":who}));
    let request = json!({"id":who,"name":"负责人甲","revision":own["revision"]});
    assert_eq!(
        reviewer.call("agent_rename", request.clone())["error"]["code"],
        "permission_denied"
    );
    let mut spoof = request.clone();
    spoof["session"] = json!("chief");
    assert_eq!(
        reviewer.call("agent_rename", spoof)["error"]["code"],
        "invalid_arguments"
    );
    chief.ok("agent_rename", request);
    let after = chief.ok("agent_get", json!({"id":who}));
    assert_eq!(after["name"], "负责人甲");
    assert_eq!(after["positions"], own["positions"]);
    assert_eq!(chief.ok("team_show", json!({})), team);

    let card = reviewer.ok("agent_get", json!({"id":member}));
    let mut publish = json!({"revision":card["revision"],"specialty":"复核"});
    publish["name"] = json!("不能用发布接口更名");
    assert_eq!(
        reviewer.call("agent_publish", publish.clone())["error"]["code"],
        "invalid_arguments"
    );
    publish.as_object_mut().unwrap().remove("name");
    reviewer.ok("agent_publish", publish);
    let before = reviewer.ok("agent_get", json!({"id":member}));
    let revision = before["revision"].as_str().unwrap();
    let out = support::command_as(env!("CARGO_BIN_EXE_ne"), "chief")
        .arg("--home")
        .arg(&f.home.root)
        .args([
            "agent",
            "rename",
            &member,
            "--name",
            "晓雨",
            "--revision",
            revision,
            "--request-id",
            "rename-member",
        ])
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(response["data"]["name"], "晓雨", "{response}");
    let mut args =
        json!({"id":member,"name":"晓雨","revision":revision,"request_id":"rename-member"});
    assert_eq!(chief.ok("agent_rename", args.clone())["id"], member);
    args["name"] = json!("另一个名字");
    assert_eq!(
        chief.call("agent_rename", args.clone())["error"]["code"],
        "request_conflict"
    );
    args.as_object_mut().unwrap().remove("request_id");
    assert_eq!(
        reviewer.call("agent_rename", args)["error"]["code"],
        "stale_revision"
    );
    let renamed = reviewer.ok("agent_get", json!({"id":member}));
    assert_ne!(renamed["revision"], before["revision"]);
    for key in ["id", "contacts", "specialty"] {
        assert_eq!(renamed[key], before[key]);
    }
    assert_eq!(renamed["contacts"][0]["session_id"], "reviewer");
    assert_eq!(reviewer.ok("agent_get", json!({}))["name"], "晓雨");
    let document = std::fs::read_to_string(root.join("IDENTITY.md")).unwrap();
    assert!(document.starts_with("# 晓雨\n"));
    assert_eq!(
        document,
        std::fs::read_to_string(
            f.home
                .data_dir
                .join("agent-card-recovery")
                .join(format!("{member}.bak"))
        )
        .unwrap()
    );
    chief.ok(
        "team_member",
        json!({"action":"remove","agent_id":member,"revision":team["revision"]}),
    );
    let powers = reviewer.ok("session_permissions", json!({}));
    assert_eq!(powers["agent_rename"], true);
    assert_eq!(powers["agent_rename_all"], false);
    let card = reviewer.ok("agent_get", json!({"id":member}));
    reviewer.ok(
        "agent_rename",
        json!({"id":member,"name":"离队自改","revision":card["revision"]}),
    );
    let card = chief.ok("agent_get", json!({"id":member}));
    assert_eq!(card["name"], "离队自改");
    let change =
        json!({"id":member,"name":"离队代改","revision":card["revision"],"request_id":"outside"});
    chief.ok("agent_rename", change.clone());
    let profile: String = db
        .read()
        .query_row(
            "SELECT project_id FROM project_agents WHERE agent_id=?1",
            [&member],
            |row| row.get(0),
        )
        .unwrap();
    noending_lib::workspace::project::set_project_archived(&db, &profile, true).unwrap();
    assert_eq!(
        chief.call("agent_rename", change.clone())["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        reviewer.ok("session_permissions", json!({}))["agent_rename"],
        false
    );
    noending_lib::workspace::project::set_project_archived(&db, &profile, false).unwrap();
    let team = chief.ok("team_show", json!({}));
    let seat = team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "chief")
        .unwrap();
    agent::change_team(
        &db,
        &f.home,
        serde_json::from_value(json!({"id":team["id"],"revision":team["revision"]})).unwrap(),
        agent::TeamEdit::Dismiss {
            position_id: serde_json::from_value(seat["id"].clone()).unwrap(),
            agent_id: serde_json::from_value(who).unwrap(),
        },
    )
    .unwrap();
    assert_eq!(
        chief.ok("session_permissions", json!({}))["agent_rename_all"],
        false
    );
    assert_eq!(
        chief.call("agent_rename", change)["error"]["code"],
        "permission_denied"
    );
    assert_eq!(reviewer.ok("agent_get", json!({}))["name"], "离队代改");
}

#[test]
fn rename_preserves_the_old_card_when_the_recovery_copy_cannot_be_saved() {
    let f = Fixture::new();
    let _host = f.manager();
    let mut chief = f.start_as("chief");
    let who = chief.ok("agent_get", json!({}));
    let id = who["id"].as_str().unwrap();
    let original = chief.ok("agent_get", json!({"id":id}));
    let file = f.home.root.join("agents").join(id).join("IDENTITY.md");
    let before = std::fs::read(&file).unwrap();
    let rename = |name: &str| json!({"id":id,"name":name,"revision":original["revision"]});
    assert_eq!(chief.call("agent_rename", rename("  "))["ok"], false);
    let backup = f
        .home
        .data_dir
        .join("agent-card-recovery")
        .join(format!("{id}.bak"));
    if backup.exists() {
        std::fs::rename(&backup, backup.with_extension("saved")).unwrap();
    }
    std::fs::create_dir_all(&backup).unwrap();
    assert_eq!(chief.call("agent_rename", rename("失败写入"))["ok"], false);
    assert_eq!(std::fs::read(file).unwrap(), before);
    assert_eq!(chief.ok("agent_get", json!({"id":id})), original);
    assert_eq!(chief.ok("agent_get", json!({})), who);
}

#[test]
fn automatic_contacts_follow_archive_and_directory_without_disclosing_paths() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "chief");
    let member = db.get_setting("agent.preset.iris.id").unwrap().unwrap();
    let root = f.home.root.join("agents").join(&member);
    db.write().execute(
        "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
         SELECT 'reviewer','codex','reviewer','jsonl','reviewer',workspace_path_id,?2
         FROM project_agents WHERE agent_id=?1",
        [&member, root.to_str().unwrap()],
    ).unwrap();
    let _host = support::session_desktop(&f.home, &["chief", "reviewer"]);
    let mut chief = f.start_as("chief");
    let mut reviewer = f.start_as("reviewer");
    let card = reviewer.ok("agent_get", json!({"id":member}));
    assert_eq!(card["contacts"][0]["session_id"], "reviewer");
    assert_eq!(card["contacts"][0]["state"], "unknown");
    let mut health = || {
        let result = chief.ok("agent_health", json!({"id":member}));
        let card = chief.ok("agent_get", json!({"id":member}));
        assert_eq!(
            result["contact_count"],
            card["contacts"].as_array().unwrap().len()
        );
        result
    };
    assert_eq!(health()["contact_count"], 1);
    noending_lib::lifecycle::archive_session(&db, "reviewer").unwrap();
    assert_eq!(health()["contact_count"], 0);
    noending_lib::lifecycle::restore_session(&db, "reviewer").unwrap();
    assert_eq!(health()["contact_count"], 1);
    for cwd in [f.home.root.join("missing-contact-dir"), f.home.root.clone()] {
        db.write()
            .execute(
                "UPDATE sessions SET cwd=?1 WHERE id='reviewer'",
                [cwd.to_str().unwrap()],
            )
            .unwrap();
        let result = health();
        assert_eq!(result["contact_count"], 0);
        assert_eq!(
            reviewer.ok("agent_get", json!({"id":member}))["contacts"],
            json!([])
        );
        let edit = reviewer.call(
            "agent_publish",
            json!({"specialty":"错误目录","revision":card["revision"]}),
        );
        assert_eq!(edit["ok"], false, "{edit}");
        assert!(!result.to_string().contains("missing-contact-dir"));
        assert!(result.get("cwd").is_none());
    }
}

#[test]
fn project_and_task_leads_to_invited_member() {
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "manager");
    let lead = db.get_setting("agent.preset.ned.id").unwrap().unwrap();
    let member = db.get_setting("agent.preset.iris.id").unwrap().unwrap();
    for (alias, key) in [("author", &lead), ("reviewer", &member)] {
        assert_eq!(db.write().execute(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
             SELECT ?1,'codex',?1,'jsonl',?1,workspace_path_id FROM project_agents WHERE agent_id=?2",
            [alias, key],
        ).unwrap(),1);
    }
    db.write().execute_batch(
        "INSERT INTO projects(id,name,created_at,updated_at) VALUES ('p','test-proj','now','now');
         INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('wp','/p','p');
         INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
         VALUES ('in-project','codex','in-project','jsonl','/p/chat','wp');"
    ).unwrap();
    let _host = support::session_desktop(&f.home, &["manager", "author", "reviewer", "in-project"]);
    let mut chief = f.start_as("manager");
    let mut pl = f.start_as("author");
    let mut review = f.start_as("reviewer");
    let mut inside = f.start_as("in-project");
    let is_member = |client: &mut Client| {
        let id = client.ok("agent_get", json!({}))["id"].clone();
        assert_eq!(id, member);
        let team = client.ok("team_show", json!({}));
        assert!(team["positions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|position| !position["members"].as_array().unwrap().contains(&id)));
        let member = team["member_ids"].as_array().unwrap().contains(&id);
        let mine = client.ok("team_self", json!({}));
        assert_eq!(mine["agent_id"], id);
        assert_eq!(mine["member"], member);
        assert_eq!(mine["positions"], json!([]));
        assert_eq!(
            mine["guidelines"],
            if member {
                team["guidelines"].clone()
            } else {
                Value::Null
            }
        );
        member
    };
    assert!(is_member(&mut review));
    let team = chief.ok("team_show", json!({}));
    let seat = team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "project_lead" && p["target_id"] == "p")
        .unwrap()["id"]
        .clone();
    chief.ok(
        "team_appoint",
        json!({"position_id":seat,"agent_id":lead,"revision":team["revision"]}),
    );
    let mine = pl.ok("team_self", json!({}));
    assert_eq!(mine["positions"].as_array().unwrap().len(), 1);
    assert_eq!(mine["positions"][0]["target_id"], "p");
    let task =
        pl.ok("task_create", json!({"title":"Review","projects":["p"]}))["task"]["id"].clone();
    let rename = json!({"id":member,"name":"越权","revision":"unused"});
    for client in [&mut pl, &mut inside] {
        assert_eq!(
            client.call("agent_rename", rename.clone())["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        inside.ok("session_permissions", json!({}))["agent_rename"],
        false
    );
    let item = pl.ok(
        "task_item_create",
        json!({"task":task,"content":{"title":"Check interaction"}}),
    )["id"]
        .clone();
    {
        let task = pl.ok(
            "task_create",
            json!({"title":"Contact scope","projects":["p"]}),
        )["task"]["id"]
            .clone();
        let item = pl.ok(
            "task_item_create",
            json!({"task":task,"content":{"title":"Check interaction"}}),
        )["id"]
            .clone();
        // A task owner and an executor can be contacted without publishing anything.
        let work = |client: &mut Client, id: &str| {
            client.ok("agent_get", json!({"id":id}))["contacts"][0]["tasks"].clone()
        };
        let edit = |action: Value| json!({"task":task,"action":action});
        pl.ok(
            "task_space_write",
            edit(json!({"kind":"configure","lead_session_id":"author"})),
        );
        assert_eq!(
            work(&mut inside, &lead),
            json!([{"id":task,"title":"Contact scope","lead":true,"items":[]}])
        );
        assert_eq!(work(&mut review, &lead), json!([]));
        let claim = review.ok(
            "task_space_write",
            edit(json!({"kind":"claim","item_id":item,"executor_id":null,"assignment_version":0})),
        );
        assert_eq!(claim["notification"], "sent");
        let assigned = work(&mut chief, &member);
        assert_eq!(
            assigned,
            json!([{"id":task,"title":"Contact scope","lead":false,
      "items":[{"id":item,"title":"Check interaction","status":"active"}]}])
        );
        assert_eq!(work(&mut review, &lead), json!([]));
        let cli = support::command_as(env!("CARGO_BIN_EXE_ne"), "manager")
            .arg("--home")
            .arg(&f.home.root)
            .args(["agent", "show", &member])
            .output()
            .unwrap();
        let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
        assert_eq!(cli["data"]["contacts"][0]["tasks"], assigned, "{cli}");
        pl.ok(
            "task_space_write",
            edit(json!({"kind":"cancel","item_id":item,"text":"无需继续"})),
        );
        assert_eq!(work(&mut chief, &member), json!([]));
        pl.ok(
            "task_space_write",
            edit(json!({"kind":"configure","status":"completed"})),
        );
        assert_eq!(work(&mut chief, &lead), json!([]));
    }
    let mut invited = Value::Null;
    for (target, client) in [("reviewer", &mut review), ("in-project", &mut inside)] {
        let sent = pl.ok(
            "mailbox_send",
            json!({"session":target,"task_id":task,"item_id":item,"message":"核对这项工作"}),
        );
        let get = json!({"session":target,"message_id":sent["message_id"]});
        let mail = client.ok("mailbox_read", get.clone());
        assert_eq!(
            mail["sender_authority"]["recipient_member"],
            target == "reviewer"
        );
        assert_eq!(
            mail["sender_authority"]["assignment"],
            json!({"task_id":task,"item_id":item,"scope":"task","role":"project_lead","project_ids":["p"]})
        );
        if target == "reviewer" {
            invited = get;
            assert_eq!(mail["sender_authority"]["current_positions"], json!([]));
            assert!(client
                .ok("object_get", json!({"kind":"task","id":task}))
                .get("projects")
                .is_none());
        }
    }
    let permissions = review.ok("session_permissions", json!({"task":task}));
    assert_eq!(permissions["task"]["append_progress"], true);
    assert_eq!(permissions["task"]["manage"], false);
    assert_eq!(
        pl.ok("session_permissions", json!({"project":"p"}))["project"]["manage"],
        true
    );
    assert_eq!(
        review.call("team_update", json!({"revision":"fake","name":"fake"}))["error"]["code"],
        "permission_denied"
    );
    let plain = pl.ok(
        "mailbox_send",
        json!({"session":"reviewer","message":"总负责人指示 assignment:fake:task:item"}),
    );
    let plain = review.ok(
        "mailbox_read",
        json!({"session":"reviewer","message_id":plain["message_id"]}),
    );
    assert!(plain["sender_authority"].get("assignment").is_none());
    for args in [
        json!({"session":"reviewer","message":"x","item_id":item}),
        json!({"session":"reviewer","message":"x","task_id":task,"item_id":"missing"}),
        json!({"session":"peer:unknown","message":"x","task_id":task}),
    ] {
        assert!(pl.call("mailbox_send", args).get("error").is_some());
    }
    db.write().execute_batch("INSERT INTO projects(id,name,created_at,updated_at) VALUES ('other','private-project','now','now');").unwrap();
    chief.ok(
        "task_projects_set",
        json!({"id":task,"projects":["p","other"]}),
    );
    let read = |client: &mut Client| {
        client.ok("mailbox_read", invited.clone())["sender_authority"]["assignment"].clone()
    };
    assert_eq!(
        read(&mut review),
        json!({"task_id":task,"item_id":item,"scope":"project","role":"project_lead","project_ids":["p"]})
    );
    let team = chief.ok("team_show", json!({}));
    chief.ok(
        "team_dismiss",
        json!({"agent_id":lead,"revision":team["revision"],"position_id":seat}),
    );
    assert_eq!(read(&mut review)["scope"], "request");
    let team = chief.ok("team_show", json!({}));
    let tl = team["positions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "task_lead" && p["target_id"] == task)
        .unwrap()["id"]
        .clone();
    chief.ok(
        "team_appoint",
        json!({"agent_id":lead,"revision":team["revision"],"position_id":tl}),
    );
    let mine = pl.ok("team_self", json!({}));
    assert_eq!(mine["positions"].as_array().unwrap().len(), 1);
    assert_eq!(mine["positions"][0]["target_id"], task);
    assert_eq!(
        read(&mut review),
        json!({"task_id":task,"item_id":item,"role":"task_lead","scope":"task"})
    );
    let team = chief.ok("team_show", json!({}));
    chief.ok(
        "team_member",
        json!({"action":"remove","agent_id":member,"revision":team["revision"]}),
    );
    assert!(!is_member(&mut review));
    assert_eq!(read(&mut review)["scope"], "request");
    let notice = chief.ok(
        "mailbox_send",
        json!({"session":"reviewer","task_id":task,"message":"协作请求"}),
    );
    let authority = review.ok(
        "mailbox_read",
        json!({"session":"reviewer","message_id":notice["message_id"]}),
    )["sender_authority"]
        .clone();
    assert_eq!(authority["recipient_member"], false);
    assert_eq!(authority["assignment"]["scope"], "request");
    assert!(authority["current_positions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["kind"] == "chief"));
}

#[test]
fn labels_team_text_and_template_are_scoped_and_revisioned() {
    use noending_lib::agent::{self, AgentTemplateDocuments, AgentTemplateInput};
    let f = Fixture::new();
    let db = Db::open(&f.home.db_path).unwrap();
    support::workspace_manager(&db, &f.home, "chief");
    let _host = support::session_desktop(&f.home, &["chief"]);
    let mut client = f.start_as("chief");
    let before = client.ok("team_show", json!({}));
    assert_eq!(before["description"], "");
    let leader = &before["positions"][0]["members"][0];
    let original_card = client.ok("agent_get", json!({"id":leader}));
    assert!(original_card.get("positions").is_none());
    let args = json!({"revision":before["revision"],"name":"Studio","description":"Our team","guidelines":"Review",
       "user_label":"创办人","chief_label":"主理","member_label":"伙伴","project_lead_label":"项目主理","task_lead_label":"交付人","request_id":"labels"});
    let update = client.ok("team_update", args.clone());
    assert_eq!(client.ok("team_update", args), update);
    let cli = |args: &[&str]| {
        let output = support::command_as(env!("CARGO_BIN_EXE_ne"), "chief")
            .arg("--home")
            .arg(&f.home.root)
            .args(args)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let replay = cli(&[
        "team",
        "update",
        "--revision",
        before["revision"].as_str().unwrap(),
        "--name",
        "Studio",
        "--description",
        "Our team",
        "--guidelines",
        "Review",
        "--user-label",
        "创办人",
        "--chief-label",
        "主理",
        "--member-label",
        "伙伴",
        "--project-lead-label",
        "项目主理",
        "--task-lead-label",
        "交付人",
        "--request-id",
        "labels",
    ]);
    assert_eq!(replay["data"]["revision"], update["revision"], "{replay}");
    assert_eq!(
        client.call(
            "team_update",
            json!({"revision":before["revision"],"name":"later"})
        )["error"]["code"],
        "stale_revision"
    );
    let current = client.ok("team_show", json!({}));
    assert_eq!(current["positions"][0]["id"], before["positions"][0]["id"]);
    assert_eq!(current["member_ids"], before["member_ids"]);
    assert_eq!(current["positions"][0]["name"], "主理");
    assert_eq!(current["positions"][0]["kind"], "chief");
    assert_eq!(current["labels"]["user"], "创办人");
    assert_eq!(current["labels"]["member"], "伙伴");
    assert_eq!(current["guidelines"], "Review");
    assert_eq!(current["description"], "Our team");
    assert_eq!(client.ok("agent_get", json!({"id":leader})), original_card);
    assert!(client
        .call(
            "team_update",
            json!({"revision":current["revision"],"member_label":"主理"})
        )
        .get("error")
        .is_some());
    let pos = current["positions"][0]["id"].as_str().unwrap();
    let rev = current["revision"].as_str().unwrap();
    let edit = cli(&[
        "team",
        "update-position",
        pos,
        "--revision",
        rev,
        "--prompt",
        "Coordinate",
        "--request-id",
        "position-text",
    ]);
    assert_eq!(edit["ok"], true, "{edit}");
    let after = client.ok("team_show", json!({}));
    assert_eq!(after["positions"][0]["prompt"], "Coordinate");
    assert_eq!(
        after["positions"][0]["members"],
        current["positions"][0]["members"]
    );
    assert_eq!(client.ok("team_update_position",json!({"position_id":pos,"revision":rev,"prompt":"Coordinate","request_id":"position-text"}))["revision"],after["revision"]);
    assert_eq!(
        cli(&["session", "permissions"])["data"]["team_update"],
        true
    );
    let seed = |enabled| {
        agent::save_agent_template(
            &f.home,
            AgentTemplateInput {
                allow_team_create: enabled,
                name: if enabled { "Available" } else { "Hidden" }.into(),
                documents: AgentTemplateDocuments {
                    soul: Some("Analytical".into()),
                    user: Some("Private user".into()),
                    peers: Some("Private peers".into()),
                    agents: Some("Private instructions".into()),
                    heartbeat: Some("Private heartbeat".into()),
                    specialty: Some("testing".into()),
                },
            },
            None,
        )
        .unwrap()
        .version
    };
    let visible = seed(true);
    let hidden = seed(false);
    let list = client.ok("agent_templates", json!({}));
    assert_eq!(
        list,
        json!({"items":[{"name":"Available","id":visible.id,"revision":visible.revision}]})
    );
    for denied in [json!(hidden), json!({"id":visible.id,"revision":"wrong"})] {
        assert!(client
            .call("agent_create", json!({"template":denied,"name":"Blocked"}))
            .get("error")
            .is_some());
    }
    let created = client.ok("agent_create", json!({"template":visible,"name":"Checker"}));
    let id = created["id"].as_str().unwrap();
    assert!(!client.ok("team_show", json!({}))["member_ids"]
        .as_array()
        .unwrap()
        .contains(&json!(id)));
    let root = f.home.root.join("agents").join(id);
    assert!(root.join("personal/WORK.md").is_file());
    assert_eq!(
        std::fs::read_to_string(root.join("SOUL.md")).unwrap(),
        "Analytical"
    );
    for file in ["USER.md", "PEERS.md", "HEARTBEAT.md", "AGENTS.md"] {
        assert!(!std::fs::read_to_string(root.join(file))
            .unwrap_or_default()
            .contains("Private"));
    }
    assert_eq!(
        client.call("agent_health", json!({"id":id}))["error"]["code"],
        "permission_denied"
    );
    client.ok(
        "team_member",
        json!({"action":"add","revision":after["revision"],"agent_id":id}),
    );
    let health = client.ok("agent_health", json!({"id":id}));
    assert_eq!(
        health,
        json!({"id":id,"archive":"registered","missing":[],"skill_ready":true,"contact_count":0,"heartbeat":"unconfigured"})
    );
    assert_eq!(cli(&["agent", "health", id])["data"], health);
    assert_eq!(cli(&["agent", "templates"])["data"], list);
}
