use super::*;
use crate::{
    storage::Db,
    workspace::{task_items, workstream},
};
use rusqlite::TransactionBehavior;
use std::sync::{Arc, Barrier};

struct Fixture {
    db: Db,
    task: String,
    item: String,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("fixture.db")).unwrap();
        for name in ["worker", "peer", "other"] {
            db.write().execute("INSERT INTO sessions(id,title,agent_tool,root_native_session_id,source_kind,source_path)
                VALUES(?1,?1,'codex',?1,'test','test')",[name]).unwrap();
        }
        let task = workstream::create_workstream(&db, "联测", "验收交接", &[])
            .unwrap()
            .id;
        let item = task_items::create(
            &db,
            &task,
            task_items::CreateItem {
                title: "验收".into(),
                description: None,
            },
        )
        .unwrap()
        .id;
        Self {
            db,
            task,
            item,
            root,
        }
    }
    fn act(&self, session: Option<&str>, a: Value) -> Result<Value> {
        self.db
            .tx(|tx| write(tx, &self.task, &a, session, session.is_none()))
    }
    fn read(&self, q: Value) -> Value {
        read(&self.db.read(), &self.task, &q, Some("worker")).unwrap()
    }
    fn current(&self) -> Value {
        self.read(json!({"kind":"overview"}))["items"][0].clone()
    }
}

#[test]
fn explicit_transfer_and_signed_notes_do_not_steal_the_assignment() {
    let f = Fixture::new();
    let item = &f.item;
    let invite = json!({"kind":"invite","item_id":item,"target_id":"worker","executor_id":null,"assignment_version":0});
    assert!(f.act(Some("other"), invite.clone()).is_err());
    f.act(None, invite).unwrap();
    let claim = json!({"kind":"claim","item_id":item,"executor_id":null,"assignment_version":1});
    assert!(f.act(Some("other"), claim.clone()).is_err());
    assert!(f.current()["executor_id"].is_null());
    f.act(Some("worker"), claim).unwrap();
    let handoff = json!({"kind":"handoff","item_id":item,"executor_id":"worker","target_id":"peer",
        "assignment_version":2,"text":"已完成实现，待联测"});
    f.act(Some("worker"), handoff.clone()).unwrap();
    let pending = f.current();
    assert_eq!(pending["executor_name"], "worker");
    assert_eq!(pending["invitee_name"], "peer");
    assert!(pending["claimed_at"].is_string());
    let progress = json!({"kind":"progress","item_id":item,"text":"已通过","next_step":"关闭"});
    assert!(f.act(Some("peer"), progress.clone()).is_err());
    let note = task_items::append_from_session(&f.db, &f.task, item, "帮忙复核", "other").unwrap();
    assert!(task_items::update_from_session(
        &f.db,
        &f.task,
        item,
        note.revision,
        task_items::ItemPatch {
            details: Some(vec![]),
            ..Default::default()
        },
        "worker"
    )
    .is_err());
    let accepted = f
        .act(
            Some("peer"),
            json!({"kind":"claim","item_id":item,"executor_id":"worker","assignment_version":3}),
        )
        .unwrap();
    assert_eq!(accepted["assignment_version"], 4);
    assert!(f.act(None, handoff).is_err());
    assert!(f.act(Some("worker"), progress.clone()).is_err());
    f.act(Some("peer"), progress).unwrap();
    let current = f.current();
    assert_eq!(current["executor_id"], "peer");
    assert_eq!(current["progress"], "已通过");
    assert!(current.get("details").is_none());
    let history =
        f.read(json!({"kind":"history","item_id":item,"before":accepted["activity_id"],"limit":1}));
    assert_eq!(history["has_more"], true);
    assert_eq!(history["activities"][0]["session_id"], "other");
    assert_eq!(history["activities"][0]["data"]["text"], "帮忙复核");
    assert_eq!(
        f.read(json!({"kind":"overview","mine":true}))["items"],
        json!([])
    );
}

