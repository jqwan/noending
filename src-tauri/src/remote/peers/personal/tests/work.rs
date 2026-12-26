use super::*;
use crate::workspace::{dispatch, linked_tasks, task_space};
use rusqlite::params;

impl Site {
    fn receive_work(&self) -> Value {
        let batch = crate::mailbox::receive::batch(&self.db, &self.session, &new_id()).unwrap();
        let items = batch["items"].as_array().unwrap();
        assert!(!items.is_empty(), "{batch}");
        items.last().unwrap().clone()
    }

    fn project(&self, remote: &str) -> String {
        let id = new_id();
        let meta = json!({"remotes":{"origin":remote}}).to_string();
        let c = self.db.write();
        c.execute(
            "INSERT INTO git_identities(id,common_dir,metadata) VALUES(?1,?1,?2)",
            params![id, meta],
        )
        .unwrap();
        c.execute("INSERT INTO projects(id,name,git_id,created_at,updated_at) VALUES(?1,'demo',?1,'x','x')",[&id]).unwrap();
        c.execute(
            "INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES(?1,'/private',?1)",
            [&id],
        )
        .unwrap();
        c.execute(
            "UPDATE sessions SET workspace_path_id=?1 WHERE id=?2",
            params![id, self.session],
        )
        .unwrap();
        id
    }
    fn work(&self, other: &Self) {
        self.work_with(other, true);
    }
    fn work_with(&self, other: &Self, exclusions: bool) {
        let revision: String = self
            .db
            .read()
            .query_row(
                "SELECT revision FROM task_peer_cache WHERE grant_id=?",
                [&self.device.id],
                |r| r.get(0),
            )
            .optional()
            .unwrap()
            .unwrap_or_default();
        let raw = outbox(
            &other.db,
            &other.home,
            &other.device.id,
            Some(&self.device.id),
            None,
            Some((
                &format!("w1:auto.subject.append.progress1.answer1.agent1.{revision}:"),
                vec![],
                exclusions,
                &linked_tasks::stop_checks(&self.db, &self.device.id).unwrap(),
            )),
        )
        .unwrap();
        assert!(!raw.to_string().contains("/private"));
        assert!(!raw.to_string().contains("example.org"));
        accept(
            &self.db,
            &self.home,
            &self.device,
            serde_json::from_value(raw).unwrap(),
        )
        .unwrap();
    }
    fn change(&self, name: &str, args: Value) -> Value {
        task_space::write(&self.db, Some(&self.session), name, &args, &new_id()).unwrap()
    }
    fn report(&self, mid: &str, body: &str, action: &str) -> crate::cli::CliResult<Value> {
        let id: String = self
            .db
            .read()
            .query_row("SELECT id FROM dispatches WHERE message_id=?", [mid], |r| {
                r.get(0)
            })
            .unwrap();
        crate::mailbox::report(
            &self.db,
            &self.home,
            &self.session,
            &json!({"dispatch_id":id,"action":action,"message":body}),
            &new_id(),
        )
    }
}

