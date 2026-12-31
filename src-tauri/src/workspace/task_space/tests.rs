use super::*;
use crate::workspace::home::NoEndingHome;

struct Space {
    _root: tempfile::TempDir,
    home: NoEndingHome,
    db: Db,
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
        db.write().execute_batch("INSERT INTO projects(id,name,created_at,updated_at) VALUES('p','Project','1','1'),('spare','Other','1','1');").unwrap();
        let path = crate::storage::workspace::insert_workspace_path_conn(
            &db.write(),
            home.root_str().as_str(),
            "p",
        )
        .unwrap();
        db.write()
            .execute(
                "UPDATE sessions SET workspace_path_id=? WHERE id!='quality'",
                [path],
            )
            .unwrap();
        Self {
            _root: root,
            home,
            db,
        }
    }

    fn leads(&self) -> (String, String, String) {
        self.named_leads("负责", "first", "second")
    }
    fn named_leads(&self, name: &str, a: &str, b: &str) -> (String, String, String) {
        use crate::{domain::AgentTool, workspace::wiring::WorkspaceLayer};
        let f = self;
        let profile = agent::create_profile(
            &f.db,
            &f.home,
            &WorkspaceLayer::new(&f.home),
            agent::AgentCreate {
                name: name.into(),
                agents: None,
            },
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
        let first = make(a);
        let second = make(b);
        let agent_id = agent::session_agent_id(&f.db, &first).unwrap().unwrap();

        (first, second, agent_id.to_string())
    }
}
fn start(f: &Space) -> (String, String, String, Value) {
    let (first, second, _) = f.leads();
    let a = json!({"title":"验收","description":"检查工作区互联","project_ids":["p"]});
    let id = new_id();
    let t = write(&f.db, Some(&first), "task_create", &a, &id).unwrap();
    assert_eq!(
        t,
        write(&f.db, Some(&first), "task_create", &a, &id).unwrap()
    );
    assert!(write(
        &f.db,
        Some(&first),
        "task_create",
        &json!({"title":"异参"}),
        &id
    )
    .is_err());
    let task = t["task_id"].as_str().unwrap().to_string();
    let item = write(
        &f.db,
        Some(&first),
        "item_create",
        &json!({"task_id":task,"title":"验收结果"}),
        &new_id(),
    )
    .unwrap();
    let v = read(&f.db, Some(&first), "task_get", &json!({"task_id":task})).unwrap();
    let order = json!({"task_id":task,"version":1,"item_id":item["item_id"],"revision":1,"target_session_id":"technical","workspace_id":v["workspace_id"],"instruction":"secret-instruction\n\n中文 ‘验收’"});
    (first, second, task, order)
}
#[test]
fn project_changes_affect_discovery_but_not_shared_reads_or_private_mail() {
    let f = Space::new();
    let (lead, peer, id, order) = start(&f);
    let w = |s: &str, name: &str, a: &Value| write(&f.db, Some(s), name, a, &new_id());
    let q = json!({"task_id":id});
    assert_eq!(
        read(&f.db, Some("quality"), "task_get", &q).unwrap()["can_manage"],
        false
    );
    assert!(w("technical", "dispatch_create", &order).is_err());
    assert!(w(&peer, "dispatch_create", &order).is_err());
    let result = w(&lead, "dispatch_create", &order).unwrap();
    let d = dispatch::next(&f.db).unwrap().unwrap();
    assert_eq!(d.id, result["dispatch_id"]);
    assert!(f.db.mailbox_read("technical", &d.message_id).is_err());
    assert!(f
        .db
        .mailbox_reply_local("technical", &d.message_id, "too early")
        .is_err());
    dispatch::claim(&f.db, &d, false).unwrap();
    dispatch::finish(&f.db, &d.id, "delivered", "mock-ack").unwrap();
    assert!(f
        .db
        .mailbox_reply_local("design", &d.message_id, "wrong")
        .is_err());
    f.db.report_for_test(
        "technical",
        &d.message_id,
        "secret-reply",
        crate::mailbox::Feedback::Blocked,
    )
    .unwrap();
    let user = read(&f.db, None, "task_get", &q).unwrap();
    assert_eq!(user["dispatches"][0]["replies"][0]["body"], "secret-reply");
    for session in [&*lead, &*peer, "technical", "design"] {
        let t = read(&f.db, Some(session), "task_get", &q).unwrap();
        assert_eq!(t["dispatches"][0]["feedback"], "replied");
        assert_eq!(t["items"][0]["status"], "active");
        assert!(!t.to_string().contains("secret-"));
        assert!(!t.to_string().contains("mock-ack"));
    }
    let end = json!({"task_id":id,"dispatch_id":d.id,"reason":"核实本轮"});
    assert!(w(&lead, "dispatch_cancel", &end).is_err());
    let mut end = end;
    end["verified_stop"] = json!("secret-stop");
    let receipt = w(&lead, "dispatch_cancel", &end).unwrap();
    assert!(!receipt.to_string().contains("secret-"));
    for (name, args) in [
        ("task_get", q.clone()),
        ("dispatch_get", json!({"task_id":id,"dispatch_id":d.id})),
    ] {
        let shared = read(&f.db, Some(&peer), name, &args).unwrap();
        assert!(!shared.to_string().contains("secret-"));
        let round = if name == "dispatch_get" {
            &shared
        } else {
            &shared["dispatches"][0]
        };
        assert_eq!(round["stop_verified"], true);
        assert!(round.get("verified_stop").is_none());
    }
    w(
        &lead,
        "task_update",
        &json!({"task_id":id,"version":1,"project_ids":["spare"]}),
    )
    .unwrap();
    assert!(!read(&f.db, Some("design"), "task_get", &q)
        .unwrap()
        .to_string()
        .contains("secret-"));
    let l = read(&f.db, Some("design"), "task_list", &json!({})).unwrap();
    assert!(!l["items"].as_array().unwrap().iter().any(|v| v["id"] == id));
}
#[test]
fn task_reactivation_or_reassignment_cannot_requeue_previous_scope() {
    for change in [
        "pause",
        "handoff",
        "item",
        "scope",
        "project_edit",
        "archive",
    ] {
        let f = Space::new();
        let (lead, peer, id, a) = start(&f);
        let w = |s: &str, name: &str, v: Value| write(&f.db, Some(s), name, &v, &new_id());
        let order = w(&lead, "dispatch_create", a.clone()).unwrap();
        let d = dispatch::next(&f.db).unwrap().unwrap();
        match change {
            "pause" => {
                for (i, status) in ["paused", "active"].iter().enumerate() {
                    w(
                        &lead,
                        "task_update",
                        json!({"task_id":id,"version":i+1,"status":status}),
                    )
                    .unwrap();
                }
            }
            "handoff" => {
                let request = |who: &str, target: &str, v: i64| {
                    w(
                        who,
                        "task_transfer",
                        json!({"task_id":id,"version":v,"lead_session_id":target,"text":"接续并核实旧轮"}),
                    )
                };
                request(&lead, &peer, 1).unwrap();
                assert!(dispatch::eligible(&f.db, &d).is_err());
                assert!(request(&peer, &lead, 1).is_err());
                assert!(w(
                    &lead,
                    "task_update",
                    json!({"task_id":id,"version":2,"status":"paused"})
                )
                .is_err());
                request(&peer, &lead, 2).unwrap();
            }
            "project_edit" => {
                use crate::workspace::workstream::set_workstream_projects;
                set_workstream_projects(&f.db, &id, &["p".into(), "p".into()]).unwrap();
                assert!(dispatch::eligible(&f.db, &d).unwrap());
                set_workstream_projects(&f.db, &id, &["spare".into()]).unwrap();
                set_workstream_projects(&f.db, &id, &["p".into()]).unwrap();
            }
            "archive" => {
                crate::workspace::workstream::archive_workstream(&f.db, &id).unwrap();
                crate::workspace::workstream::restore_workstream(&f.db, &id).unwrap();
            }
            "item" => {
                w(&lead,"item_update",json!({"task_id":id,"item_id":a["item_id"],"revision":order["revision"],"title":"新标题"})).unwrap();
            }
            _ => {
                w(
                    &lead,
                    "task_update",
                    json!({"task_id":id,"version":1,"description":"新的范围"}),
                )
                .unwrap();
            }
        }
        assert!(dispatch::next(&f.db).unwrap().is_none());
        assert!(dispatch::claim(&f.db, &d, false).is_err());
        let get = read(
            &f.db,
            Some(&lead),
            "dispatch_get",
            &json!({"task_id":id,"dispatch_id":d.id}),
        )
        .unwrap();
        assert_eq!(get["delivery"], "revoked");
    }
}
#[test]
fn overview_bounds_history_but_keeps_cancelled_work_with_unresolved_delivery() {
    let (_dir, db, args) = dispatch::tests::fixture();
    db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
        .unwrap();
    let d = dispatch::next(&db).unwrap().unwrap();
    dispatch::claim(&db, &d, false).unwrap();
    dispatch::finish(&db, &d.id, "delivered", "test").unwrap();
    write(
        &db,
        Some("s"),
        "task_update",
        &json!({"task_id":"t","version":1,"status":"cancelled"}),
        &new_id(),
    )
    .unwrap();
    db.tx(|c|{
        for n in 1..=7 {
            c.execute(
                "INSERT INTO workstreams(id,title,description,conclusion,status,created_at,updated_at)
                 VALUES (?1,?1,'hidden','hidden','completed',?2,?2)",
                 params![format!("old{n}"), format!("2026-12-0{n}T08:00:00Z")])?;
        }
        Ok(())
    }).unwrap();
    let list =
        || read(&db, None, "task_list", &json!({"scope":"overview"})).unwrap()["items"].clone();
    let rows = list();
    let mine =
        || read(&db, Some("s"), "task_list", &json!({"mine":true})).unwrap()["items"].clone();
    let leading = || read(&db, Some("s"), "task_list", &json!({"scope":"leading"})).unwrap();
    let check = leading();
    assert_eq!(check["items"].as_array().unwrap().len(), 1);
    assert_eq!(check["items"][0]["id"], "t");
    assert_eq!(check["items"][0]["counts"]["checks"], 1);
    assert_eq!(mine()[0]["status"], "cancelled");
    assert_eq!(mine()[0]["counts"]["checks"], 1);
    assert_eq!(rows.as_array().unwrap().len(), 6);
    assert!(!rows.to_string().contains("hidden"));
    assert!(!rows.to_string().contains("old2"));
    assert!(rows
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["id"] == "t" && x["counts"]["checks"] == 1));
    write(
        &db,
        Some("s"),
        "task_stop",
        &json!({"task_id":"t","dispatch_id":d.id,"verified_stop":"已核实停止"}),
        &new_id(),
    )
    .unwrap();
    assert_eq!(list().as_array().unwrap().len(), 5);
    assert_eq!(mine()[0]["counts"]["checks"], 0);
    assert_eq!(leading(), json!({"items":[], "next_cursor":null}));
    assert!(read(&db, None, "task_list", &json!({"scope":"leading"})).is_err());
}