#[test]
fn submitting_once_keeps_versions_evidence_and_latest_review_separate() {
    let f = Fixture::new();
    let item = &f.item;
    f.act(
        None,
        json!({"kind":"configure","priority":"high","due_at":"2026-12-30","criteria":"验证两端"}),
    )
    .unwrap();
    f.act(
        Some("worker"),
        json!({"kind":"claim","item_id":item,"assignment_version":0,"executor_id":null}),
    )
    .unwrap();
    f.act(None, json!({"kind":"pin","item_id":item,"pinned":true}))
        .unwrap();
    f.act(
        Some("worker"),
        json!({"kind":"block","item_id":item,"text":"网络异常","next_step":"等待重连"}),
    )
    .unwrap();
    assert_eq!(
        f.read(json!({"kind":"overview","status":"blocked"}))["counts"]["blocked"],
        1
    );
    f.act(Some("worker"), json!({"kind":"resume","item_id":item}))
        .unwrap();
    assert!(f
        .act(None, json!({"kind":"configure","status":"completed"}))
        .is_err());
    let submit =
        |version: &str| json!({"kind":"submit","item_id":item,"version":version,"text":"已交付"});
    let review = |id: &Value, approved: bool| json!({"kind":"review","item_id":item,"submission_id":id,"approved":approved,"text":"已实测"});
    let cursor = f.read(json!({}))["cursor"].clone();
    let mut broken = submit("v1");
    broken["document_id"] = json!("unknown");
    broken["document_version"] = json!(1);
    assert!(f.act(Some("worker"), broken).is_err());
    let one = f.act(Some("worker"), submit("v1")).unwrap();
    let h = f.read(json!({"kind":"history","after":cursor}));
    assert_eq!(h["activities"].as_array().unwrap().len(), 1);
    let id = &one["activity_id"];
    assert!(f.act(Some("worker"), review(id, true)).is_err());
    f.act(None, review(id, false)).unwrap();
    assert_eq!(f.current()["status"], "active");
    let two = f.act(Some("worker"), submit("v2")).unwrap();
    assert!(f.act(None, review(id, true)).is_err());
    let state = f.current();
    assert_eq!(state["submission"]["data"]["version"], "v2");
    assert_eq!(state["review"]["data"]["version"], "v1");
    assert_eq!(state["status"], "review");
    f.act(None, review(&two["activity_id"], true)).unwrap();
    let done = f.current();
    assert_eq!(done["status"], "completed");
    assert_eq!(done["pinned"], false);
    assert_eq!(f.read(json!({}))["status"], "active");
    f.act(None, json!({"kind":"configure","status":"completed"}))
        .unwrap();
    assert_eq!(f.read(json!({}))["status"], "completed");
}

