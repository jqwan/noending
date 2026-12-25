use super::*;
use crate::{storage::new_id, workspace::task_space};

struct Case {
    _dir: tempfile::TempDir,
    db: Db,
    task: String,
    dispatch: String,
    original: String,
}
impl Case {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("noending.db")).unwrap();
        db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
            VALUES('lead','codex','lead','test','test'),('worker','codex','worker','test','test'),('other','codex','other','test','test')").unwrap();
        db.write()
            .execute_batch(
                "INSERT INTO projects(id,name,created_at,updated_at) VALUES('p','Project','1','1')",
            )
            .unwrap();
        let created = task_space::write(
            &db,
            Some("lead"),
            "task_create",
            &json!({"title":"temporary","project_ids":["p"],"items":[{"title":"implement"}]}),
            &new_id(),
        )
        .unwrap();
        let task = created["id"].as_str().unwrap().to_owned();
        let assigned=task_space::write(&db,Some("lead"),"task_assign",&json!({"task_id":task,"assignments":[{"item_id":created["items"][0]["id"],"session_id":"worker","instruction":"work"}]}),&new_id()).unwrap();
        let item = &assigned["assignments"][0];
        let dispatch = item["dispatch_id"]
            .as_str()
            .expect(&assigned.to_string())
            .to_owned();
        let original = item["message_id"].as_str().unwrap().to_owned();
        Self {
            _dir: dir,
            db,
            task,
            dispatch,
            original,
        }
    }
    fn accept(&self) {
        let d = dispatch::next(&self.db).unwrap().unwrap();
        dispatch::claim(&self.db, &d, false).unwrap();
        dispatch::finish(&self.db, &d.id, "queued", "test").unwrap();
        let batch = crate::mailbox::receive::batch(&self.db, "worker", &new_id()).unwrap();
        assert_eq!(batch["items"][0]["id"], self.original);
    }
    fn detail(&self) -> Value {
        task_space::read(
            &self.db,
            Some("lead"),
            "task_get",
            &json!({"task_id":self.task}),
        )
        .unwrap()
    }
}

