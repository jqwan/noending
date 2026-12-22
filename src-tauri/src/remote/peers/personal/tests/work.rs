use super::*;
use crate::workspace::{dispatch, linked_tasks, task_space};
use rusqlite::params;

impl Site {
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
                &format!("w1:auto.{revision}:"),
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
    fn reply(&self, id: &str, body: &str) {
        crate::mailbox::reply_as(
            &self.db,
            &self.home,
            &self.session,
            crate::mailbox::Reply {
                message_id: id.into(),
                message: body.into(),
            },
            Some(&new_id()),
            || {},
        )
        .unwrap();
    }
}

#[test]
fn personal_dispatch_requires_link_and_exact_reply_then_rework_is_one_new_silent_order() {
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
        json!({"title":"owner","items":[{"title":"check","description":"verify-build"}]}),
    );
    let task = &created["id"];
    let item = &created["items"][0]["id"];
    let args = json!({"task_id":task,"project_id":p["id"]});
    assert!(read("task_targets", args.clone()).is_err());
    let target = a.routes()["contacts"][0]["address"].clone();
    let batch = json!({"task_id":task,"assignments":[{"item_id":item,"session_id":target}]});
    assert!(a.change("task_assign", batch.clone())["assignments"][0]["error"].is_string());
    a.change(
        "task_update",
        json!({"task_id":task,"version":1,"project_ids":[local,p["id"]]}),
    );
    let targets = read("task_targets", args.clone()).unwrap();
    assert_eq!(targets["items"][0]["session_id"], target);
    assert_eq!(targets["paths"], json!([]));
    a.change(
        "document_save",
        json!({"task_id":task,"title":"brief","body":"approved scope","item_ids":[item]}),
    );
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
    dispatch::claim(&b.db, &d, false).unwrap();
    dispatch::finish(&b.db, &d.id, "queued", "native").unwrap();
    let letter =
        crate::mailbox::read_with_context(&b.db, &b.home, &b.session, &d.message_id).unwrap();
    assert_eq!(letter["sender_authority"]["actionable"], true);
    assert_eq!(letter["sender_authority"]["message_kind"], "instruction");
    assert!(letter["body"].as_str().unwrap().contains("approved scope"));
    assert!(b.db.mailbox_arrivals(0).unwrap().is_empty());
    a.work(&b);
    let accepted = read("task_get", json!({"task_id":task})).unwrap();
    assert_eq!(accepted["items"][0]["status"], "active");
    assert_eq!(accepted["counts"]["active"], 1);
    b.reply(&d.message_id, "first");
    a.work(&b);
    a.work(&b);
    let feedback = a.read();
    assert_eq!(feedback["sender_authority"]["message_kind"], "feedback");
    assert_eq!(feedback["body"], "first");
    assert_eq!(a.db.mailbox_unread(&a.session).unwrap(), 1);
    let review = |id: &Value, approved: bool| {
        a.change("task_review",json!({"task_id":task,"item_id":item,"reply_id":id,"approved":approved,"text":"check again"}))
    };
    let second = review(&feedback["id"], false);
    assert_eq!(second["assignment"]["round"], 2);
    b.work(&a);
    b.work(&a);
    assert_eq!(dispatch::pending(&b.db).unwrap().len(), 1);
    assert!(!dispatch::actionable(&b.db.read(), &b.session, &d.message_id).unwrap());
    let next = dispatch::next(&b.db).unwrap().unwrap();
    assert_ne!(next.message_id, d.message_id);
    dispatch::claim(&b.db, &next, false).unwrap();
    dispatch::finish(&b.db, &next.id, "delivered", "native").unwrap();
    assert!(b.db.mailbox_arrivals(0).unwrap().is_empty());
    assert!(b.read()["body"].as_str().unwrap().contains("check again"));
    a.work(&b);
    assert_eq!(
        read("task_get", json!({"task_id":task})).unwrap()["dispatches"][1]["delivery"],
        "delivered"
    );
    b.reply(&next.message_id, "verified");
    a.work(&b);
    let feedback = a.read();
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
fn changed_binding_rejects_personal_work_and_an_ordinary_letter_has_no_authority() {
    let a = Site::new("a");
    let b = Site::new("b");
    a.project("git@example.org:alice/demo");
    b.project("git@example.org:bob/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let p = linked_tasks::projects(&a.db.read()).unwrap().pop().unwrap();
    assert_eq!(p["matching_project_ids"], json!([]));
    let task = a.change(
        "task_create",
        json!({"title":"t","project_ids":[p["id"]],"items":[{"title":"verify"}]}),
    );
    let address = a.routes()["contacts"][0]["address"]
        .as_str()
        .unwrap()
        .to_owned();
    let batch = json!({"task_id":task["id"],"assignments":[{"item_id":task["items"][0]["id"],"session_id":address}]});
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
        "【NoEnding 工作指令】",
        false,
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
fn project_dispatch_resolves_on_receiver_and_first_frame_can_include_feedback() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    a.project("https://example.org/demo");
    b.project("https://example.org/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change(
        "task_create",
        json!({"title":"work","items":[{"title":"check"}],"project_ids":[remote]}),
    );
    let req = json!({"task_id":task["id"],"assignments":[{"item_id":task["items"][0]["id"],"project_id":remote,"tool":"codex"}]});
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
    dispatch::claim(&b.db, &d, false).unwrap();
    dispatch::finish(&b.db, &d.id, "delivered", "mock").unwrap();
    assert!(b.db.mailbox_arrivals(0).unwrap().is_empty());
    assert_eq!(b.read()["sender_authority"]["actionable"], true);
    // Acceptance and the result can arrive together on the very first exchange.
    b.reply(mid, "【送验】done");
    a.work(&b);
    a.work(&b);
    let result = info();
    assert_eq!(
        result["target_session_id"],
        a.routes()["contacts"][0]["address"]
    );
    assert!(result["accepted_at"].is_string(), "{result}");
    assert_eq!(result["feedback"], "replied");
    let reply = a.read();
    assert_eq!(reply["body"], "【送验】done");
    assert_eq!(detail()["items"][0]["status"], "review");
    assert_eq!(detail()["counts"]["review"], 1);
    assert!(!detail().to_string().contains("【送验】done"));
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
fn automatic_dispatch_reuses_remote_session_only_after_approval_sync() {
    let lead = Site::new("lead");
    let worker = Site::new("worker");
    lead.project("https://example.org/demo");
    worker.project("https://example.org/demo");
    lead.work(&worker);
    worker.work(&lead);
    lead.work(&worker);
    let remote = linked_tasks::projects(&lead.db.read()).unwrap()[0]["id"].clone();
    let task = lead.change(
        "task_create",
        json!({"title":"work","project_ids":[remote],"items":[{"title":"first"},{"title":"next"}]}),
    );
    let assign = |item: &Value| {
        let batch = lead.change(
            "task_assign",
            json!({"task_id":task["id"],"assignments":[{"item_id":item,"project_id":remote}]}),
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
    assert_eq!(worker.read()["sender_authority"]["actionable"], true);
    worker.reply(&mid, "【送验】done");
    lead.work(&worker);
    let reply = lead.read();
    assert_eq!(reply["body"], "【送验】done");

    // The owner can temporarily stop advertising an order before review.
    // This also reproduces the old receiver's inactive, ended, unverified row.
    lead.db.write().execute("INSERT OR REPLACE INTO settings(key,value) VALUES('plugins.noending.codex','disabled')",[]).unwrap();
    worker.work(&lead);
    let status = || {
        worker
            .db
            .read()
            .query_row(
                "SELECT active,feedback,verified_stop!='' FROM dispatches WHERE message_id=?",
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
            "approved":true, "text":"verified"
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

#[test]
fn exclusions_require_peer_support_and_filter_on_the_receiving_workspace() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    a.project("https://example.org/demo");
    let project = b.project("https://example.org/demo");
    let alternate = new_id();
    b.db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
        VALUES(?1,'codex',?1,'test','/alternate',?2)",params![alternate,project]).unwrap();
    a.work(&b);
    b.work(&a);
    a.work_with(&b, false);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let task = a.change(
        "task_create",
        json!({"title":"Review","items":[{"title":"check"}],"project_ids":[remote]}),
    );
    let peer = remote.as_str().unwrap().rsplit_once(':').unwrap().0;
    let excluded = format!("{peer}:{}", b.session);
    let assign = |id: &str| {
        a.change(
            "task_assign",
            json!({"task_id":task["id"],"assignments":[{
                "item_id":task["items"][0]["id"],"project_id":remote,"exclude_session_ids":[id]
            }]}),
        )["assignments"][0]
            .clone()
    };
    assert!(assign(&excluded)["error"]
        .as_str()
        .unwrap()
        .contains("unsupported_target"));
    a.work(&b);
    for wrong in [
        b.session.clone(),
        format!("peer:{}:{}", new_id(), b.session),
    ] {
        assert!(assign(&wrong)["error"]
            .as_str()
            .unwrap()
            .contains("invalid_arguments"));
    }
    let sent = assign(&excluded);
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
        detail["dispatches"][0]["target_session_id"],
        format!("{peer}:{alternate}")
    );
}

#[test]
fn constrained_orders_fail_closed_on_peer_downgrade_or_conflicting_receipts() {
    let a = Site::new("lead");
    let b = Site::new("worker");
    a.project("https://example.org/demo");
    b.project("https://example.org/demo");
    a.work(&b);
    b.work(&a);
    a.work(&b);
    let remote = linked_tasks::projects(&a.db.read()).unwrap()[0]["id"].clone();
    let excluded = format!(
        "{}:{}",
        remote.as_str().unwrap().rsplit_once(':').unwrap().0,
        b.session
    );
    let task = a.change("task_create",json!({"title":"work","items":[{"title":"before"},{"title":"after"},{"title":"receipt"}],"project_ids":[remote]}));
    let assign = |i: usize| {
        a.change("task_assign",json!({"task_id":task["id"],"assignments":[{
        "item_id":task["items"][i]["id"],"project_id":remote,"exclude_session_ids":[excluded]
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