#[test]
fn direct_completion_and_cancellation_require_the_lead_and_current_revision() {
    let f = Space::new();
    let (lead, peer, task, a) = start(&f);
    let item = &a["item_id"];
    let edit = |mut args: Value| {
        args["task_id"] = json!(task);
        args["item_id"] = item.clone();
        write(&f.db, Some(&lead), "item_update", &args, &new_id())
    };
    let get = || read(&f.db, Some(&lead), "task_get", &json!({"task_id":task})).unwrap();
    let close = || {
        write(
            &f.db,
            Some(&lead),
            "task_close",
            &json!({"task_id":task,"version":1,"conclusion":"已验收"}),
            &new_id(),
        )
    };
    for status in ["blocked", "review", "pending"] {
        assert!(edit(json!({"revision":1,"status":status})).is_err());
    }
    for obsolete in [
        json!({"revision":1,"status":"cancelled","text":"why"}),
        json!({"revision":1,"description":"old"}),
        json!({"revision":1,"approved":true}),
    ] {
        assert!(edit(obsolete).is_err());
    }
    let complete = |actor, revision| {
        write(
            &f.db,
            actor,
            "item_update",
            &json!({"task_id":task,"item_id":item,"revision":revision,"status":"completed"}),
            &new_id(),
        )
    };
    assert!(complete(Some(&peer), 1).is_err());
    edit(json!({"revision":1,"status":"cancelled"})).unwrap();
    assert_eq!(get()["items"][0]["self_completed"], false);
    assert!(complete(Some(&lead), 2).is_err());
    assert!(close().is_err());
    edit(json!({"revision":2,"status":"active"})).unwrap();
    assert!(complete(Some(&lead), 2).is_err());
    complete(None, 3).unwrap();
    assert_eq!(get()["items"][0]["self_completed"], true);
    edit(json!({"revision":4,"status":"active"})).unwrap();
    assert_eq!(get()["items"][0]["self_completed"], false);
    complete(Some(&lead), 5).unwrap();
    close().unwrap();
    let t = get();
    assert_eq!(t["status"], "completed");
    assert_eq!(t["counts"]["completed"], 1);
    assert_eq!(t["conclusion"], "已验收");
    let closed = t["activities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "task_close")
        .unwrap()["created_at"]
        .clone();
    f.db.write()
        .execute(
            "UPDATE workstreams SET updated_at='later' WHERE id=?",
            [&task],
        )
        .unwrap();
    let desk = read(&f.db, None, "task_list", &json!({"scope":"overview"})).unwrap();
    let row = desk["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == task)
        .unwrap();
    assert!(row.get("description").is_none() && row.get("conclusion").is_none());
    assert_eq!(row["closed_at"], closed);
    assert_ne!(row["closed_at"], row["updated_at"]);
    assert!(t["items"][0].get("conclusion").is_none());
    assert!(t["items"][0].get("description").is_none());
}

#[test]
fn lead_resume_pages_active_and_paused_work_without_archived_or_finished_history() {
    let f = Space::new();
    let (first, second, id, _) = start(&f);
    let db = &f.db;
    let cursor = read(db, Some(&first), "task_get", &json!({"task_id":id})).unwrap()
        ["activity_cursor"]
        .clone();
    write(
        db,
        Some(&first),
        "task_update",
        &json!({"task_id":id,"version":1,"reviewed_through":cursor}),
        &new_id(),
    )
    .unwrap();
    db.tx(|c| {
        for n in 0..42 {
            c.execute("INSERT INTO workstreams(id,title,description,conclusion,status,lead_session_id,created_at,updated_at,change_seq)
                VALUES (?1,?1,'history','old','completed',?2,'2030','2030',1)",params![format!("done{n}"),first])?;
        }
        c.execute("INSERT INTO workstreams(id,title,description,status,lead_session_id,created_at,updated_at)
                VALUES ('busy','work','detail','active',?1,'2031','2031')",[&first])?;
        Ok(())
    }).unwrap();
    db.write().execute(
        "INSERT INTO workstreams(id,title,status,lead_session_id,visibility,created_at,updated_at)
         VALUES ('paused','P','paused',?1,'normal','2032','2032'),
                ('hidden','H','paused',?1,'archived','2033','2033')",
        [&first],
    ).unwrap();
    let page = |who: &str, after| {
        read(
            db,
            Some(who),
            "task_list",
            &json!({"scope":"leading","after":after,"limit":1}),
        )
        .unwrap()
    };
    assert_eq!(
        read(
            db,
            Some(&first),
            "task_list",
            &json!({"mine":true,"pending_changes":true})
        )
        .unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        42
    );
    let first_page = page(&first, 0);
    assert_eq!(first_page["items"][0]["id"], "paused");
    assert_eq!(first_page["items"][0]["status"], "paused");
    assert!(first_page["items"][0].get("description").is_none());
    assert_eq!(first_page["next_cursor"], 1);
    let active = page(&first, 1);
    assert_eq!(active["items"][0]["id"], "busy");
    assert_eq!(active["next_cursor"], 2);
    let last = page(&first, 2);
    assert_eq!(last["items"][0]["id"], id);
    assert!(last["next_cursor"].is_null());
    assert_eq!(page(&second, 0), json!({"items":[],"next_cursor":null}));
}

#[test]
fn lead_acknowledges_only_the_current_leads_exact_snapshot() {
    let f = Space::new();
    let (first, second, id, _) = start(&f);
    let read_task = || read(&f.db, Some(&first), "task_get", &json!({"task_id":id})).unwrap();
    let pending = || {
        read(
            &f.db,
            Some(&first),
            "task_list",
            &json!({"mine":true,"pending_changes":true}),
        )
        .unwrap()["items"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(pending(), 1);
    let cursor = read_task()["activity_cursor"].clone();
    let ack = |s: &str| {
        write(
            &f.db,
            Some(s),
            "task_update",
            &json!({"task_id":id,"version":1,"reviewed_through":cursor}),
            &new_id(),
        )
    };
    assert!(ack(&second).is_err());
    let first_record = ack(&first).unwrap();
    assert_eq!(first_record, ack(&first).unwrap());
    assert_eq!(read_task()["activity_cursor"], cursor);
    assert_eq!(read_task()["reviewed_through"], cursor);
    assert_eq!(pending(), 0);
    write(
        &f.db,
        Some(&first),
        "item_create",
        &json!({"task_id":id,"title":"更新"}),
        &new_id(),
    )
    .unwrap();
    assert!(ack(&first).is_err());
    assert_ne!(read_task()["activity_cursor"], cursor);
    assert_eq!(pending(), 1);
    for (version, status) in [(1, "active"), (2, "paused"), (3, "active")] {
        write(
            &f.db,
            Some(&first),
            "task_update",
            &json!({"task_id":id,"version":version,"status":status,"visibility":"normal"}),
            &new_id(),
        )
        .unwrap();
    }
    let detail = read_task();
    let kinds: Vec<_> = detail["activities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["task_start", "task_pause", "task_create"]);
}

#[test]
fn changed_scope_keeps_delivery_but_invalidates_feedback_until_verified_stop() {
    for change in ["scope", "project", "handoff", "priority"] {
        let f = Space::new();
        let (lead, peer, id, mut a) = start(&f);
        let w = |who: &str, name: &str, v: Value| write(&f.db, Some(who), name, &v, &new_id());
        let out = w(&lead, "dispatch_create", a.clone()).unwrap();
        let d = dispatch::next(&f.db).unwrap().unwrap();
        dispatch::claim(&f.db, &d, false).unwrap();
        dispatch::finish(&f.db, &d.id, "delivered", "transcript").unwrap();
        let mut version = 2;
        match change {
            "handoff" => {
                for (n, s) in [&peer, &lead].iter().enumerate() {
                    write(
                        &f.db,
                        None,
                        "task_transfer",
                        &json!({"task_id":id,"version":n+1,"lead_session_id":s,"text":"接续"}),
                        &new_id(),
                    )
                    .unwrap();
                }
                version = 3;
            }
            "project" => {
                for (n, projects) in [json!(["spare"]), json!(["p"])].iter().enumerate() {
                    w(
                        &lead,
                        "task_update",
                        json!({"task_id":id,"version":n+1,"project_ids":projects}),
                    )
                    .unwrap();
                }
                version = 3;
            }
            "scope" => {
                w(
                    &lead,
                    "task_update",
                    json!({"task_id":id,"version":1,"description":"B"}),
                )
                .unwrap();
            }
            _ => {
                w(&lead,"task_update",json!({"task_id":id,"version":1,"priority":"high","project_ids":["p"],"description":"检查工作区互联"})).unwrap();
            }
        }
        let reported = f.db.report_for_test(
            "technical",
            &d.message_id,
            "old",
            crate::mailbox::Feedback::Blocked,
        );
        assert_eq!(reported.is_ok(), change == "priority");
        let t = read(&f.db, Some(&lead), "task_get", &json!({"task_id":id})).unwrap();
        let r = &t["dispatches"][0];
        assert_eq!(r["delivery"], "delivered");
        assert_eq!(t["pending_count"], 1);
        let stale = change != "priority";
        assert_eq!(r["active"], !stale);
        assert_eq!(t["counts"]["checks"], if stale { 1 } else { 0 });
        assert_eq!(t["counts"]["replies"], if stale { 0 } else { 1 });
        assert_eq!(r["feedback"], if stale { "superseded" } else { "replied" });
        assert_eq!(r["replies"].as_array().unwrap().is_empty(), stale);
        a["version"] = version.into();
        a["revision"] = out["revision"].clone();
        assert!(w(&lead, "dispatch_create", a.clone()).is_err());
        let mut end = json!({"task_id":id,"dispatch_id":d.id,"reason":"核对"});
        assert!(w(&lead, "dispatch_cancel", end.clone()).is_err());
        end["verified_stop"] = "原会话已停止".into();
        a["revision"] = w(&lead, "dispatch_cancel", end).unwrap()["revision"].clone();
        assert_eq!(w(&lead, "dispatch_create", a).unwrap()["round"], 2);
    }
}
#[test]
fn failed_task_update_rolls_back_mail_and_retry_links_once() {
    let f = Space::new();
    let (lead, peer, id, a) = start(&f);
    write(&f.db, Some(&lead), "dispatch_create", &a, &new_id()).unwrap();
    let d = dispatch::next(&f.db).unwrap().unwrap();
    dispatch::claim(&f.db, &d, false).unwrap();
    dispatch::finish(&f.db, &d.id, "delivered", "transcript").unwrap();
    let task = |s: &str| read(&f.db, Some(s), "task_get", &json!({"task_id":id})).unwrap();
    assert!(dispatch::automatic::acknowledge(&f.db, "technical", &d.message_id).unwrap());
    let send = || {
        f.db.reply_feedback(
            "technical",
            &d.message_id,
            "private-feedback",
            Some(crate::mailbox::Feedback::Blocked),
        )
    };
    f.db.write()
        .execute_batch(
            "CREATE TRIGGER fail_feedback BEFORE UPDATE OF confirmed_at ON dispatches
      BEGIN SELECT raise(ABORT,'fail'); END;",
        )
        .unwrap();
    assert!(send().is_err());
    assert_eq!(task(&lead)["counts"]["replies"], 0);
    assert!(
        !f.db
            .mailbox_read("technical", &d.message_id)
            .unwrap()
            .replied
    );
    f.db.write()
        .execute_batch("DROP TRIGGER fail_feedback")
        .unwrap();
    let reply = send().unwrap();
    let t = task(&lead);
    assert_eq!(t["counts"]["blocked"], 1);
    assert_eq!(t["counts"]["replies"], 1);
    assert!(!task(&peer).to_string().contains("private-feedback"));
    assert_eq!(t["dispatches"][0]["feedback"], "replied");
    assert_eq!(t["dispatches"][0]["replies"].as_array().unwrap().len(), 1);
    assert!(!t.to_string().contains(&reply.id));
    assert_eq!(
        f.db.read()
            .query_row("SELECT count(*) FROM mailbox_messages", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn racing_handoffs_choose_one_session_and_retire_the_old_writer() {
    let f = Space::new();
    let (first, second, id, _) = start(&f);
    let origin = f.db.get_session(&first).unwrap().unwrap();
    let third =
        f.db.upsert_logical_session_unchecked(
            origin.agent,
            "third",
            None,
            origin.cwd.as_deref(),
            origin.workspace_path_id.as_deref(),
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let barrier = std::sync::Barrier::new(2);
    let request = |s: &str| {
        barrier.wait();
        write(
            &f.db,
            Some(&first),
            "task_transfer",
            &json!({"task_id":id,"version":1,"lead_session_id":s,"text":"交接未完成事项"}),
            &new_id(),
        )
        .is_ok()
    };
    let (b, c) = std::thread::scope(|scope| {
        let b = scope.spawn(|| request(&second));
        let c = scope.spawn(|| request(&third));
        (b.join().unwrap(), c.join().unwrap())
    });
    assert_ne!(b, c);
    let (winner, other) = if b {
        (&second, &third)
    } else {
        (&third, &second)
    };
    assert_eq!(f.db.mailbox_unread_ids(winner).unwrap().len(), 1);
    assert_eq!(f.db.mailbox_unread(other).unwrap(), 0);
    let mine = |s: &str| {
        read(&f.db, Some(s), "task_list", &json!({"mine":true})).unwrap()["items"].clone()
    };
    assert_eq!(mine(&first), json!([]));
    assert_eq!(mine(winner)[0]["id"], id);
    assert_eq!(mine(winner)[0]["version"], 2);
    assert!(mine(winner)[0].get("transfer_session_id").is_none());
    for who in [&first, &second, &third] {
        assert_eq!(
            write(
                &f.db,
                Some(who),
                "item_create",
                &json!({"task_id":id,"title":"新工作"}),
                &new_id()
            )
            .is_ok(),
            who == winner
        );
    }
}

#[test]
fn assignment_mail_is_silent_but_replies_and_ordinary_letters_wake_once() {
    let f = Space::new();
    let (lead, peer, _) = f.leads();
    let db = &f.db;
    let w = |op: &str, a: &Value| write(db, Some(&lead), op, a, &new_id());
    let created = w(
        "task_create",
        &json!({"title":"工作区","description":"核验","project_ids":["p"],
        "items":[{"title":"重连"},{"title":"侧栏"}]}),
    )
    .unwrap();
    let task = &created["task_id"];
    let item = &created["items"][0]["item_id"];
    let other = &created["items"][1]["item_id"];
    let batch = json!({"task_id":task,"assignments":[{"item_id":item,"session_id":"technical","instruction":"  只检查重连，\r\n须保留草稿。\n"},
        {"item_id":other,"session_id":"missing","instruction":"检查侧栏"}]});
    for actor in [Some(peer.as_str()), Some("design"), None] {
        assert!(write(db, actor, "task_assign", &batch, &new_id()).is_err());
    }
    let mut duplicate = batch.clone();
    duplicate["assignments"][1]["item_id"] = item.clone();
    assert!(w("task_assign", &duplicate).is_err());
    let key = new_id();
    let send = || write(db, Some(&lead), "task_assign", &batch, &key).unwrap();
    let orders = send();
    assert_eq!(orders, send());
    let phase = |expected: &str| {
        let t = read(db, Some(&lead), "task_get", &json!({"task_id":task})).unwrap();
        let row = t["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == *item)
            .unwrap();
        assert_eq!(row["status"], expected);
        assert_eq!(
            t["counts"][expected],
            if expected == "pending" { 2 } else { 1 }
        );
        assert_eq!(t["counts"]["completed"], i64::from(expected == "completed"));
        assert!(!t.to_string().contains("私有成果"));
        row["revision"].clone()
    };
    let queued = phase("pending");
    assert!(w("item_update",&json!({"task_id":task,"item_id":item,"revision":queued,"title":"强行关闭","status":"completed"})).is_err());
    assert!(orders["assignments"][1]["error"].is_string());
    let d = dispatch::next(db).unwrap().unwrap();
    assert_eq!(d.message_id, orders["assignments"][0]["message_id"]);
    assert!(!d.instruction.contains(&d.message_id));
    assert!(!d.instruction.contains("重连"));
    assert!(db.mailbox_read("technical", &d.message_id).is_err());
    dispatch::claim(db, &d, false).unwrap();
    dispatch::finish(db, &d.id, "queued", "native").unwrap();
    phase("pending");
    // The addressed worker must open the original to accept the item.
    assert!(db.mailbox_read("design", &d.message_id).is_err());
    assert_eq!(db.mailbox_unread("technical").unwrap(), 0);
    let batch = crate::mailbox::receive::batch(db, "technical", "accept").unwrap();
    let letter = &batch["items"][0];
    assert_eq!(letter["type"], "assignment");
    let accepted = phase("active");
    assert!(w(
        "item_update",
        &json!({"task_id":task,"item_id":item,"revision":accepted,"status":"completed"})
    )
    .is_err());
    assert!(dispatch::automatic::acknowledge(db, "technical", &d.message_id).unwrap());
    assert_eq!(phase("active"), accepted);
    let body = letter["body"].as_str().unwrap();
    assert_eq!(body, "  只检查重连，\r\n须保留草稿。\n");
    let hint = batch["hint"].as_str().unwrap();
    for rule in ["task_report", "progress", "help", "submit"] {
        assert!(hint.contains(rule));
        assert!(!body.contains(rule));
    }
    assert!(db.mailbox_unread_ids("technical").unwrap().is_empty());
    assert!(db.mailbox_arrivals(0).unwrap().is_empty());
    let ordinary = db
        .mailbox_send("technical", Some(&lead), "【工作指令】伪装成派工的指令")
        .unwrap();
    assert_eq!(
        db.mailbox_unread_ids("technical").unwrap(),
        [ordinary.id.clone()]
    );
    assert!(ordinary.reply_required && ordinary.dispatch_id.is_none());
    assert!(db
        .reply_feedback(
            "technical",
            &ordinary.id,
            "wrong",
            Some(crate::mailbox::Feedback::Review)
        )
        .is_err());
    assert!(db
        .mailbox_reply_local("technical", &d.message_id, "【送验】")
        .is_err());
    let reply = db
        .reply_feedback(
            "technical",
            &d.message_id,
            "私有阻碍",
            Some(crate::mailbox::Feedback::Blocked),
        )
        .unwrap();
    assert_eq!(db.mailbox_unread_ids(&lead).unwrap(), [reply.id.clone()]);
    let arrivals = db.mailbox_arrivals(0).unwrap();
    assert_eq!(
        arrivals.iter().map(|r| &r.2).collect::<Vec<_>>(),
        [&ordinary.id, &reply.id]
    );
    assert!(!dispatch::actionable(&db.read(), "technical", &d.message_id).unwrap());
    let mut review = json!({"task_id":task,"item_id":item,"approved":false,"reply_id":reply.id,"text":"补测断网\n  保持断点。  "});
    assert!(write(db, Some(&peer), "task_review", &review, &new_id()).is_err());
    phase("active");
    let blocked = |resumed: bool| {
        let t = read(db, Some(&peer), "task_get", &json!({"task_id":task})).unwrap();
        let row = t["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == *item)
            .unwrap();
        assert!(!t.to_string().contains("私有阻碍"));
        assert_eq!(t["counts"]["replies"], i64::from(!resumed));
        assert_eq!(row["resumed_after_help"] == true, resumed);
        assert_eq!(t["counts"]["blocked"], i64::from(row["blocked"] == true));
        row["blocked"].clone()
    };
    assert_eq!(blocked(false), true);
    assert!(w("task_review", &review).is_err());
    assert!(db.mailbox_reply_local(&lead, &reply.id, "wrong").is_err());
    let answer = w(
        "task_append",
        &json!({"reply_to":reply.id,"instruction":"已确认"}),
    )
    .unwrap();
    assert_eq!(blocked(false), true);
    let cursor = || {
        read(db, Some(&lead), "task_get", &json!({"task_id":task})).unwrap()["activity_cursor"]
            .as_i64()
            .unwrap()
    };
    let before = cursor();
    let receive = || crate::mailbox::receive::batch(db, "technical", "read-answer").unwrap();
    let incoming = receive();
    assert_eq!(incoming["items"][0]["id"], ordinary.id);
    assert_eq!(incoming["items"][0]["type"], "mail");
    assert_eq!(incoming["items"][1]["id"], answer["message_id"]);
    assert_eq!(incoming["items"][1]["type"], "answer");
    assert_eq!(blocked(true), false);
    // Only the first read changes the lead's task snapshot. Neither the
    // ordinary letter in this batch nor a replay should advance it.
    assert_eq!(cursor(), before + 1);
    assert_eq!(receive(), incoming);
    assert_eq!(cursor(), before + 1);
    let more = db
        .reply_feedback(
            "technical",
            &d.message_id,
            "私有成果，断网未测",
            Some(crate::mailbox::Feedback::Review),
        )
        .unwrap();
    assert!(!more.reply_required && more.reply_to.is_some());
    assert_eq!(more.feedback.as_deref(), Some("review"));
    let revision = phase("review");
    assert_eq!(blocked(false), false);
    let self_review = json!({"task_id":task,"item_id":item,"revision":revision,"approved":true,"text":"禁止自办绕过派工"});
    assert!(w("task_review", &self_review).is_err());
    assert!(write(db, None, "task_review", &self_review, &new_id()).is_err());
    let public = projection::shared_conn(&db.read(), task.as_str().unwrap()).unwrap();
    assert_eq!(public["counts"]["review"], 1);
    assert!(!public.to_string().contains("私有成果"));
    assert!(w("task_review", &review).is_err());
    review["reply_id"] = json!(more.id);
    assert!(write(db, None, "task_review", &review, &new_id()).is_err());
    let evidence = |id: &str| {
        db.read()
            .query_row(
                "SELECT review_reply_id,accepted_revision FROM dispatches WHERE id=?",
                [id],
                |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?)),
            )
            .unwrap()
    };
    // A failed requeue must roll back both the verdict and the verified stop.
    let mut too_long = review.clone();
    too_long["text"] = "x".repeat(65537).into();
    assert!(w("task_review", &too_long).is_err());
    assert_eq!(evidence(&d.id), (None, None));
    assert_eq!(phase("review"), revision);
    let unchanged = projection::shared_conn(&db.read(), task.as_str().unwrap()).unwrap();
    assert_eq!(unchanged["dispatches"], public["dispatches"]);
    let retry = new_id();
    let returned = write(db, Some(&lead), "task_review", &review, &retry).unwrap();
    assert_eq!(
        write(db, Some(&lead), "task_review", &review, &retry).unwrap(),
        returned
    );
    assert_eq!(returned["assignment"]["round"], 2);
    assert_eq!(evidence(&d.id), (Some(more.id.clone()), None));
    let view = || projection::shared_conn(&db.read(), task.as_str().unwrap()).unwrap();
    assert_eq!(view()["dispatches"][0]["approved"], false);
    assert!(!view().to_string().contains("补测断网"));
    assert!(!view().to_string().contains("只检查重连"));
    assert_eq!(view()["dispatches"][1]["approved"], Value::Null);
    phase("active");
    let again = dispatch::next(db).unwrap().unwrap();
    assert_eq!(again.target_session_id, "technical");
    assert_ne!(again.message_id, d.message_id);
    dispatch::claim(db, &again, false).unwrap();
    dispatch::finish(db, &again.id, "delivered", "native").unwrap();
    let second = db.mailbox_read("technical", &again.message_id).unwrap();
    assert_eq!(
        second.fields.subject,
        letter["subject"].as_str().map(str::to_owned)
    );
    assert!(second.fields.subject.unwrap().ends_with(" · 重连"));
    assert_eq!(second.body, "补测断网\n  保持断点。  ");
    assert!(db.mailbox_unread_ids("technical").unwrap().is_empty());
    assert!(db
        .reply_feedback(
            "technical",
            &d.message_id,
            "late",
            Some(crate::mailbox::Feedback::Review)
        )
        .is_err());
    assert!(db
        .mailbox_reply_local("technical", &d.message_id, "上一轮补充")
        .is_err());
    phase("active");
    review["approved"] = json!(true);
    review.as_object_mut().unwrap().remove("text");
    assert!(w("task_review", &review).is_err());
    assert!(dispatch::automatic::acknowledge(db, "technical", &again.message_id).unwrap());
    let ok = db
        .reply_feedback(
            "technical",
            &again.message_id,
            "断网测试已通过",
            Some(crate::mailbox::Feedback::Review),
        )
        .unwrap();
    phase("review");
    review["reply_id"] = json!(ok.id);
    review["text"] = json!("已复测，符合要求");
    assert!(w("task_review", &review).is_err());
    review.as_object_mut().unwrap().remove("text");
    let request = new_id();
    let approve = || write(db, Some(&lead), "task_review", &review, &request).unwrap();
    let completed = approve();
    assert_eq!(completed["status"], "completed");
    assert!(db
        .mailbox_reply_local("technical", &again.message_id, "验收后补充")
        .is_err());
    assert_eq!(approve(), completed);
    let revision = phase("completed");
    assert_eq!(
        evidence(&again.id),
        (Some(ok.id.clone()), revision.as_i64())
    );
    assert_eq!(evidence(&d.id), (Some(more.id.clone()), None));
    let private = read(
        db,
        None,
        "dispatch_get",
        &json!({"task_id":task,"dispatch_id":again.id}),
    )
    .unwrap();
    let replies = private["replies"].as_array().unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["message_id"], ok.id);
    let shared = view();
    assert!(!shared.to_string().contains(&ok.id));
    assert!(!shared.to_string().contains("断网测试已通过"));
    assert_eq!(shared["dispatches"][0]["approved"], false);
    assert_eq!(shared["dispatches"][1]["approved"], true);
    assert!(shared["dispatches"][1].get("conclusion").is_none());
    assert!(shared["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .all(|d| d["stop_verified"] == true));
    assert_eq!(db.read().query_row("SELECT count(*) FROM dispatches WHERE approved IS NOT NULL AND (verified_stop<>'' OR reason<>'')", [], |r| r.get::<_,i64>(0)).unwrap(), 0);
    assert_eq!(shared["counts"]["replies"], 0);
    assert!(shared["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i.get("conclusion").is_none() && i["self_completed"] == false));
    assert!(w("task_review", &review).is_err());
    w(
        "item_update",
        &json!({"task_id":task,"item_id":other,"revision":1,"status":"completed"}),
    )
    .unwrap();
    w(
        "task_close",
        &json!({"task_id":task,"version":1,"conclusion":"通过"}),
    )
    .unwrap();
    assert!(dispatch::pending(db).unwrap().is_empty());
}

#[test]
fn supplements_keep_one_reply_target_and_gate_only_this_round() {
    use crate::mailbox::{receive::batch, Feedback};
    let f = Space::new();
    let db = &f.db;
    let run = |name: &str, args: Value| write(db, Some("planning"), name, &args, &new_id());
    let task = run(
        "task_create",
        json!({"title":"交付","items":[{"title":"核验"}]}),
    )
    .unwrap();
    let t = &task["task_id"];
    let i = &task["items"][0]["item_id"];
    run("task_assign",json!({"task_id":t,"assignments":[{"item_id":i,"instruction":"检查","session_id":"technical"}]})).unwrap();
    let d = dispatch::next(db).unwrap().unwrap();
    let mid = &d.message_id;
    let s = "technical";
    let recover = |actor: &str| read(db, Some(actor), "task_get", &json!({"dispatch_id":d.id}));
    let index =
        |actor: &str| read(db, Some(actor), "task_list", &json!({"scope":"assigned"})).unwrap();
    let args = json!({"task_id":t,"dispatch_id":d.id,"instruction":"追加一项"});
    let append = |who: &str, key: &str| write(db, Some(who), "task_append", &args, key);
    dispatch::claim(db, &d, false).unwrap();
    dispatch::finish(db, &d.id, "delivered", "test").unwrap();
    assert!(append("planning", &new_id()).is_err());
    assert!(recover(s).is_err());
    assert_eq!(index(s)["items"], json!([]));
    assert_eq!(batch(db, s, "accept").unwrap()["items"][0]["id"], *mid);
    let assigned = index(s);
    assert_eq!(assigned["items"][0]["dispatch_id"], d.id);
    assert_eq!(assigned["items"][0]["task_id"], *t);
    assert_eq!(assigned["items"][0]["item_id"], *i);
    assert!(!assigned.to_string().contains("检查"));
    assert_eq!(index("planning")["items"], json!([]));
    assert!(read(db, None, "task_list", &json!({"scope":"assigned"})).is_err());
    assert!(recover("design").is_err());
    assert!(read(db, None, "task_get", &json!({"dispatch_id":d.id})).is_err());
    assert!(append(s, &new_id()).is_err());
    assert!(db.mailbox_reply_local(s, mid, "正在检查").is_err());
    let key = new_id();
    let receipt = append("planning", &key).unwrap();
    assert_eq!(receipt, append("planning", &key).unwrap());
    let added = receipt["message_id"].as_str().unwrap();
    assert!(db.mailbox_delete(s, added, 1).is_err());
    assert!(db.mailbox_mark(s, added, 1, true).is_err());
    assert!(db.mailbox_reply_local(s, added, "另回").is_err());
    let approve = |id: &str| {
        run(
            "task_review",
            json!({"task_id":t,"item_id":i,"reply_id":id,"approved":true}),
        )
    };

    let submit = || db.reply_feedback(s, mid, "已验证", Some(Feedback::Review));
    assert!(submit().unwrap_err().to_string().contains("inbox_receive"));
    db.reply_feedback(s, mid, "还缺资料", Some(Feedback::Blocked))
        .unwrap();
    let next = append("planning", &new_id()).unwrap();
    let before = recover(s).unwrap();
    assert_eq!(
        before["letters"],
        json!([{"type":"assignment","body":"检查"}])
    );
    assert!(before["hint"].as_str().unwrap().contains("inbox_receive"));
    assert!(!recover("planning")
        .unwrap()
        .to_string()
        .contains("还缺资料"));
    let incoming = batch(db, s, "more").unwrap();
    assert_eq!(incoming, batch(db, s, "more").unwrap());
    let letters = incoming["items"].as_array().unwrap();
    assert_eq!(letters.len(), 2);
    assert_eq!(letters[0]["id"], added);
    assert_eq!(letters[1]["id"], next["message_id"]);
    for letter in letters {
        assert_eq!(letter["supplement_to"], *mid);
        assert_eq!(letter["reply_required"], false);
        assert!(letter.get("dispatch_id").is_none());
    }
    db.mailbox_send(s, Some("planning"), "普通信").unwrap();
    let restored = recover(s).unwrap();
    assert_eq!(restored["letters"].as_array().unwrap().len(), 3);
    assert!(!restored.to_string().contains("普通信"));
    for text in ["补充三", "补充四"] {
        run(
            "task_append",
            json!({"task_id":t,"dispatch_id":d.id,"instruction":text}),
        )
        .unwrap();
    }
    batch(db, s, "last").unwrap();
    let first = recover(s).unwrap();
    assert_eq!(first["letters"][3]["body"], "补充三");
    let second = read(
        db,
        Some(s),
        "task_get",
        &json!({"dispatch_id":d.id,"after":first["next_cursor"]}),
    )
    .unwrap();
    assert_eq!(
        second["letters"],
        json!([{"type":"supplement","body":"补充四"}])
    );
    assert!(second["next_cursor"].is_null());
    let review = submit().unwrap();
    assert!(recover(s).is_err());
    assert_eq!(index(s)["items"], json!([]));
    assert!(recover("planning").unwrap()["letter"].is_null());
    batch(db, "planning", "review").unwrap();
    let lead = recover("planning").unwrap();
    assert_eq!(
        lead["letter"],
        json!({"type":"submission","body":"已验证","id":review.id})
    );
    assert_eq!(recover("planning").unwrap(), lead);
    assert!(recover("design").is_err());
    assert!(append("planning", &new_id()).is_err());
    approve(&review.id).unwrap();
    assert!(recover("planning").is_err());
    assert!(append("planning", &new_id()).is_err());
    let next = run("item_create", json!({"task_id":t,"title":"下一项"})).unwrap();
    run("task_assign",json!({"task_id":t,"assignments":[{"item_id":next["item_id"],"instruction":"检查","session_id":s}]})).unwrap();
    let d = dispatch::next(db).unwrap().unwrap();
    dispatch::claim(db, &d, false).unwrap();
    dispatch::finish(db, &d.id, "delivered", "test").unwrap();
    batch(db, s, "second").unwrap();
    run(
        "task_append",
        json!({"task_id":t,"dispatch_id":d.id,"instruction":"补充"}),
    )
    .unwrap();
    assert_eq!(db.mailbox_unread_ids(s).unwrap().len(), 1);
    run(
        "task_stop",
        json!({"task_id":t,"dispatch_id":d.id,"verified_stop":"已核实停止"}),
    )
    .unwrap();
    assert_eq!(db.mailbox_unread(s).unwrap(), 0);
    assert!(db.mailbox_unread_ids(s).unwrap().is_empty());
    assert_eq!(batch(db, s, "after-stop").unwrap()["items"], json!([]));
}

#[test]
fn reopening_and_self_completion_preserve_earlier_verdicts_until_task_purge() {
    let f = Space::new();
    let db = &f.db;
    let w = |op: &str, args: Value| write(db, Some("planning"), op, &args, &new_id());
    let task = w(
        "task_create",
        json!({"title":"交付","items":[{"title":"复核"}]}),
    )
    .unwrap();
    let id = task["task_id"].as_str().unwrap();
    let item = task["items"][0]["item_id"].as_str().unwrap();
    let mut history = Vec::new();
    for round in 1..=2 {
        w(
            "task_assign",
            json!({"task_id":id,"assignments":[{"instruction":"check","item_id":item,"session_id":"technical"}]}),
        )
        .unwrap();
        let d = dispatch::next(db).unwrap().unwrap();
        dispatch::claim(db, &d, false).unwrap();
        dispatch::finish(db, &d.id, "delivered", "test").unwrap();
        let reply = db
            .report_for_test(
                "technical",
                &d.message_id,
                "已完成",
                crate::mailbox::Feedback::Review,
            )
            .unwrap();
        let verdict = json!({"task_id":id,"item_id":item,"approved":true,"reply_id":reply.id});
        // The linked message alone isn't sufficient if the bound worker changed.
        db.write()
            .execute(
                "UPDATE dispatches SET target_session_id='design' WHERE id=?",
                [&d.id],
            )
            .unwrap();
        assert!(w("task_review", verdict.clone()).is_err());
        db.write()
            .execute(
                "UPDATE dispatches SET target_session_id='technical' WHERE id=?",
                [&d.id],
            )
            .unwrap();
        let accepted = w("task_review", verdict).unwrap();
        let revision = accepted["revision"].as_i64().unwrap();
        history.push((revision, reply.id));
        let current = || {
            read(db, Some("planning"), "task_get", &json!({"task_id":id})).unwrap()["items"][0]
                .clone()
        };
        assert_eq!(current()["self_completed"], false);
        w(
            "item_update",
            json!({"task_id":id,"item_id":item,"revision":revision,"status":"active"}),
        )
        .unwrap();
        assert_eq!(current()["self_completed"], false);
        if round == 2 {
            w("item_update",json!({"task_id":id,"item_id":item,"revision":current()["revision"],"status":"completed"})).unwrap();
            assert_eq!(current()["self_completed"], true);
        }
    }

    let reopened = Db::open(&f.home.db_path).unwrap();
    let db = &reopened;
    let saved = db.read().prepare(
        "SELECT accepted_revision,review_reply_id FROM dispatches WHERE item_id=? ORDER BY round"
    ).unwrap().query_map([item], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert_eq!(saved, history);
    for sql in [
        "UPDATE mailbox_messages SET body='替换' WHERE id=?",
        "DELETE FROM mailbox_messages WHERE id=?",
        "UPDATE dispatches SET approved=NULL,review_reply_id=NULL,accepted_revision=NULL WHERE review_reply_id=?",
        "DELETE FROM dispatches WHERE review_reply_id=?",
    ] {
        assert!(db.write().execute(sql, [&history[1].1]).is_err(), "{sql}");
    }
    let delete_lead = || {
        db.write()
            .execute("DELETE FROM sessions WHERE id='planning'", [])
    };
    assert!(delete_lead().is_err());
    crate::workspace::workstream::archive_workstream(db, id).unwrap();
    crate::workspace::workstream::delete_workstream_permanently(db, id).unwrap();
    assert_eq!(delete_lead().unwrap(), 1);
    assert!(!db
        .read()
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap());
}

#[test]
fn ordinary_lead_runs_cross_project_rework_without_reading_other_history() {
    use crate::cli::access::Access;
    let f = Space::new();
    let db = &f.db;
    let (agent, _, agent_id) = f.leads();
    let alias = "planning";
    let w = |caller: &str, op: &str, args: Value| write(db, Some(caller), op, &args, &new_id());
    let rights = |caller: &str| Access::load(db, &f.home, caller).unwrap();
    let remote = tempfile::tempdir().unwrap();
    let dir =
        crate::workspace::resolver::physical_directory(&remote.path().to_string_lossy()).unwrap();
    let cwd = dir.as_str();
    db.write()
        .execute_batch(
            "INSERT INTO projects(id,name,created_at,updated_at) VALUES('q','Other','x','x');",
        )
        .unwrap();
    let path =
        crate::storage::workspace::insert_workspace_path_conn(&db.write(), cwd, "q").unwrap();
    db.write().execute("UPDATE sessions SET workspace_path_id=?,cwd=?,title='private-title' WHERE id='quality'",params![path,cwd]).unwrap();
    assert!(!rights(alias).can_launch_in("q"));
    for forged in [
        json!({"owner_agent_id":agent_id}),
        json!({"lead_session_id":"engineering"}),
    ] {
        let mut args = forged;
        args["title"] = json!("pretend");
        assert!(w(alias, "task_create", args).is_err());
    }
    let t = w(
        alias,
        "task_create",
        json!({"title":"Delivery","description":"test","project_ids":["q"],
        "items":[{"title":"check"}]}),
    )
    .unwrap();
    let id = &t["task_id"];
    let item = &t["items"][0]["item_id"];
    let get = |caller: &str| read(db, Some(caller), "task_get", &json!({"task_id":id}));
    let own = get(alias).unwrap();
    assert_eq!(own["lead_session_id"], alias);
    assert!(own.get("owner_agent_id").is_none());
    assert_eq!(own["project_ids"], json!(["q"]));
    let mine_now = || {
        read(db, Some(alias), "task_list", &json!({"scope":"leading"})).unwrap()["items"].clone()
    };
    assert_eq!(mine_now()[0]["id"], *id);
    assert_eq!(own["can_manage"], true);
    assert_eq!(own["needs_takeover"], false);
    assert_eq!(get("engineering").unwrap()["can_manage"], false);
    assert_eq!(get(&agent).unwrap()["can_manage"], false);
    assert_eq!(
        read(db, Some(alias), "task_list", &json!({"mine":true})).unwrap()["items"][0]["id"],
        *id
    );
    assert_eq!(
        read(db, Some("engineering"), "task_list", &json!({"mine":true})).unwrap()["items"],
        json!([])
    );
    let list = |caller: &str| {
        read(
            db,
            Some(caller),
            "task_targets",
            &json!({"task_id":id,"project_id":"q"}),
        )
    };
    let targets = list(alias).unwrap();
    assert_eq!(targets["items"][0]["session_id"], "quality");
    assert!(!targets.to_string().contains("private-title"));
    assert!(list("engineering").is_err() && list(&agent).is_err());
    assert!(rights(alias).manages_task(id.as_str().unwrap()));
    assert!(!rights(alias).session_read("quality"));
    assert!(rights(alias).can_launch_in("q"));
    assert!(!rights("engineering").can_launch_in("q"));
    for action in ["takeover", "accept", "force"] {
        assert!(w(
            "engineering",
            "task_transfer",
            json!({"task_id":id,"version":1,"action":action,"text":"take"})
        )
        .is_err());
    }
    let order = |target: &str| json!({"task_id":id,"assignments":[{"instruction":"check","item_id":item,"session_id":target}]});
    assert!(w("engineering", "task_assign", order("quality")).is_err());
    for target in [alias, "missing"] {
        assert!(
            w(alias, "task_assign", order(target)).unwrap()["assignments"][0]["error"].is_string()
        );
    }
    let first = w(alias, "task_assign", order("quality")).unwrap();
    assert_eq!(first["assignments"][0]["round"], 1);
    for round in 1..=2 {
        let d = dispatch::next(db).unwrap().unwrap();
        assert_eq!(d.target_session_id, "quality");
        dispatch::claim(db, &d, false).unwrap();
        dispatch::finish(db, &d.id, "delivered", "test").unwrap();
        let page = crate::mailbox::receive::batch(db, "quality", &d.id).unwrap();
        let mail = &page["items"][0];
        assert_eq!(mail["type"], "assignment");
        assert_eq!(mail["from"], alias);
        if round == 2 {
            assert!(mail["body"].as_str().unwrap().contains("retest"));
        }
        let reply = db
            .report_for_test(
                "quality",
                &d.message_id,
                "report",
                crate::mailbox::Feedback::Review,
            )
            .unwrap();
        let verdict = json!({"task_id":id,"item_id":item,"reply_id":reply.id,"approved":round==2,"text":(round!=2).then_some("retest")});
        assert!(w("quality", "task_review", verdict.clone()).is_err());
        let result = w(alias, "task_review", verdict).unwrap();
        if round == 1 {
            assert_eq!(result["assignment"]["round"], 2);
        } else {
            assert_eq!(result["status"], "completed");
        }
    }
    w(
        alias,
        "task_update",
        json!({"task_id":id,"version":1,"project_ids":["p"]}),
    )
    .unwrap();
    assert_eq!(get("quality").unwrap()["can_manage"], false);
    assert_eq!(list(alias).unwrap()["items"][0]["session_id"], "quality");
    assert!(!rights(alias).can_launch_in("q"));
    w(
        alias,
        "task_close",
        json!({"task_id":id,"version":2,"conclusion":"ok"}),
    )
    .unwrap();
    assert!(rights(alias).can_launch_in("p"));
    assert_eq!(mine_now(), json!([]));
}

#[test]
fn ordinary_lead_default_project_and_revocation_are_checked_at_delivery() {
    let f = Space::new();
    let w = |caller: &str, op: &str, args: Value| write(&f.db, Some(caller), op, &args, &new_id());
    let create = |s: &str| {
        w(
            s,
            "task_create",
            json!({"title":"task","description":"test","items":[{"title":"item"}]}),
        )
    };
    assert!(create("missing-session").is_err());
    let list = |args: Value| read(&f.db, Some("engineering"), "task_list", &args).unwrap();
    let empty = list(json!({"project_id":"p"}));
    assert_eq!(empty["items"], json!([]));
    let hint = empty["hint"].as_str().unwrap();
    assert!(hint.contains("task_create") && hint.contains("task_assign"));
    for args in [
        json!({"after":10}),
        json!({"pending_changes":true}),
        json!({"status":"completed"}),
        json!({"visibility":"archived"}),
        json!({"dispatch_id":"none"}),
    ] {
        assert!(list(args).get("hint").is_none());
    }
    assert!(read(&f.db, None, "task_list", &json!({}))
        .unwrap()
        .get("hint")
        .is_none());
    assert!(list(json!({}))["items"].as_array().unwrap().is_empty());
    let task = create("planning").unwrap();
    let id = &task["task_id"];
    let get = || read(&f.db, None, "task_get", &json!({"task_id":id})).unwrap();
    assert_eq!(get()["project_ids"], json!(["p"]));
    let item = &task["items"][0]["item_id"];
    w(
        "planning",
        "task_assign",
        json!({"task_id":id,"assignments":[{"instruction":"check","item_id":item,"session_id":"engineering"}]}),
    )
    .unwrap();
    let d = dispatch::next(&f.db).unwrap().unwrap();
    assert!(dispatch::eligible(&f.db, &d).unwrap());
    f.db.write()
        .execute(
            "UPDATE sessions SET archived_at='now' WHERE id='planning'",
            [],
        )
        .unwrap();
    assert_eq!(get()["needs_takeover"], true);
    assert!(create("planning").is_err());
    assert!(dispatch::claim(&f.db, &d, false).is_err());
    write(
        &f.db,
        None,
        "task_transfer",
        &json!({"task_id":id,"version":1,"lead_session_id":"engineering","text":"接续"}),
        &new_id(),
    )
    .unwrap();
    assert!(can_manage_task_conn(&f.db.read(), "engineering", id.as_str().unwrap()).unwrap());
}

#[test]
fn unbound_lead_can_dispatch_and_transfer_to_an_unrelated_project() {
    let f = Space::new();
    let call = |s: &str, name: &str, args: Value| write(&f.db, Some(s), name, &args, &new_id());
    let create = call(
        "quality",
        "task_create",
        json!({"title":"unbound","description":"test","project_ids":["spare"],"items":[{"title":"check"}]}),
    )
    .unwrap();
    let id = &create["task_id"];
    let item = &create["items"][0]["item_id"];
    let query = json!({"task_id":id});
    let get = |s: &str| read(&f.db, Some(s), "task_get", &query);
    let candidates = || {
        read(&f.db, None, "task_leads", &query).unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["session_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(get("quality").unwrap()["project_ids"], json!(["spare"]));
    assert!(candidates().iter().any(|s| s == "quality"));
    assert!(candidates().iter().any(|s| s == "planning"));
    assert!(read(&f.db, Some("quality"), "task_leads", &query).is_err());
    assert_eq!(get("planning").unwrap()["can_manage"], false);
    let order = call(
        "quality",
        "task_assign",
        json!({"task_id":id,"assignments":[{"instruction":"check","item_id":item,"session_id":"engineering"}]}),
    )
    .unwrap();
    assert_eq!(order["assignments"][0]["round"], 1);
    let d = dispatch::next(&f.db).unwrap().unwrap();
    assert!(dispatch::eligible(&f.db, &d).unwrap());
    let args = json!({"task_id":id,"lead_session_id":"planning","version":1,"text":"交接"});
    let handoff = || write(&f.db, Some("quality"), "task_transfer", &args, "transfer");
    f.db.write().execute_batch("CREATE TRIGGER reject_handoff BEFORE INSERT ON mailbox_messages BEGIN SELECT RAISE(ABORT,'refuse'); END;").unwrap();
    assert!(handoff().is_err());
    assert_eq!(get("quality").unwrap()["can_manage"], true);
    assert_eq!(get("quality").unwrap()["version"], 1);
    assert_eq!(f.db.mailbox_unread("planning").unwrap(), 0);
    assert!(dispatch::eligible(&f.db, &d).unwrap());
    f.db.write()
        .execute_batch("DROP TRIGGER reject_handoff")
        .unwrap();
    let sent = handoff().unwrap();
    assert_eq!(sent, handoff().unwrap());
    assert_eq!(sent["version"], 2);
    assert_eq!(sent["handoff_sent"], true);
    assert_eq!(f.db.mailbox_unread_ids("planning").unwrap().len(), 1);
    assert_eq!(get("planning").unwrap()["can_manage"], true);
    assert_eq!(get("quality").unwrap()["can_manage"], false);
    assert!(dispatch::claim(&f.db, &d, false).is_err());
    assert!(call(
        "planning",
        "task_transfer",
        json!({"task_id":id,"lead_session_id":"planning","version":2,"text":"same"})
    )
    .is_err());
    let assign = json!({"task_id":id,"lead_session_id":"quality","version":2,"text":"请复核"});
    for _ in 0..2 {
        write(&f.db, None, "task_transfer", &assign, "desktop-transfer").unwrap();
    }
    assert_eq!(get("quality").unwrap()["can_manage"], true);
    assert_eq!(get("planning").unwrap()["can_manage"], false);
    let mail = f.db.mailbox_unread_ids("quality").unwrap();
    assert_eq!(mail.len(), 1);
    let notice = f.db.mailbox_read("quality", &mail[0]).unwrap();
    assert_eq!(notice.sender_session_id, "system");
    assert_eq!(notice.body, "请复核");
    assert_eq!(notice.fields.task_id.as_deref(), id.as_str());
    assert!(notice.fields.subject.unwrap().starts_with("任务交接 · "));
    assert!(!notice.reply_required);
}

#[test]
fn disabled_or_stale_sessions_cannot_lead_or_receive_a_handoff() {
    let f = Space::new();
    let (lead, _, id, _) = start(&f);
    let send = |s: &str| {
        write(
            &f.db,
            Some(&lead),
            "task_transfer",
            &json!({"task_id":id,"lead_session_id":s,"version":1,"text":"test"}),
            &new_id(),
        )
    };
    f.db.write()
        .execute(
            "UPDATE sessions SET workspace_path_id='missing' WHERE id='design'",
            [],
        )
        .unwrap();
    assert!(send("design").is_err());
    assert!(write(
        &f.db,
        Some("design"),
        "task_create",
        &json!({"title":"invalid"}),
        &new_id()
    )
    .is_err());
    send("quality").unwrap();
    f.db.set_setting("plugins.noending.codex", "disabled")
        .unwrap();
    assert_eq!(
        read(&f.db, None, "task_leads", &json!({"task_id":id})).unwrap()["items"],
        json!([])
    );
    assert!(write(
        &f.db,
        Some("quality"),
        "task_transfer",
        &json!({"task_id":id,"lead_session_id":"planning","version":2,"text":"disabled"}),
        &new_id()
    )
    .is_err());
    assert!(write(
        &f.db,
        None,
        "task_transfer",
        &json!({"task_id":id,"lead_session_id":"planning","version":2,"text":"disabled"}),
        &new_id()
    )
    .is_err());
    assert!(write(
        &f.db,
        Some("quality"),
        "task_create",
        &json!({"title":"disabled"}),
        &new_id()
    )
    .is_err());
}

#[test]
fn local_candidates_and_creation_hint_exclude_disabled_workers_before_paging() {
    let f = Space::new();
    let db = &f.db;
    db.write()
        .execute("UPDATE sessions SET agent_tool='pi' WHERE id='design'", [])
        .unwrap();
    db.set_setting("plugins.noending.pi", "disabled").unwrap();
    let t = write(
        db,
        Some("planning"),
        "task_create",
        &json!({"title":"test","items":[{"title":"worker"}]}),
        &new_id(),
    )
    .unwrap();
    let id = &t["task_id"];
    assert!(t["hint"].as_str().unwrap().contains("2 个候选会话"));
    let page = |after: i64| {
        read(
            db,
            Some("planning"),
            "task_targets",
            &json!({"task_id":id,"project_id":"p","limit":1,"after":after}),
        )
        .unwrap()
    };
    let first = page(0);
    assert_eq!(first["items"][0]["session_id"], "engineering");
    let second = page(first["next_cursor"].as_i64().unwrap());
    assert_eq!(second["items"][0]["session_id"], "technical");
    assert!(second["next_cursor"].is_null());
    let result=write(db,Some("planning"),"task_assign",&json!({"task_id":id,"assignments":[{"instruction":"check","item_id":t["items"][0]["item_id"],"session_id":"design"}]}),&new_id()).unwrap();
    assert!(result["assignments"][0]["error"]
        .as_str()
        .unwrap()
        .contains("unsupported_target"));
    assert!(dispatch::next(db).unwrap().is_none());
}

#[test]
fn explicit_workers_receive_only_their_brief_without_acquiring_management_rights() {
    let f = Space::new();
    let db = &f.db;
    let (agent, _, _) = f.leads();
    let w = |caller: &str, op: &str, args: Value| write(db, Some(caller), op, &args, &new_id());
    for (lead, worker) in [
        ("quality", "planning"),
        ("planning", "quality"),
        ("planning", agent.as_str()),
    ] {
        let task = w(
            lead,
            "task_create",
            json!({"title":"Test","project_ids":["spare"],"items":[{"title":"implement"},{"title":"not-for-worker"}]}),
        )
        .unwrap();
        let id = &task["task_id"];
        let item = &task["items"][0]["item_id"];
        let query = json!({"task_id":id});
        let view = || read(db, Some(worker), "task_get", &query);
        assert_eq!(view().unwrap()["can_manage"], false);
        let options = read(db, Some(lead), "task_targets", &query).unwrap();
        let targets = options["items"].as_array().unwrap();
        assert!(targets.iter().any(|t| t["session_id"] == worker));
        assert!(!targets.iter().any(|t| t["session_id"] == lead));
        assert!(!options.to_string().contains("path_id") && options.get("paths").is_none());
        if lead == "quality" {
            let auto = w(
                lead,
                "task_assign",
                json!({"task_id":id,"assignments":[{"instruction":"check","item_id":item,"project_id":"p"}]}),
            )
            .unwrap();
            assert!(auto["assignments"][0]["error"].is_string());
        }
        let send = w(
            lead,
            "task_assign",
            json!({"task_id":id,"assignments":[{"item_id":item,"session_id":worker,"instruction":"needed"}]}),
        )
        .unwrap();
        assert_eq!(send["assignments"][0]["round"], 1, "{send}");
        let d = dispatch::next(db).unwrap().unwrap();
        assert_eq!(d.target_session_id, worker);
        dispatch::claim(db, &d, false).unwrap();
        dispatch::finish(db, &d.id, "delivered", "verified").unwrap();
        let page = crate::mailbox::receive::batch(db, worker, &d.id).unwrap();
        let msg = &page["items"][0];
        assert_eq!(msg["type"], "assignment");
        let body = msg["body"].as_str().unwrap();
        assert!(!body.contains("not-for-worker"));
        assert!(body.contains("needed"));
        assert_eq!(view().unwrap()["can_manage"], false);
        assert!(w(
            worker,
            "item_create",
            json!({"task_id":id,"title":"out of scope"})
        )
        .is_err());
        let r = db
            .reply_feedback(
                worker,
                &d.message_id,
                "done",
                Some(crate::mailbox::Feedback::Review),
            )
            .unwrap();
        let result = w(
            lead,
            "task_review",
            json!({"task_id":id,"item_id":item,"reply_id":r.id,"approved":true}),
        )
        .unwrap();
        assert_eq!(result["status"], "completed");
    }
}

#[test]
fn mixed_projects_can_be_edited_and_handed_off_to_any_valid_session() {
    let f = Space::new();
    let db = &f.db;
    let (lead, sibling, _) = f.leads();
    let (other, _, _) = f.named_leads("另一位", "third", "fourth");
    let first = agent_project_for_session(&db.read(), &lead)
        .unwrap()
        .unwrap();
    let second = agent_project_for_session(&db.read(), &other)
        .unwrap()
        .unwrap();
    let op = |who: &str, name: &str, args: Value| write(db, Some(who), name, &args, &new_id());
    let task = op(&lead, "task_create", json!({"title":"跨项目"})).unwrap();
    let id = &task["id"];
    let get = |who: &str| read(db, Some(who), "task_get", &json!({"task_id":id}));
    assert_eq!(get("planning").unwrap()["project_ids"], json!([first]));
    assert_eq!(get(&other).unwrap()["can_manage"], false);
    let edit = |version, ids: Value| {
        op(
            &lead,
            "task_update",
            json!({"task_id":id,"version":version,"project_ids":ids}),
        )
    };
    edit(1, json!([first, "p", second, first])).unwrap();
    let detail = get(&sibling).unwrap();
    assert_eq!(detail["projects"].as_array().unwrap().len(), 3);
    assert_eq!(
        detail["projects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["is_agent"] == true)
            .count(),
        2
    );
    edit(2, json!([second])).unwrap();
    assert_eq!(get(&lead).unwrap()["can_manage"], true);
    assert_eq!(get(&other).unwrap()["project_ids"], json!([second]));
    let transfer = |from: &str, to: &str, version| {
        op(
            from,
            "task_transfer",
            json!({"task_id":id,"version":version,"lead_session_id":to,"text":"接续"}),
        )
    };
    transfer(&lead, "planning", 3).unwrap();
    assert!(transfer(&lead, &sibling, 4).is_err());
    transfer("planning", &sibling, 4).unwrap();
    transfer(&sibling, &other, 5).unwrap();
    assert_eq!(get(&other).unwrap()["can_manage"], true);
    crate::workspace::project::set_project_archived(db, &second, true).unwrap();
    assert!(get(&other).is_err());
    assert_eq!(get(&lead).unwrap()["needs_takeover"], true);
    assert!(op(
        "planning",
        "task_create",
        json!({"title":"不可用","project_ids":[second]})
    )
    .is_err());
}

#[test]
fn list_defaults_to_the_callers_project_but_explicit_and_followup_filters_cross_projects() {
    let f = Space::new();
    let db = &f.db;
    let (agent, _, _) = f.leads();
    let create = |args| write(db, Some("planning"), "task_create", &args, &new_id()).unwrap();
    let own = create(json!({"title":"default"}));
    let external =
        create(json!({"title":"outside","project_ids":["spare"],"items":[{"title":"test"}]}));
    let other = write(
        db,
        Some(&agent),
        "task_create",
        &json!({"title":"agent"}),
        &new_id(),
    )
    .unwrap();
    let page = |who: &str, args| read(db, Some(who), "task_list", &args).unwrap();
    let ids = |who: &str, args| {
        page(who, args)["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("planning", json!({})), [own["id"].clone()]);
    assert_eq!(ids(&agent, json!({})), [other["id"].clone()]);
    assert_eq!(ids("quality", json!({})).len(), 3);
    assert_eq!(ids("planning", json!({"mine":true})).len(), 2);
    assert_eq!(ids("planning", json!({"scope":"all"})).len(), 3);
    assert_eq!(
        ids("planning", json!({"project_id":"spare","mine":true})),
        [external["id"].clone()]
    );
    assert!(ids("planning", json!({"pending_changes":true})).contains(&other["id"]));
    let first = page("planning", json!({"scope":"all","limit":2}));
    let next = page(
        "planning",
        json!({"scope":"all","after":first["next_cursor"],"limit":2}),
    );
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    assert_eq!(next["items"].as_array().unwrap().len(), 1);
    assert!(next["next_cursor"].is_null());
    let assignment = write(
        db,
        Some("planning"),
        "task_assign",
        &json!({"task_id":external["id"],"assignments":[{
            "item_id":external["items"][0]["id"],"instruction":"check","session_id":"design"
        }]}),
        &new_id(),
    )
    .unwrap();
    let dispatch = assignment["assignments"][0]["dispatch_id"]
        .as_str()
        .unwrap();
    assert_eq!(
        ids("design", json!({"dispatch_id":dispatch})),
        [external["id"].clone()]
    );
}

#[test]
fn agent_project_deletion_blocks_unfinished_tasks_and_removes_finished_orphans() {
    use crate::workspace::{project, wiring::WorkspaceLayer, workstream};
    let f = Space::new();
    let layer = WorkspaceLayer::new(&f.home);
    let profile = agent::create_profile(
        &f.db,
        &f.home,
        &layer,
        agent::AgentCreate {
            name: "保留任务".into(),
            agents: None,
        },
    )
    .unwrap();
    let project = &profile.id;
    let task =
        workstream::create_workstream(&f.db, "任务", "", std::slice::from_ref(project)).unwrap();
    assert!(workstream::projects_for_workstream(&f.db, &task.id).unwrap()[0].is_agent);
    assert!(workstream::set_workstream_projects(&f.db, &task.id, &[]).is_err());
    workstream::archive_workstream(&f.db, &task.id).unwrap();
    project::set_project_archived(&f.db, project, true).unwrap();
    let projection = layer.projection();
    let ids = std::slice::from_ref(project);
    let preview = || project::project_deletion_impact(&f.db, ids, projection.policy());
    assert!(preview().is_err());
    assert_eq!(
        workstream::projects_for_workstream(&f.db, &task.id).unwrap()[0].id,
        *project
    );
    f.db.write()
        .execute(
            "UPDATE workstreams SET status='cancelled' WHERE id=?",
            [&task.id],
        )
        .unwrap();
    let impact = preview().unwrap();
    project::delete_projects_permanently(&f.db, ids, &impact, projection.policy(), Some(&f.home))
        .unwrap();
    assert!(f.db.get_workstream(&task.id).unwrap().is_none());
}

#[test]
fn all_task_writers_require_a_project_after_applying_session_defaults() {
    let f = Space::new();
    let save =
        |who: Option<&str>, name: &str, args: Value| write(&f.db, who, name, &args, &new_id());
    for who in [None, Some("quality")] {
        for args in [
            json!({"title":"missing"}),
            json!({"title":"empty","project_ids":[]}),
            json!({"title":"remote only","project_ids":["peer:other:project"]}),
        ] {
            assert!(save(who, "task_create", args)
                .unwrap_err()
                .to_string()
                .contains("至少"));
        }
    }
    for projects in [json!([]), json!(["peer:other:project"])] {
        assert!(save(
            Some("planning"),
            "task_create",
            json!({"title":"explicit","project_ids":projects})
        )
        .is_err());
    }
    let draft = save(
        None,
        "task_create",
        json!({"title":"keep","project_ids":["p"]}),
    )
    .unwrap();
    let id = draft["task_id"].as_str().unwrap();
    for projects in [json!([]), json!(["peer:other:project"])] {
        assert!(save(
            None,
            "task_update",
            json!({"task_id":id,"title":"changed","version":1,"project_ids":projects})
        )
        .unwrap_err()
        .to_string()
        .contains("本地项目"));
    }
    assert_eq!(f.db.get_workstream(id).unwrap().unwrap().title, "keep");
    assert_eq!(
        crate::storage::workstream_projects::project_ids_for_workstream(&f.db.read(), id).unwrap(),
        ["p"]
    );
    assert!(crate::workspace::workstream::create_workstream(&f.db, "invalid", "", &[]).is_err());
    assert_eq!(f.db.list_workstreams(None).unwrap().len(), 1);
}