#[test]
fn two_writers_only_one_claim_but_both_notes_are_preserved() {
    let f = Fixture::new();
    let start = Arc::new(Barrier::new(2));
    let workers=["worker","peer"].map(|s|{
        let db=Db::open(&f.root.path().join("fixture.db")).unwrap();
        let task=f.task.clone();
        let item=f.item.clone();
        let ready=start.clone();
        std::thread::spawn(move||{
            ready.wait();
            let claim={
                let mut c=db.write();
                let tx=c.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
                let result=write(&tx,&task,&json!({"kind":"claim","item_id":item,"assignment_version":0,"executor_id":null}),Some(s),false);
                match result {
                    Ok(_)=>{tx.commit().unwrap();true}
                    Err(AppError::Context(ContextUpdateError::ConcurrencyConflict(_)))=>false,
                    Err(e)=>panic!("unexpected error {e}"),
                }
            };
            task_items::append_from_session(&db,&task,&item,s,s).unwrap();
            claim
        })
    });
    assert_eq!(
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .filter(|x| *x)
            .count(),
        1
    );
    assert_eq!(f.current()["assignment_version"], 1);
    let notes = f.read(json!({"kind":"history","item_id":f.item}));
    assert_eq!(
        notes["activities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "note")
            .count(),
        2
    );
}

#[test]
fn pause_and_archive_stop_execution_without_losing_history() {
    let f = Fixture::new();
    let claim = json!({"kind":"claim","item_id":f.item,"assignment_version":0,"executor_id":null});
    f.act(None, json!({"kind":"configure","status":"paused"}))
        .unwrap();
    assert!(f.act(Some("worker"), claim.clone()).is_err());
    let note = task_items::append_from_session(&f.db, &f.task, &f.item, "收尾", "worker").unwrap();
    assert_eq!(note.revision, 2);
    f.act(None, json!({"kind":"configure","status":"active"}))
        .unwrap();
    f.act(Some("worker"), claim).unwrap();
    assert!(f
        .act(
            None,
            json!({"kind":"decision","text":"修改方案","room_id":"foreign","message_seq":1})
        )
        .is_err());
    f.act(None, json!({"kind":"decision","text":"修改方案"}))
        .unwrap();
    let overview = f.read(json!({}));
    workstream::archive_workstream(&f.db, &f.task).unwrap();
    assert!(f
        .act(
            None,
            json!({"kind":"configure","status":"cancelled","text":"关闭"})
        )
        .is_err());
    assert!(task_items::append_note(&f.db, &f.task, &f.item, "迟到").is_err());
    assert!(task_items::delete(&f.db, &f.task, &f.item, 3).is_err());
    workstream::restore_workstream(&f.db, &f.task).unwrap();
    assert_eq!(f.read(json!({}))["items"], overview["items"]);
    assert_eq!(
        f.read(json!({"kind":"history","after":overview["cursor"]}))["activities"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn evidence_and_decisions_reference_only_their_own_task() {
    let f = Fixture::new();
    f.db.write()
        .execute(
            "INSERT INTO collaboration_rooms(id,task_id,selected_members,created_at,updated_at)
      VALUES('room',?1,'[]','now','now')",
            [&f.task],
        )
        .unwrap();
    f.db.write()
        .execute_batch(
            "INSERT INTO collaboration_runs(id,room_id,status,started_at)
      VALUES('run','room','active','now');
      INSERT INTO collaboration_messages(id,room_id,run_id,seq,kind,body,created_at)
      VALUES('msg','room','run',7,'text','only shared in this room','now')",
        )
        .unwrap();
    let decision =
        json!({"kind":"decision","room_id":"room","message_seq":7,"text":"按评审意见调整"});
    let mut wrong = decision.clone();
    wrong["message_seq"] = json!(8);
    assert!(f.act(None, wrong).is_err());
    f.act(None, decision.clone()).unwrap();
    let foreign = workstream::create_workstream(&f.db, "其他任务", "", &[]).unwrap();
    assert!(f
        .db
        .tx(|tx| write(tx, &foreign.id, &decision, None, true))
        .is_err());
    let recent = f.read(json!({"kind":"history","limit":1}));
    assert_eq!(recent["activities"][0]["data"]["message_seq"], 7);
    assert!(!recent.to_string().contains("only shared"));
    f.act(
        Some("worker"),
        json!({"kind":"claim","item_id":f.item,"assignment_version":0,"executor_id":null}),
    )
    .unwrap();
    let docs = [(&f.task, "doc"), (&foreign.id, "foreign")];
    for (id, doc) in docs {
        f.db.write()
            .execute(
                "INSERT INTO task_documents(id,task_id,version) VALUES(?1,?2,1)",
                params![doc, id],
            )
            .unwrap();
        f.db.write().execute("INSERT INTO task_document_versions(task_id,document_id,version,title,body,item_ids,summary,created_at)
          VALUES(?1,?2,1,'证据','ok','[]','结论','now')",params![id,doc]).unwrap();
    }
    let submit = |doc: &str, n: i64| json!({"kind":"submit","item_id":f.item,"text":"请复核","version":"release","document_id":doc,"document_version":n});
    for (doc, version) in [("doc", 2), ("foreign", 1)] {
        assert!(f.act(Some("worker"), submit(doc, version)).is_err());
    }
    f.act(Some("worker"), submit("doc", 1)).unwrap();
    assert_eq!(f.current()["submission"]["data"]["document_version"], 1);
    workstream::archive_workstream(&f.db, &f.task).unwrap();
    workstream::delete_workstream_permanently(&f.db, &f.task).unwrap();
    assert!(f.db.get_workstream(&foreign.id).unwrap().is_some());
    assert!(f.db.get_session("worker").unwrap().is_some());
    assert_eq!(
        f.db.read()
            .query_row(
                "SELECT COUNT(*) FROM task_activities WHERE task_id=?1",
                [&f.task],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn pins_override_blockers_without_reordering_on_notes() {
    let f = Fixture::new();
    let active = task_items::create(
        &f.db,
        &f.task,
        task_items::CreateItem {
            title: "待复核".into(),
            description: None,
        },
    )
    .unwrap();
    for item in [&f.item, &active.id] {
        f.act(None,json!({"kind":"assign","item_id":item,"assignment_version":0,"executor_id":null,"target_id":"worker"})).unwrap();
    }
    f.act(
        Some("worker"),
        json!({"kind":"block","item_id":active.id,"text":"待网络","next_step":"恢复连接"}),
    )
    .unwrap();
    assert_eq!(f.current()["id"], active.id);
    f.act(None, json!({"kind":"pin","item_id":f.item,"pinned":true}))
        .unwrap();
    task_items::append_note(&f.db, &f.task, &active.id, "刚补证据").unwrap();
    assert_eq!(f.current()["id"], f.item);
    assert_eq!(f.read(json!({}))["items"].as_array().unwrap().len(), 2);
    assert!(f
        .act(
            None,
            json!({"kind":"assign","item_id":f.item,"assignment_version":1,"executor_id":"worker"})
        )
        .is_err());
    f.act(
        None,
        json!({"kind":"cancel","item_id":f.item,"text":"不再需要"}),
    )
    .unwrap();
    assert_eq!(f.current()["id"], active.id);
    let cancelled = f.read(json!({"status":"cancelled"}));
    assert_eq!(cancelled["items"][0]["pinned"], false);
}