#[test]
fn only_accepted_worker_can_overwrite_progress_without_mutating_durable_task_or_mail() {
    let case = Case::new();
    assert!(update(&case.db, "worker", &case.dispatch, "early", "r0").is_err());
    case.accept();
    let before = case.detail();
    let mail = case
        .db
        .mailbox_list("worker", "all", None, 50)
        .unwrap()
        .total;
    let version: i64 = case
        .db
        .read()
        .pragma_query_value(None, "data_version", |r| r.get(0))
        .unwrap();
    assert!(update(&case.db, "other", &case.dispatch, "wrong", "r1").is_err());
    for message in [" ", "line\nbreak", &"x".repeat(501)] {
        assert!(update(&case.db, "worker", &case.dispatch, message, "bad").is_err());
    }
    let first = update(&case.db, "worker", &case.dispatch, "检查中", "r1").unwrap();
    assert_eq!(case.detail()["items"][0]["progress"]["message"], "检查中");
    update(&case.db, "worker", &case.dispatch, "测试中", "r2").unwrap();
    assert_eq!(
        update(&case.db, "worker", &case.dispatch, "检查中", "r1").unwrap(),
        first
    );
    assert!(update(&case.db, "worker", &case.dispatch, "other", "r1").is_err());
    let mut after = case.detail();
    assert_eq!(after["items"][0]["progress"]["message"], "测试中");
    after["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("progress");
    assert_eq!(after, before);
    assert_eq!(
        case.db
            .mailbox_list("worker", "all", None, 50)
            .unwrap()
            .total,
        mail
    );
    assert_eq!(
        case.db
            .read()
            .pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        version
    );
    let independent = Case::new();
    assert!(get_conn(&independent.db.read(), &case.dispatch).is_none());
    case.db
        .write()
        .execute(
            "UPDATE dispatches SET active=0,closure='superseded' WHERE id=?",
            [&case.dispatch],
        )
        .unwrap();
    clear_conn(&case.db.read());
    assert!(get_conn(&case.db.read(), &case.dispatch).is_none());
    assert!(update(&case.db, "worker", &case.dispatch, "late", "r3").is_err());
    assert!(case.detail()["items"][0].get("progress").is_none());
}

#[test]
fn help_keeps_progress_open_but_submission_locks_and_clears_it() {
    use crate::mailbox::Feedback;
    let case = Case::new();
    case.accept();
    update(&case.db, "worker", &case.dispatch, "checking", "r1").unwrap();
    case.db
        .reply_feedback(
            "worker",
            &case.original,
            "need context",
            Some(Feedback::Blocked),
        )
        .unwrap();
    update(&case.db, "worker", &case.dispatch, "continuing", "r2").unwrap();
    assert_eq!(
        case.detail()["items"][0]["progress"]["message"],
        "continuing"
    );
    case.db
        .reply_feedback(
            "worker",
            &case.original,
            "ready for review",
            Some(Feedback::Review),
        )
        .unwrap();
    assert!(get_conn(&case.db.read(), &case.dispatch).is_none());
    let error = update(&case.db, "worker", &case.dispatch, "late", "r3").unwrap_err();
    assert!(error.to_string().contains("invalid_state"));
    assert!(case.detail()["items"][0].get("progress").is_none());
}

#[test]
fn wire_capability_is_optional_and_progress_never_enters_snapshot_or_activity() {
    let case = Case::new();
    let link = new_id();
    let old = serde_json::to_value(
        linked_tasks::export(&case.db, &link, "auto.subject.append.", true, "").unwrap(),
    )
    .unwrap();
    let modern = serde_json::to_value(
        linked_tasks::export(&case.db, &link, "auto.subject.append.progress1.", true, "").unwrap(),
    )
    .unwrap();
    assert!(old.get("transient_progress").is_none());
    assert_eq!(modern["transient_progress"], json!({}));
    assert_eq!(old["revision"], modern["revision"]);
    assert_eq!(old["snapshot"], modern["snapshot"]);
    // A new receiver accepts the exact old wire shape.
    let parsed = serde_json::from_value::<linked_tasks::Update>(old).unwrap();
    assert!(!linked_tasks::accept(&case.db, "grant", &link, "peer", parsed).unwrap());
    let revision = modern["revision"].as_str().unwrap();
    let unchanged = serde_json::to_value(
        linked_tasks::export(
            &case.db,
            &link,
            &format!("auto.subject.append.progress1.{revision}"),
            true,
            "",
        )
        .unwrap(),
    )
    .unwrap();
    assert!(unchanged["snapshot"].is_null());
    assert_eq!(unchanged["transient_progress"], json!({}));
    assert!(!linked_tasks::accept(
        &case.db,
        "grant",
        &link,
        "peer",
        serde_json::from_value(unchanged).unwrap()
    )
    .unwrap());
    let cached: String = case
        .db
        .read()
        .query_row(
            "SELECT directory FROM task_peer_cache WHERE link=?",
            [&link],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!cached.contains("transient_progress"));
}

#[test]
fn remote_progress_is_volatile_scoped_to_current_round_and_cleared_by_withdrawal() {
    let case = Case::new();
    case.accept();
    let link = new_id();
    let remote = new_id();
    let target = format!("peer:{link}:{remote}");
    case.db
        .write()
        .execute(
            "UPDATE dispatches SET target_session_id=?2,project_id=?3 WHERE id=?1",
            params![case.dispatch, target, format!("peer:{link}:")],
        )
        .unwrap();
    let note = RemoteProgress {
        session: remote,
        round: 1,
        progress: Progress {
            message: "remote working".into(),
            updated_at: now(),
        },
    };
    let packet = BTreeMap::from([(case.original.clone(), note.clone())]);
    let mut wire = serde_json::to_value(
        linked_tasks::export(&case.db, &link, "auto.subject.append.progress1.", true, "").unwrap(),
    )
    .unwrap();
    wire["transient_progress"] = serde_json::to_value(&packet).unwrap();
    assert!(!linked_tasks::accept(
        &case.db,
        "grant",
        &link,
        "peer",
        serde_json::from_value(wire).unwrap()
    )
    .unwrap());
    assert_eq!(
        case.detail()["items"][0]["progress"]["message"],
        "remote working"
    );
    let cached: String = case
        .db
        .read()
        .query_row(
            "SELECT directory FROM task_peer_cache WHERE link=?",
            [&link],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!cached.contains("remote working"));
    let other_link = new_id();
    accept_conn(&case.db.read(), &other_link, packet.clone()).unwrap();
    assert_eq!(
        case.detail()["items"][0]["progress"]["message"],
        "remote working"
    );
    let mut wrong = note.clone();
    wrong.round = 2;
    accept_conn(
        &case.db.read(),
        &link,
        BTreeMap::from([(case.original.clone(), wrong)]),
    )
    .unwrap();
    assert!(case.detail()["items"][0].get("progress").is_none());
    accept_conn(&case.db.read(), &link, packet).unwrap();
    forget_link(&case.db.read(), &link);
    assert!(case.detail()["items"][0].get("progress").is_none());
}
