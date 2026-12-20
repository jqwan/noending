use super::*;
use crate::workspace::workstream;

struct Space {
    _root: tempfile::TempDir,
    home: NoEndingHome,
    db: Db,
    task: String,
    item: String,
}
impl Space {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home =
            NoEndingHome::new(root.path().canonicalize().unwrap().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        for actor in ["planning", "engineering", "technical", "design", "quality"] {
            db.write().execute("INSERT INTO sessions(id,title,agent_tool,root_native_session_id,source_kind,source_path) VALUES(?1,?1,'codex',?1,'test','test')",[actor]).unwrap();
        }
        let task = workstream::create_workstream(
            &db,
            "任务协作与共享文档重构",
            "在同一任务内并行交付和复测",
            &[],
        )
        .unwrap()
        .id;
        let item = task_items::create(
            &db,
            &task,
            task_items::CreateItem {
                title: "实现文档历史".into(),
                description: None,
            },
        )
        .unwrap()
        .id;
        Self {
            _root: root,
            home,
            db,
            task,
            item,
        }
    }
    fn call(&self, actor: Option<&str>, action: Value) -> Result<Value> {
        write(
            &self.db,
            &self.task,
            &action,
            actor,
            actor.is_none(),
            &new_id(),
            &self.home,
        )
    }
    fn get(&self, query: Value) -> Value {
        read(&self.db, &self.home, &self.task, &query, None, true).unwrap()
    }
}

#[test]
fn immutable_versions_search_section_conflict_and_restore() {
    let f = Space::new();
    let original =
        "# 前言\n甲\n## 统一接口\n示例\n~~~md\n# 注释\n~~~\n### 接手\n正文\n## 其他\n未公开";
    let create =
        json!({"kind":"save_document","title":"设计","body":original,"item_ids":[f.item,f.item]});
    let v = f.call(Some("technical"), create).unwrap();
    let id = &v["id"];
    let q = json!({"kind":"document","id":id});
    let old = f.get(q.clone());
    assert_eq!(old["item_ids"], json!([f.item]));
    assert_eq!(
        f.get(json!({"kind":"document","id":id,"section":"统一接口"}))["body"],
        "## 统一接口\n示例\n~~~md\n# 注释\n~~~\n### 接手\n正文\n"
    );
    let results = f.get(json!({"kind":"documents","search":"正文","item_id":f.item}));
    assert_eq!(results["items"][0]["id"], *id);
    assert!(results["items"][0].get("body").is_none());
    let change =
        json!({"kind":"save_document","id":id,"base_version":1,"title":"新版","body":"联测"});
    assert!(f.call(Some("design"), change.clone()).is_err());
    assert!(write(
        &f.db,
        &f.task,
        &change,
        Some("design"),
        true,
        &new_id(),
        &f.home
    )
    .is_err());
    assert_eq!(
        f.call(Some("technical"), change.clone()).unwrap()["version"],
        2
    );
    assert!(f.call(None, change).is_err());
    let restore = json!({"kind":"restore_document","id":id,"base_version":2,"version":1});
    assert_eq!(f.call(None, restore).unwrap()["version"], 3);
    assert_eq!(f.get(q.clone())["body"], original);
    assert_eq!(
        f.get(json!({"kind":"document","id":id,"version":2}))["body"],
        "联测"
    );
    let other = workstream::create_workstream(&f.db, "另一个任务", "", &[])
        .unwrap()
        .id;
    assert!(read(&f.db, &f.home, &other, &q, None, true).is_err());
    assert!(write(
        &f.db,
        &other,
        &json!({"kind":"save_document","title":"外部","body":"","item_ids":[f.item]}),
        None,
        true,
        &new_id(),
        &f.home
    )
    .is_err());
    assert_eq!(
        read(
            &f.db,
            &f.home,
            &other,
            &json!({"kind":"documents"}),
            None,
            true
        )
        .unwrap()["items"],
        json!([])
    );
    workstream::archive_workstream(&f.db, &f.task).unwrap();
    assert_eq!(f.get(q.clone())["can_edit"], false);
    assert!(f
        .call(
            None,
            json!({"kind":"save_document","title":"外部","body":""})
        )
        .is_err());
    workstream::restore_workstream(&f.db, &f.task).unwrap();
    assert_eq!(f.get(q)["versions"].as_array().unwrap().len(), 3);
}