#[test]
fn explicit_peer_order_needs_no_project_link_and_rework_keeps_the_exact_recipient() {
    let a = Site::new("local");
    let b = Site::new("peer");
    let local = a.project("git@example.org:me/demo.git");
    let remote = b.project("https://example.org/me/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let read = |name: &str, args: Value| task_space::read(&a.db, Some(&a.session), name, &args);
    let p = read("task_projects", json!({})).unwrap()["items"][0].clone();
    assert_eq!(p["matching_project_ids"], json!([local]));
    assert!(p["id"].as_str().unwrap().ends_with(&remote));
    let created = a.change(
        "task_create",
        json!({"title":"owner","items":[{"title":"check"}]}),
    );
    let task = &created["id"];
    let item = &created["items"][0]["id"];
    let args = json!({"task_id":task,"project_id":p["id"]});
    let target = a.routes()["contacts"][0]["address"].clone();
    let batch = json!({"task_id":task,"assignments":[{"item_id":item,"session_id":target,"instruction":"verify-build"}]});
    let automatic = json!({"task_id":task,"assignments":[{"instruction":"check","item_id":item,"project_id":p["id"]}]});
    assert!(a.change("task_assign", automatic)["assignments"][0]["error"].is_string());
    let targets = read("task_targets", args.clone()).unwrap();
    assert_eq!(targets["items"][0]["session_id"], target);
    assert_eq!(targets["items"][0]["project_id"], p["id"]);
    assert!(targets.get("paths").is_none());
    let sent = a.change("task_assign", batch.clone());
    assert!(sent["assignments"][0]["dispatch_id"].is_string(), "{sent}");
    assert!(dispatch::pending(&a.db).unwrap().is_empty());
    b.work(&a);
    b.work(&a);
    assert_eq!(dispatch::pending(&b.db).unwrap().len(), 1);
    let d = dispatch::next(&b.db).unwrap().unwrap();
    assert_eq!(d.message_id, sent["assignments"][0]["message_id"]);
    assert!(!d.instruction.contains("verify-build"));
    assert!(b.db.mailbox_read(&b.session, &d.message_id).is_err());
    let receive = |site: &Site, req: &str| {
        crate::mailbox::receive::batch(&site.db, &site.session, req).unwrap()["items"].clone()
    };
    assert_eq!(receive(&b, "not-attempted"), json!([]));
    dispatch::claim(&b.db, &d, false).unwrap();
    dispatch::finish(&b.db, &d.id, "queued", "native").unwrap();
    let work = receive(&b, "first");
    assert_eq!(work.as_array().unwrap().len(), 1);
    assert_eq!(work[0]["id"], d.message_id);
    assert_eq!(work[0]["subject"], "owner · check");
    assert_eq!(work[0]["body"], "verify-build");
    assert_eq!(work[0]["reply_required"], true);
    assert!(work[0]["from"].as_str().unwrap().starts_with("peer:"));
    assert_eq!(receive(&b, "first"), work);
    assert_eq!(receive(&b, "after"), json!([]));
    assert_eq!(work[0]["type"], "assignment");
    assert!(crate::mailbox::read_with_context(&b.db, &b.home, &b.session, &d.message_id).is_err());
    assert!(b.db.mailbox_arrivals(0).unwrap().is_empty());
    a.work(&b);
    let accepted = read("task_get", json!({"task_id":task})).unwrap();
    assert_eq!(accepted["project_ids"], json!([local]));
    assert_eq!(accepted["items"][0]["status"], "active");
    for message in ["checking", "finishing"] {
        b.report(&d.message_id, message, "progress").unwrap();
        a.work(&b);
        let task_view = read("task_get", json!({"task_id":task})).unwrap();
        assert_eq!(task_view["items"][0]["progress"]["message"], message);
        assert_eq!(task_view["version"], accepted["version"]);
        assert_eq!(a.db.mailbox_unread(&a.session).unwrap(), 0);
    }
    assert_eq!(accepted["counts"]["active"], 1);
    b.report(&d.message_id, "first", "help").unwrap();
    a.work(&b);
    a.work(&b);
    assert_eq!(a.db.mailbox_unread(&a.session).unwrap(), 0);
    let replies = receive(&a, "replies");
    assert_eq!(replies.as_array().unwrap().len(), 1);
    assert_eq!(replies[0]["feedback"], "blocked");
    assert_eq!(replies[0]["reply_to"], d.message_id);
    a.work(&b);
    assert_eq!(receive(&a, "replies-after-sync"), json!([]));
    let feedback = &replies[0];
    assert_eq!(feedback["type"], "help");
    assert!(feedback["reply_to"].is_string());
    assert_eq!(feedback["feedback"], "blocked");
    assert_eq!(feedback["body"], "first");
    assert_eq!(a.db.mailbox_unread(&a.session).unwrap(), 0);
    let review = |id: &Value, approved: bool| {
        a.change("task_review",json!({"task_id":task,"item_id":item,"reply_id":id,"approved":approved,"text":(!approved).then_some("check again")}))
    };
    assert_eq!(feedback["reply_required"], true);
    assert_eq!(
        read("task_get", json!({"task_id":task})).unwrap()["items"][0]["blocked"],
        true
    );
    assert!(task_space::write(&a.db,Some(&a.session),"task_review",&json!({"task_id":task,"item_id":item,"reply_id":feedback["id"],"approved":false,"text":"wrong"}),&new_id()).is_err());
    crate::mailbox::reply_as(
        &a.db,
        &a.home,
        &a.session,
        crate::mailbox::Reply {
            reply_to: feedback["id"].as_str().unwrap().into(),
            message: "continue".into(),
            reply_required: false,
        },
        Some(&new_id()),
        || {},
    )
    .unwrap_err();
    let answer = a.change(
        "task_append",
        json!({"reply_to":feedback["id"],"instruction":"continue"}),
    );
    assert_eq!(answer["delivery"], "queued");
    b.work(&a);
    a.work(&b);
    assert_eq!(
        read("task_get", json!({"task_id":task})).unwrap()["items"][0]["blocked"],
        true
    );
    assert!(b.report(&d.message_id, "too early", "submit").is_err());
    let answers = receive(&b, "answer");
    assert_eq!(answers[0]["type"], "answer");
    assert_eq!(answers[0]["body"], "continue");
    assert_eq!(answers[0]["supplement_to"], d.message_id);
    assert_eq!(
        b.db.mailbox_list(&b.session, "all", None, 10)
            .unwrap()
            .total,
        0
    );
    a.work(&b);
    assert_eq!(
        read("task_get", json!({"task_id":task})).unwrap()["items"][0]["blocked"],
        false
    );
    b.report(&d.message_id, "ready", "submit").unwrap();
    assert!(b.report(&d.message_id, "duplicate", "submit").is_err());
    a.work(&b);
    let submitted = receive(&a, "submission");
    assert!(
        read("task_get", json!({"task_id":task})).unwrap()["items"][0]
            .get("progress")
            .is_none()
    );
    let second = review(&submitted[0]["id"], false);
    assert_eq!(second["assignment"]["round"], 2);
    b.work(&a);
    b.work(&a);
    assert_eq!(dispatch::pending(&b.db).unwrap().len(), 1);
    assert!(!dispatch::actionable(&b.db.read(), &b.session, &d.message_id).unwrap());
    let next = dispatch::next(&b.db).unwrap().unwrap();
    assert_ne!(next.message_id, d.message_id);
    dispatch::claim(&b.db, &next, false).unwrap();
    dispatch::finish(&b.db, &next.id, "delivered", "native").unwrap();
    assert!(!b
        .db
        .mailbox_arrivals(0)
        .unwrap()
        .iter()
        .any(|(_, _, id)| id == &next.message_id));
    assert_eq!(b.receive_work()["body"], "check again");
    a.work(&b);
    assert_eq!(
        read("task_get", json!({"task_id":task})).unwrap()["dispatches"][1]["delivery"],
        "delivered"
    );
    b.report(&next.message_id, "verified", "submit").unwrap();
    a.work(&b);
    let feedback = a.receive_work();
    assert_eq!(feedback["body"], "verified");
    assert_eq!(review(&feedback["id"], true)["status"], "completed");
    b.work(&a);
    assert!(dispatch::pending(&b.db).unwrap().is_empty());
    assert_eq!(b.db.mailbox_unread(&b.session).unwrap(), 0);
    linked_tasks::invalidate(&a.db, None).unwrap();
    assert!(read("task_targets", args).is_err());
    assert!(read("task_projects", json!({})).unwrap()["items"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn explicit_orders_target_unbound_and_agent_sessions_without_requiring_a_project_link() {
    for profile in [false, true] {
        let a = Site::new("lead");
        let b = Site::new("worker");
        a.project("https://example.org/lead");
        if profile {
            crate::remote::peers::tests::attach_profile(&b.db, &b.home, &b.session);
        }
        a.work(&b);
        b.work(&a);
        a.work(&b);
        let task = a.change(
            "task_create",
            json!({"title":"External worker","items":[{"title":"verify"}]}),
        );
        let read = |name, args: Value| task_space::read(&a.db, Some(&a.session), name, &args);
        let projects = read("task_projects", json!({})).unwrap();
        let remote = if profile {
            assert_eq!(projects["items"][0]["name"], "Helper");
            assert_eq!(projects["items"][0]["is_agent"], true);
            projects["items"][0]["id"].clone()
        } else {
            assert_eq!(projects["items"], json!([]));
            Value::Null
        };
        let link = projects["workspaces"][0]["workspace_id"].as_str().unwrap();
        let args = json!({"task_id":task["id"],"workspace_id":link});
        let targets = read("task_targets", args.clone()).unwrap();
        let target = format!("peer:{link}:{}", b.session);
        assert_eq!(
            targets["items"],
            json!([{"session_id":target,"tool":"codex","project_id":remote}])
        );
        assert!(!targets.to_string().contains("PRIVATE"));
        let raw: String =
            a.db.read()
                .query_row(
                    "SELECT directory FROM task_peer_cache WHERE link=?",
                    [link],
                    |r| r.get(0),
                )
                .unwrap();
        assert!(!raw.contains("PRIVATE") && !raw.contains(&b.home.root_str()));
        let item = &task["items"][0]["id"];
        let assign = |address: &str| {
            a.change(
                "task_assign",
                json!({"task_id":task["id"],"assignments":[{"instruction":"check","item_id":item,"session_id":address}]}),
            )["assignments"][0]
                .clone()
        };
        let automatic = a.change(
            "task_assign",
            json!({"task_id":task["id"],"assignments":[{"instruction":"check","item_id":item,"project_id":target}]}),
        );
        assert!(automatic["assignments"][0]["error"].is_string());
        assert!(assign(&format!("peer:{}:{}", new_id(), b.session))["error"].is_string());
        let order = assign(&target);
        assert_eq!(order["delivery"], "queued");
        b.work(&a);
        let delivery = dispatch::next(&b.db).unwrap().unwrap();
        assert_eq!(delivery.target_session_id, b.session);
        dispatch::claim(&b.db, &delivery, false).unwrap();
        dispatch::finish(&b.db, &delivery.id, "delivered", "mock").unwrap();
        assert_eq!(b.receive_work()["type"], "assignment");
        b.report(&delivery.message_id, "verified", "submit")
            .unwrap();
        a.work(&b);
        let feedback = a.receive_work();
        assert!(feedback["reply_to"].is_string());
        assert_eq!(feedback["feedback"], "review");
        let accepted = a.change(
            "task_review",
            json!({"task_id":task["id"],"item_id":item,"reply_id":feedback["id"],"approved":true}),
        );
        assert_eq!(accepted["status"], "completed");
        b.work(&a);
        assert!(dispatch::pending(&b.db).unwrap().is_empty());
        linked_tasks::invalidate(&a.db, None).unwrap();
        assert!(read("task_targets", args).is_err());
    }
}

#[test]
fn only_peers_that_request_project_kinds_receive_the_extra_field() {
    let site = Site::new("worker");
    crate::remote::peers::tests::attach_profile(&site.db, &site.home, &site.session);
    let link = new_id();
    let project = |prefix| {
        let update = linked_tasks::export(&site.db, &link, prefix, true, "").unwrap();
        let snapshot = serde_json::to_value(update).unwrap();
        snapshot["snapshot"]["directory"]["projects"].clone()
    };
    let legacy = project("auto.subject.append.progress1.answer1.");
    let current = project("auto.subject.append.progress1.answer1.agent1.");
    let projects = legacy.as_object().unwrap();
    assert_eq!(projects.len(), 1);
    let (id, old) = projects.iter().next().unwrap();
    assert!(old.get("is_agent").is_none());
    assert_eq!(current[id]["is_agent"], true);
    assert_eq!(current[id]["name"], old["name"]);
}

#[test]
fn automatic_orders_cross_devices_between_agent_projects_and_recheck_worker_identity() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    let local = a.project("https://example.org/local");
    crate::remote::peers::tests::attach_profile(&a.db, &a.home, &a.session);
    crate::remote::peers::tests::attach_profile(&b.db, &b.home, &b.session);
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change(
        "task_create",
        json!({"title":"Review","items":[{"title":"check"}]}),
    );
    let read = |name, args: Value| task_space::read(&a.db, Some(&a.session), name, &args).unwrap();
    let q = json!({"task_id":task["id"]});
    let own = read("task_get", q.clone())["project_ids"][0].clone();
    let assign = || {
        a.change(
            "task_assign",
            json!({"task_id":task["id"],"assignments":[{
                "instruction":"check","item_id":task["items"][0]["id"],"project_id":remote
            }]}),
        )["assignments"][0]
            .clone()
    };
    assert!(assign()["error"].is_string());
    a.change(
        "task_update",
        json!({"task_id":task["id"],"version":1,"project_ids":[local,own,remote]}),
    );
    let detail = read("task_get", q);
    assert_eq!(detail["project_ids"].as_array().unwrap().len(), 3);
    assert!(detail["projects"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == remote && p["is_agent"] == true));
    assert_eq!(
        read("task_list", json!({"project_id":remote}))["items"][0]["id"],
        task["id"]
    );
    let order = assign();
    let mid = order["message_id"].as_str().unwrap();
    b.work(&a);
    dispatch::automatic::test_bind(&b.db, mid, &b.session).unwrap();
    let delivery = dispatch::next(&b.db).unwrap().unwrap();
    assert!(delivery.automatic);
    let old = b.db.get_session(&b.session).unwrap().unwrap().cwd.unwrap();
    b.db.write()
        .execute("UPDATE sessions SET cwd='wrong' WHERE id=?", [&b.session])
        .unwrap();
    assert!(dispatch::claim(&b.db, &delivery, false).is_err());
    b.db.write()
        .execute(
            "UPDATE sessions SET cwd=? WHERE id=?",
            params![old, b.session],
        )
        .unwrap();
    dispatch::claim(&b.db, &delivery, false).unwrap();
    dispatch::finish(&b.db, &delivery.id, "delivered", "mock").unwrap();
    let event = b.receive_work();
    assert_eq!(event["subject"], "Review · check");
    assert_eq!(event["body"], "check");
}

#[test]
fn changed_binding_rejects_personal_work_and_an_ordinary_letter_has_no_authority() {
    let a = Site::new("a");
    let b = Site::new("b");
    let local = a.project("git@example.org:alice/demo");
    b.project("git@example.org:bob/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let p = linked_tasks::projects(&a.db.read()).unwrap().pop().unwrap();
    assert_eq!(p["matching_project_ids"], json!([]));
    let task = a.change(
        "task_create",
        json!({"title":"t","project_ids":[local,p["id"]],"items":[{"title":"verify"}]}),
    );
    let address = a.routes()["contacts"][0]["address"]
        .as_str()
        .unwrap()
        .to_owned();
    let batch = json!({"task_id":task["id"],"assignments":[{"instruction":"check","item_id":task["items"][0]["id"],"session_id":address}]});
    let sent = a.change("task_assign", batch);
    assert_eq!(sent["assignments"][0]["delivery"], "queued");
    b.db.write()
        .execute("UPDATE sessions SET root_native_session_id=?", [new_id()])
        .unwrap();
    crate::remote::peers::enqueue(
        &a.db,
        &a.home,
        &a.session,
        &address,
        "check",
        crate::remote::peers::Outgoing::Instruction {
            reply_required: true,
        },
    )
    .unwrap();
    b.work(&a);
    a.work(&b);
    assert!(dispatch::pending(&b.db).unwrap().is_empty());
    assert!(b.read()["sender_authority"].get("actionable").is_none());
    let info = task_space::read(
        &a.db,
        Some(&a.session),
        "task_get",
        &json!({"task_id":task["id"]}),
    )
    .unwrap();
    assert_eq!(info["dispatches"][0]["delivery"], "failed");
}
#[test]
fn a_remote_launch_block_reports_only_the_safe_cause_once() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    let local = a.project("https://example.org/demo");
    b.project("https://example.org/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change(
        "task_create",
        json!({"title":"work","items":[{"title":"check"}],"project_ids":[local,remote]}),
    );
    let order = a.change(
        "task_assign",
        json!({"task_id":task["id"],"assignments":[{
            "instruction":"private instruction","item_id":task["items"][0]["id"],"project_id":remote
        }]}),
    );
    let mid = order["assignments"][0]["message_id"].as_str().unwrap();
    b.work(&a);
    dispatch::automatic::test_bind(&b.db, mid, &b.session).unwrap();
    let d = dispatch::next(&b.db).unwrap().unwrap();
    dispatch::automatic::launch_failed(
        &b.db,
        &d.id,
        &crate::error::AppError::ToolConfiguration("private path".into()),
    )
    .unwrap();
    a.work(&b);
    assert!(dispatch::alerts::sweep(&a.db).unwrap());
    let letter = a.receive_work();
    assert_eq!(
        letter["body"],
        "work · check · 投递失败 · 运行工具配置不可用"
    );
    let detail = task_space::read(
        &a.db,
        Some(&a.session),
        "task_get",
        &json!({"task_id":task["id"]}),
    )
    .unwrap();
    assert_eq!(detail["dispatches"][0]["issue"], "运行工具配置不可用");
    assert_eq!(detail["dispatches"][0]["attempt"], 1);
    a.work(&b);
    assert!(!dispatch::alerts::sweep(&a.db).unwrap());
}

#[test]
fn project_dispatch_resolves_on_receiver_and_first_frame_can_include_feedback() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    let local = a.project("https://example.org/demo");
    b.project("https://example.org/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change(
        "task_create",
        json!({"title":"work","items":[{"title":"check"}],"project_ids":[local,remote]}),
    );
    let req = json!({"task_id":task["id"],"assignments":[{"instruction":"check\r\n草稿  ","item_id":task["items"][0]["id"],"project_id":remote,"tool":"codex"}]});
    let detail = || {
        task_space::read(
            &a.db,
            Some(&a.session),
            "task_get",
            &json!({"task_id":task["id"]}),
        )
        .unwrap()
    };
    let info = || detail()["dispatches"][0].clone();
    let order = a.change("task_assign", req);
    assert_eq!(detail()["items"][0]["status"], "pending");
    let mid = order["assignments"][0]["message_id"].as_str().unwrap();
    assert!(dispatch::pending(&a.db).unwrap().is_empty());
    b.work(&a);
    a.work(&b);
    assert_eq!(info()["target_session_id"], "");
    a.db.write()
        .execute(
            "UPDATE dispatches SET updated_at='2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    dispatch::confirm(&a.db).unwrap();
    assert_eq!(info()["delivery"], "queued");
    dispatch::automatic::test_bind(&b.db, mid, &b.session).unwrap();
    let d = dispatch::next(&b.db).unwrap().unwrap();
    assert!(d.automatic);
    let (scope, link): (String, String) =
        b.db.read()
            .query_row(
                "SELECT exclusion_scope,workspace_id FROM dispatch_state WHERE message_id=?",
                [mid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
    assert_eq!(
        scope,
        format!("peer:{link}:{}", task["id"].as_str().unwrap())
    );
    dispatch::claim(&b.db, &d, false).unwrap();
    dispatch::finish(&b.db, &d.id, "delivered", "mock").unwrap();
    assert!(b.db.mailbox_arrivals(0).unwrap().is_empty());
    let letter = b.receive_work();
    assert_eq!(letter["type"], "assignment");
    assert_eq!(letter["subject"], "work · check");
    assert_eq!(letter["body"], "check\r\n草稿  ");
    // Acceptance and the result can arrive together on the very first exchange.
    b.report(mid, "done", "submit").unwrap();
    let worker_feedback = || {
        b.db.read()
            .query_row(
                "SELECT feedback FROM dispatch_state WHERE message_id=?",
                [mid],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
    };
    assert_eq!(
        worker_feedback(),
        "none",
        "queueing a reply is not delivery"
    );
    a.work(&b);
    a.work(&b);
    assert_eq!(info()["replies"].as_array().unwrap().len(), 1);
    b.work(&a);
    assert_eq!(worker_feedback(), "replied");
    let result = info();
    assert_eq!(
        result["target_session_id"],
        a.routes()["contacts"][0]["address"]
    );
    assert!(result["accepted_at"].is_string(), "{result}");
    assert_eq!(result["feedback"], "replied");
    // Repeated progress frames must retain the same bound row and acceptance
    // time, rather than generating writes just because control was inlined.
    let state = || {
        a.db.read().query_row(
        "SELECT target_session_id,attempt,accepted_at,selection,issue,updated_at FROM dispatches WHERE message_id=?",
        [mid], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,Option<String>>(2)?,
            r.get::<_,Option<String>>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?))).unwrap()
    };
    let bound = state();
    assert_eq!(bound.1, 1);
    assert!(bound.2.is_some() && bound.3.is_some());
    a.work(&b);
    a.work(&b);
    assert_eq!(state(), bound);

    let reply = a.receive_work();
    assert!(reply["reply_to"].is_string());
    assert_eq!(reply["feedback"], "review");
    assert_eq!(reply["body"], "done");
    assert_eq!(detail()["items"][0]["status"], "review");
    assert_eq!(detail()["counts"]["review"], 1);
    assert!(!detail().to_string().contains("done"));
    let review=a.change("task_review",json!({"task_id":task["id"],"item_id":task["items"][0]["id"],"approved":false,"reply_id":reply["id"],"text":"more"}));
    assert_eq!(
        review["assignment"]["target_session_id"],
        result["target_session_id"]
    );
    assert_eq!(detail()["items"][0]["status"], "active");
    b.work(&a);
    assert_eq!(dispatch::pending(&b.db).unwrap().len(), 1);
}

#[test]
fn detached_auto_project_cannot_export_or_receive_work_updates() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    let local = a.project("https://example.org/demo");
    b.project("https://example.org/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change("task_create",json!({"title":"verify","project_ids":[local,remote],"items":[{"title":"sent"},{"title":"queued"}]}));
    let assign = |i: usize| {
        let args = json!({"task_id":task["id"],"assignments":[{"instruction":"check","item_id":task["items"][i]["id"],"project_id":remote}]});
        a.change("task_assign", args)["assignments"][0]["message_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let sent = assign(0);
    b.work(&a);
    dispatch::automatic::test_bind(&b.db, &sent, &b.session).unwrap();
    a.work(&b);
    let queued = assign(1);
    let order = dispatch::next(&b.db).unwrap().unwrap();
    dispatch::claim(&b.db, &order, false).unwrap();
    dispatch::finish(&b.db, &order.id, "delivered", "test").unwrap();
    assert_eq!(b.receive_work()["type"], "assignment");
    b.report(&sent, "checked", "submit").unwrap();
    // Simulate losing only the project grant, leaving active rounds in place.
    a.db.write()
        .execute(
            "DELETE FROM task_peer_projects WHERE workstream_id=?",
            [task["id"].as_str().unwrap()],
        )
        .unwrap();
    a.work(&b);
    let (delivery, accepted): (String, bool) =
        a.db.read()
            .query_row(
                "SELECT delivery,d.accepted_at IS NOT NULL FROM dispatches d  WHERE d.message_id=?",
                [&sent],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
    assert_eq!(delivery, "queued");
    assert!(!accepted);
    assert_eq!(a.db.mailbox_unread(&a.session).unwrap(), 0);
    b.work(&a);
    assert!(!b
        .db
        .read()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatches WHERE message_id=?)",
            [queued],
            |r| r.get::<_, bool>(0)
        )
        .unwrap());
}

#[test]
fn peer_uncertain_worker_is_excluded_only_after_verified_stop() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    a.project("https://example.org/demo");
    b.project("https://example.org/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let task = a.change(
        "task_create",
        json!({"title":"work","items":[{"title":"test"}]}),
    );
    let sent=a.change("task_assign",json!({"task_id":task["id"],"assignments":[{
      "instruction":"check","item_id":task["items"][0]["id"],"session_id":a.routes()["contacts"][0]["address"]}]}));
    b.work(&a);
    let order = dispatch::next(&b.db).unwrap().unwrap();
    dispatch::claim(&b.db, &order, false).unwrap();
    dispatch::finish(&b.db, &order.id, "uncertain", "unknown").unwrap();
    a.work(&b);
    let expiry = || {
        b.db.read().query_row("SELECT max(expires) FROM dispatch_exclusions WHERE kind='session' AND scope='' AND subject=?",[&b.session],|r|r.get::<_,Option<i64>>(0)).unwrap()
    };
    assert_eq!(expiry(), None);
    a.change("task_stop",json!({"task_id":task["id"],"dispatch_id":sent["assignments"][0]["dispatch_id"],"verified_stop":"已停止未执行"}));
    b.work(&a);
    let until = expiry().unwrap();
    assert!(until > chrono::Utc::now().timestamp());
    b.work(&a);
    assert_eq!(expiry(), Some(until));
}

#[test]
fn peer_supplements_survive_replay_and_reject_a_review_crossing_an_append() {
    use crate::mailbox::receive::batch;
    let a = Site::new("lead");
    let b = Site::new("worker");
    let local = a.project("https://example.org/demo");
    b.project("https://example.org/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change(
        "task_create",
        json!({"title":"work","project_ids":[local,remote],"items":[{"title":"test"}]}),
    );
    let tid = &task["id"];
    let item = &task["items"][0]["id"];
    let assigned=a.change("task_assign",json!({"task_id":tid,"assignments":[{"instruction":"check","item_id":item,"project_id":remote}]}));
    let d = &assigned["assignments"][0];
    let mid = d["message_id"].as_str().unwrap();
    b.work(&a);
    dispatch::automatic::test_bind(&b.db, mid, &b.session).unwrap();
    let order = dispatch::next(&b.db).unwrap().unwrap();
    dispatch::claim(&b.db, &order, false).unwrap();
    dispatch::finish(&b.db, &order.id, "delivered", "test").unwrap();
    assert_eq!(b.receive_work()["type"], "assignment");
    a.work(&b);
    b.report(mid, "early", "submit").unwrap();
    let args =
        json!({"task_id":tid,"dispatch_id":d["dispatch_id"],"instruction":"also check restart"});
    let added = a.change("task_append", args);
    assert_eq!(added["delivery"], "queued");
    a.work(&b);
    assert_eq!(a.db.mailbox_unread(&a.session).unwrap(), 0);
    b.work(&a);
    b.work(&a);
    let id = added["message_id"].as_str().unwrap().to_string();
    assert_eq!(b.db.mailbox_unread_ids(&b.session).unwrap(), [id.clone()]);
    assert!(crate::terminal::notifications::allows_cold_wake(
        &b.db,
        Some(&b.home),
        &b.session,
        &[id.clone()]
    ));
    let early = b.report(mid, "too soon", "submit");
    assert!(early.is_err());
    let letters = batch(&b.db, &b.session, "take").unwrap();
    assert_eq!(letters["items"][0]["id"], id);
    assert_eq!(letters["items"][0]["supplement_to"], mid);
    assert_eq!(letters["items"][0]["reply_required"], false);
    assert_eq!(letters["items"][0]["body"], "also check restart");
    b.report(mid, "covered", "submit").unwrap();
    a.work(&b);
    let latest = a.receive_work();
    assert_eq!(latest["body"], "covered");
    assert_eq!(
        a.change(
            "task_review",
            json!({"task_id":tid,"item_id":item,"reply_id":latest["id"],"approved":true})
        )["status"],
        "completed"
    );
}

#[test]
fn automatic_dispatch_reuses_remote_session_only_after_approval_sync() {
    let lead = Site::new("lead");
    let worker = Site::new("worker");
    let local = lead.project("https://example.org/demo");
    worker.project("https://example.org/demo");
    lead.work(&worker);
    worker.work(&lead);
    lead.work(&worker);
    let remote = linked_tasks::projects(&lead.db.read()).unwrap()[0]["id"].clone();
    let task = lead.change(
        "task_create",
        json!({"title":"work","project_ids":[local,remote],"items":[{"title":"first"},{"title":"next"}]}),
    );
    let assign = |item: &Value| {
        let batch = lead.change(
            "task_assign",
            json!({"task_id":task["id"],"assignments":[{"instruction":"check","item_id":item,"project_id":remote}]}),
        );
        let order = &batch["assignments"][0];
        assert_eq!(order["delivery"], "queued", "{order}");
        worker.work(&lead);
        order["message_id"].as_str().unwrap().to_owned()
    };
    let first = &task["items"][0]["id"];
    let mid = assign(first);
    dispatch::automatic::test_bind(&worker.db, &mid, &worker.session).unwrap();
    let delivery = dispatch::next(&worker.db).unwrap().unwrap();
    assert_eq!(delivery.message_id, mid);
    dispatch::claim(&worker.db, &delivery, false).unwrap();
    dispatch::finish(&worker.db, &delivery.id, "delivered", "mock").unwrap();
    assert_eq!(worker.receive_work()["type"], "assignment");
    worker.report(&mid, "done", "submit").unwrap();
    lead.work(&worker);
    let reply = lead.receive_work();
    assert!(reply["reply_to"].is_string());
    assert_eq!(reply["feedback"], "review");
    assert_eq!(reply["body"], "done");

    // The owner can temporarily stop advertising an order before review.
    // This also reproduces the old receiver's inactive, ended, unverified row.
    lead.db.write().execute("INSERT OR REPLACE INTO settings(key,value) VALUES('plugins.noending.codex','disabled')",[]).unwrap();
    worker.work(&lead);
    let status = || {
        worker
            .db
            .read()
            .query_row(
                "SELECT active,feedback,verified_stop!='' FROM dispatch_state WHERE message_id=?",
                [&mid],
                |r| {
                    Ok((
                        r.get::<_, bool>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .unwrap()
    };
    assert_eq!(status(), (false, "ended".into(), false));
    lead.db
        .write()
        .execute(
            "DELETE FROM settings WHERE key='plugins.noending.codex'",
            [],
        )
        .unwrap();

    // Retry the same order so only the original round's state changes.
    let next = assign(&task["items"][1]["id"]);
    let bind = || dispatch::automatic::test_bind(&worker.db, &next, &worker.session);
    assert!(bind().is_err(), "reply alone must not release the session");
    let approved = lead.change(
        "task_review",
        json!({
            "task_id":task["id"], "item_id":first, "reply_id":reply["id"],
            "approved":true
        }),
    );
    assert_eq!(approved["status"], "completed");
    assert!(bind().is_err(), "the worker has not received approval yet");
    // Never expose historical ids to older peers or to another link.
    let confirmed = |link: &str, checks: &str| {
        let packet = linked_tasks::export(&lead.db, link, "auto.", true, checks).unwrap();
        serde_json::to_value(packet).unwrap()["snapshot"]["verified_stops"].clone()
    };
    let link = remote.as_str().unwrap().split(':').nth(1).unwrap();
    assert!(confirmed(link, "").is_null());
    assert!(confirmed(&new_id(), &mid).is_null());
    assert_eq!(confirmed(link, &mid), json!([mid]));
    worker.work(&lead);
    assert_eq!(status(), (false, "ended".into(), true));
    assert!(linked_tasks::stop_checks(&worker.db, &worker.device.id)
        .unwrap()
        .is_empty());
    bind().expect("synced approval must release the remote session for automatic dispatch");
    let delivery = dispatch::next(&worker.db).unwrap().unwrap();
    assert!(delivery.automatic);
    assert_eq!(delivery.message_id, next);
    assert_eq!(delivery.target_session_id, worker.session);
}

// Start with a genuine addressed round so both peers see the same participant.
fn complete_peer_work(a: &Site, b: &Site, task: &Value, remote: &Value) {
    let item = &task["items"].as_array().unwrap().last().unwrap()["id"];
    let peer = remote.as_str().unwrap().rsplit_once(':').unwrap().0;
    let batch = a.change(
        "task_assign",
        json!({"task_id":task["id"],"assignments":[{
            "item_id":item,"session_id":format!("{peer}:{}", b.session),"instruction":"implement"
        }]}),
    );
    let mid = batch["assignments"][0]["message_id"].as_str().unwrap();
    b.work(a);
    let delivery = dispatch::next(&b.db).unwrap().unwrap();
    assert_eq!(delivery.message_id, mid);
    dispatch::claim(&b.db, &delivery, false).unwrap();
    dispatch::finish(&b.db, &delivery.id, "delivered", "mock").unwrap();
    assert_eq!(b.receive_work()["type"], "assignment");
    b.report(mid, "done", "submit").unwrap();
    a.work(b);
    let reply = a.receive_work();
    assert_eq!(reply["feedback"], "review");
    a.change(
        "task_review",
        json!({"task_id":task["id"],"item_id":item,"reply_id":reply["id"],"approved":true}),
    );
    b.work(a);
    a.work(b);
}

#[test]
fn independent_review_requires_peer_support_and_filters_the_actual_worker() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    let local = a.project("https://example.org/demo");
    let project = b.project("https://example.org/demo");
    let alternate = new_id();
    b.db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
        VALUES(?1,'codex',?1,'test','/alternate',?2)",params![alternate,project]).unwrap();
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change(
        "task_create",
        json!({"title":"Review","items":[{"title":"check"},{"title":"implement"}],"project_ids":[local,remote]}),
    );
    complete_peer_work(&a, &b, &task, &remote);
    a.work_with(&b, false);
    let peer = remote.as_str().unwrap().rsplit_once(':').unwrap().0;
    let assign = || {
        a.change(
            "task_assign",
            json!({"task_id":task["id"],"assignments":[{
                "instruction":"check","item_id":task["items"][0]["id"],"project_id":remote,"independent_review":true
            }]}),
        )["assignments"][0]
            .clone()
    };
    assert!(assign()["error"]
        .as_str()
        .unwrap()
        .contains("unsupported_target"));
    a.work(&b);
    let sent = assign();
    assert_eq!(sent["delivery"], "queued", "{sent}");
    let mid = sent["message_id"].as_str().unwrap();
    b.work(&a);
    b.work(&a);
    assert!(dispatch::automatic::test_bind(&b.db, mid, &b.session).is_err());
    assert!(dispatch::pending(&b.db).unwrap().is_empty());
    dispatch::automatic::test_bind(&b.db, mid, &alternate).unwrap();
    a.work(&b);
    let detail = task_space::read(
        &a.db,
        Some(&a.session),
        "task_get",
        &json!({"task_id":task["id"]}),
    )
    .unwrap();
    assert_eq!(
        detail["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == sent["dispatch_id"])
            .unwrap()["target_session_id"],
        format!("{peer}:{alternate}")
    );
}

#[test]
fn constrained_orders_fail_closed_on_peer_downgrade_or_conflicting_receipts() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    let local = a.project("https://example.org/demo");
    b.project("https://example.org/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change("task_create",json!({"title":"work","items":[{"title":"before"},{"title":"after"},{"title":"receipt"},{"title":"implement"}],"project_ids":[local,remote]}));
    complete_peer_work(&a, &b, &task, &remote);
    let assign = |i: usize| {
        a.change("task_assign",json!({"task_id":task["id"],"assignments":[{
        "instruction":"check","item_id":task["items"][i]["id"],"project_id":remote,"independent_review":true
    }]}))["assignments"][0]["message_id"].as_str().unwrap().to_owned()
    };
    let state = |mid: &str| {
        a.db.read().query_row(
        "SELECT delivery, active, target_session_id, confirmed_at FROM dispatches WHERE message_id=?",
        [mid],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?))
    ).unwrap()
    };
    let after = assign(1);
    b.work(&a);
    a.work(&b);
    assert_eq!(state(&after).0, "queued");
    let before = assign(0);
    b.work_with(&a, false);
    assert_eq!(
        state(&before),
        ("failed".into(), false, String::new(), None)
    );
    b.work(&a);
    a.work(&b);
    assert_eq!(
        state(&after),
        ("uncertain".into(), true, String::new(), None)
    );
    let receipt = assign(2);
    b.work(&a);
    // Simulate a peer returning an invalid binding and delivered in one frame.
    assert_eq!(
        b.db.write()
            .execute(
                "UPDATE dispatches SET target_session_id=?,delivery='delivered' WHERE message_id=?",
                params![b.session, receipt]
            )
            .unwrap(),
        1
    );
    a.work(&b);
    assert_eq!(
        state(&receipt),
        ("uncertain".into(), true, String::new(), None)
    );
    b.work(&a);
    a.work(&b);
    assert_eq!(state(&receipt).0, "uncertain");
}