#[test]
fn atomic_invitation_with_durable_receipt_survives_interruption() {
    let f = Space::new();
    let request_id = new_id();
    let request = json!({"kind":"invite","item_id":f.item,"target_id":"engineering","executor_id":null,"assignment_version":0});
    let send =
        |db: &Db, action: &Value| write(db, &f.task, action, None, true, &request_id, &f.home);
    let before = f.get(json!({"kind":"overview"}));
    f.db.write().execute_batch("CREATE TEMP TRIGGER force_error BEFORE INSERT ON task_space_requests BEGIN SELECT RAISE(ABORT,'lost connection'); END;").unwrap();
    assert!(send(&f.db, &request).is_err());
    assert_eq!(f.get(json!({"kind":"overview"})), before);
    assert_eq!(
        f.db.mailbox_list("engineering", "unread", None, 10)
            .unwrap()
            .total,
        0
    );
    f.db.write()
        .execute_batch("DROP TRIGGER force_error;")
        .unwrap();
    let result = send(&f.db, &request).unwrap();
    assert_eq!(result["notification"], "sent");
    let reopened = Db::open(&f.home.db_path).unwrap();
    assert_eq!(send(&reopened, &request).unwrap(), result);
    assert!(send(&reopened, &json!({"kind":"decision","text":"conflict"})).is_err());
    let inbox = reopened
        .mailbox_list("engineering", "unread", None, 10)
        .unwrap();
    assert_eq!(inbox.total, 1);
    assert_eq!(inbox.items.len(), 1);
    let delta = f.get(json!({"kind":"history","after":before["cursor"]}));
    assert_eq!(delta["activities"].as_array().unwrap().len(), 1);
    assert_eq!(delta["activities"][0]["id"], result["activity_id"]);
    assert_eq!(
        f.get(json!({"kind":"overview"}))["items"][0]["executor_id"],
        Value::Null
    );
}

#[test]
fn five_sessions_work_in_parallel_handoff_submit_retest_and_sign_off() {
    let f = Space::new();
    let task = &f.task;
    let item = &f.item;
    let ux = task_items::create(
        &f.db,
        task,
        task_items::CreateItem {
            title: "交互原型".into(),
            description: None,
        },
    )
    .unwrap()
    .id;
    f.call(None,json!({"kind":"configure","status":"active","priority":"high","criteria":"双端同一版本通过"})).unwrap();
    let doc=f.call(Some("planning"),json!({"kind":"save_document","title":"验收计划","body":"Mac 和 Windows","item_ids":[item,ux]})).unwrap();
    for (i, worker) in [(item, "engineering"), (&ux, "design")] {
        f.call(
            Some(worker),
            json!({"kind":"claim","item_id":i,"executor_id":null,"assignment_version":0}),
        )
        .unwrap();
    }
    f.call(
        Some("design"),
        json!({"kind":"block","item_id":ux,"text":"等待接口","next_step":"拿到字段后接入"}),
    )
    .unwrap();
    f.call(Some("engineering"),json!({"kind":"handoff","item_id":item,"executor_id":"engineering","target_id":"technical","assignment_version":1,"text":"接口已完成，待复测"})).unwrap();
    f.call(
        Some("technical"),
        json!({"kind":"claim","item_id":item,"executor_id":"engineering","assignment_version":2}),
    )
    .unwrap();
    let submit = |v: &str| {
        f.call(Some("technical"),json!({"kind":"submit","version":v,"text":"验收包","item_id":item,"document_id":doc["id"],"document_version":1})).unwrap()["activity_id"].clone()
    };
    let first = submit("build-1");
    let state = f.get(json!({"kind":"overview"}));
    assert_eq!(state["counts"]["blocked"], 1);
    assert_eq!(state["counts"]["review"], 1);
    task_items::append_from_session(&f.db, task, item, "Mac 通过，Windows 待核对", "quality")
        .unwrap();
    let accept = |id: &Value, approve: bool| {
        f.call(
            None,
            json!({"kind":"review","item_id":item,"submission_id":id,"approved":approve,
        "text":if approve{"两端通过"}else{"退回"},"remaining":if approve{""}else{"Windows"}}),
        )
    };
    accept(&first, false).unwrap();
    let second = submit("build-2");
    assert!(accept(&first, true).is_err());
    accept(&second, true).unwrap();
    f.call(Some("design"), json!({"kind":"resume","item_id":ux}))
        .unwrap();
    let submitted = f
        .call(
            Some("design"),
            json!({"kind":"submit","version":"ui-2","text":"已联调","item_id":ux}),
        )
        .unwrap();
    f.call(None,json!({"kind":"review","item_id":ux,"submission_id":submitted["activity_id"],"approved":true,"text":"通过"})).unwrap();
    let done = f.get(json!({"kind":"overview"}));
    assert_eq!(done["counts"]["completed"], 2);
    assert_eq!(done["status"], "active");
    f.call(
        None,
        json!({"kind":"configure","status":"completed","text":"确认验收"}),
    )
    .unwrap();
    assert_eq!(f.get(json!({"kind":"overview"}))["status"], "completed");
}

#[test]
fn paging_documents_keeps_unique_ids_and_freezes_search_across_edits() {
    let f = Space::new();
    let create = |title: &str| {
        f.call(
            None,
            json!({"kind":"save_document","title":title,"body":"计划"}),
        )
        .unwrap()
    };
    let a = create("A");
    create("B");
    create("C");
    create("D");
    let first = f.get(json!({"kind":"documents","search":"计划","limit":2}));
    assert_eq!(first["items"][1]["title"], "C");
    f.call(
        None,
        json!({"kind":"save_document","id":a["id"],"base_version":1,"title":"A","body":"结论"}),
    )
    .unwrap();
    let live = f.get(json!({"kind":"documents","limit":2,"offset":2}));
    assert_eq!(live["items"][0]["title"], "B");
    assert_eq!(live["items"][1]["version"], 2);
    create("E");
    let second=f.get(json!({"kind":"documents","search":"计划","limit":2,"offset":2,"snapshot":first["snapshot"]}));
    assert_eq!(second["items"][0]["title"], "B");
    assert_eq!(second["items"][1]["title"], "A");
    assert_eq!(second["items"][1]["version"], 1);
    assert_eq!(second["more"], false);
    assert_eq!(f.get(json!({"kind":"documents"}))["items"][0]["title"], "E");
}

#[test]
fn paused_and_superseded_assignments_keep_mail_without_waking_stale_executors() {
    let f = Space::new();
    let invite = |target: &str, version: i64| {
        f.call(
            None,
            json!({"kind":"invite","target_id":target,
        "assignment_version":version,"item_id":f.item,"executor_id":null}),
        )
        .unwrap()
    };
    let reminders = |actor: &str| f.db.mailbox_unread_ids(actor).unwrap().len();
    invite("engineering", 0);
    assert_eq!(reminders("engineering"), 1);
    f.call(None, json!({"kind":"configure","status":"paused"}))
        .unwrap();
    assert_eq!(reminders("engineering"), 0);
    f.call(None, json!({"kind":"configure","status":"active"}))
        .unwrap();
    assert_eq!(reminders("engineering"), 1);
    invite("design", 1);
    assert_eq!(reminders("engineering"), 0);
    assert_eq!(reminders("design"), 1);
    f.call(
        Some("design"),
        json!({"kind":"claim","assignment_version":2,"executor_id":null,"item_id":f.item}),
    )
    .unwrap();
    assert_eq!(reminders("design"), 0);
    assert_eq!(f.db.mailbox_unread("engineering").unwrap(), 1);
    assert_eq!(f.db.mailbox_unread("design").unwrap(), 1);
}

#[test]
fn only_the_explicit_current_manager_session_receives_task_updates() {
    use crate::{domain::AgentTool, workspace::wiring::WorkspaceLayer};
    let f = Space::new();
    let base = f._root.path();
    let roots = crate::skills::Roots {
        home: base.into(),
        codex: base.join("codex"),
        claude: base.join("claude"),
        pi: base.join("pi"),
        dsh: base.join("dsh"),
    };
    let profile = agent::create_profile_with_roots(
        &f.db,
        &f.home,
        &WorkspaceLayer::new(&f.home),
        agent::AgentCreate {
            name: "负责".into(),
            soul_md: None,
            template: None,
        },
        &roots,
    )
    .unwrap();
    let path =
        f.db.list_workspace_paths_for_project(&profile.id)
            .unwrap()
            .remove(0);
    let make = |native| {
        f.db.upsert_logical_session_unchecked(
            AgentTool::Codex,
            native,
            None,
            Some(&path.canonical_path),
            Some(&path.id),
            None,
            None,
            None,
        )
        .unwrap()
        .0
    };
    let first = make("first");
    let second = make("second");
    let agent_id = agent::session_agent_id(&f.db, &first).unwrap().unwrap();
    let team = || {
        agent::list_teams(&f.db, &f.home)
            .unwrap()
            .teams
            .pop()
            .unwrap()
    };
    let position_id = team()
        .positions
        .iter()
        .find(|p| p.target_id.as_ref() == Some(&f.task))
        .unwrap()
        .role
        .version
        .id
        .parse()
        .unwrap();
    let lead = |id: &str| json!({"kind":"configure","lead_session_id":id});
    let current = || f.get(json!({"kind":"overview"}));
    let links = || {
        let t = team();
        lead_sessions(&f.db.read(), &t, agent_id, &f.home).unwrap()
    };
    let inbox = |id: &str| f.db.mailbox_list(id, "unread", None, 10).unwrap().total;
    assert!(f.call(None, lead(&first)).is_err());
    agent::change_team(
        &f.db,
        &f.home,
        team().version,
        agent::TeamEdit::Appoint {
            agent_id,
            position_id,
        },
    )
    .unwrap();
    assert!(f.call(None, lead("engineering")).is_err());
    assert!(f.call(Some("engineering"), lead(&first)).is_err());
    let candidates = json!({"kind":"lead_candidates"});
    assert_eq!(
        f.get(candidates.clone())["sessions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(read(&f.db, &f.home, &f.task, &candidates, Some(&first), true).is_err());
    let claim = json!({"kind":"claim","item_id":f.item,"executor_id":null,"assignment_version":0});
    assert_eq!(
        f.call(Some("engineering"), claim).unwrap()["notification"],
        "no_contact"
    );
    f.call(None, lead(&first)).unwrap();
    f.call(None, lead(&second)).unwrap();
    f.call(None, json!({"kind":"configure","criteria":"保留负责会话"}))
        .unwrap();
    assert_eq!(current()["lead_session_id"], second);
    assert_eq!(
        current()["lead_session_label"],
        format!("负责 · Codex · {:.8}", second)
    );
    let via_api = read(
        &f.db,
        &f.home,
        &f.task,
        &json!({"kind":"overview"}),
        Some("engineering"),
        false,
    )
    .unwrap();
    assert_eq!(via_api["lead_session_id"], second);
    assert!(via_api.get("lead_session_label").is_none());
    assert_eq!(links(), [(f.task.clone(), second.clone())]);
    let block = || {
        f.call(
            Some("engineering"),
            json!({"kind":"block","item_id":f.item,"text":"待确认","next_step":"复测"}),
        )
        .unwrap()
    };
    let resume = || {
        f.call(
            Some("engineering"),
            json!({"kind":"resume","item_id":f.item}),
        )
        .unwrap()
    };
    assert_eq!(block()["notification"], "sent");
    assert_eq!((inbox(&first), inbox(&second)), (0, 1));
    let pending = || f.db.mailbox_unread_ids(&second).unwrap().len();
    assert_eq!(pending(), 1);
    f.call(None, lead(&first)).unwrap();
    assert_eq!(pending(), 0);
    f.call(None, lead(&second)).unwrap();
    assert_eq!(pending(), 0);
    assert_eq!(resume()["notification"], "sent");
    assert_eq!(pending(), 1);
    f.call(None, json!({"kind":"configure","lead_session_id":null}))
        .unwrap();
    assert!(links().is_empty());
    assert_eq!(pending(), 0);
    assert_eq!(block()["notification"], "no_contact");
    f.call(None, lead(&first)).unwrap();
    f.db.write()
        .execute(
            "UPDATE sessions SET archived_at='2026-12-21' WHERE id=?1",
            [&first],
        )
        .unwrap();
    assert!(links().is_empty());
    assert_eq!(resume()["notification"], "unavailable");
    f.call(None, lead(&second)).unwrap();
    assert_eq!(block()["notification"], "sent");
    assert_eq!(pending(), 1);
    f.db.write()
        .execute(
            "UPDATE sessions SET cwd='/unrelated' WHERE id=?1",
            [&second],
        )
        .unwrap();
    assert_eq!(pending(), 0);
    assert!(f.call(None, lead(&second)).is_err());
    f.db.write()
        .execute(
            "UPDATE sessions SET cwd=?1 WHERE id=?2",
            [&path.canonical_path, &second],
        )
        .unwrap();
    assert_eq!(pending(), 1);
    #[cfg(unix)]
    {
        let profiles = agent::directory(&f.home);
        let moved = base.join("other-profiles");
        std::fs::rename(&profiles, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &profiles).unwrap();
        assert_eq!(pending(), 0);
        assert!(!agent::valid_contact_directory(&f.db.read(), &f.home, &second).unwrap());
        std::fs::remove_file(&profiles).unwrap();
        std::fs::rename(moved, profiles).unwrap();
    }
    agent::change_team(
        &f.db,
        &f.home,
        team().version,
        agent::TeamEdit::Dismiss {
            agent_id,
            position_id,
        },
    )
    .unwrap();
    assert!(current()["lead_session_id"].is_null());
    assert_eq!(current()["lead_unavailable"], true);
    assert!(links().is_empty());
    assert_eq!(resume()["notification"], "unavailable");
    assert_eq!(pending(), 0);
    assert_eq!((inbox(&first), inbox(&second)), (0, 3));
    // A draft composed before an archive or reassignment may not be delivered
    // under the stale profile. Contacting a session does not require an office.
    let send = |owner, id: &str| f.db.mailbox_send_contact(&f.home, owner, id, "联系");
    assert!(send(agent_id, &first).is_err());
    assert!(send(uuid::Uuid::new_v4(), &second).is_err());
    assert_eq!((inbox(&first), inbox(&second)), (0, 3));
    send(agent_id, &second).unwrap();
    assert_eq!(inbox(&second), 4);
}
