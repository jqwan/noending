use super::*;
use crate::{
    platform::file_lock,
    storage::{now, session_lifecycle::archive_session_conn},
};
use std::io::Write;

fn append(path: &Path, row: serde_json::Value) {
    let mut file = File::options().append(true).open(path).unwrap();
    writeln!(file, "{row}").unwrap();
}

fn event(kind: &str, turn: &str) -> serde_json::Value {
    serde_json::json!({"type":"event_msg","payload":{"type":kind,"turn_id":turn}})
}

fn locked_writer(tool: &Path, id: &str) -> (Writer, File) {
    let dir = tool.join("thread-writer-locks");
    fs::create_dir_all(&dir).unwrap();
    let lock = file_lock::exclusive(&dir.join(format!("{id}.lock"))).unwrap();
    (Writer::detect(tool, id).unwrap().unwrap(), lock)
}

#[test]
fn busy_defers_until_matching_end_and_only_eligible_arrivals_queue() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let tool = root.join("tool home");
    let (_home, db, session, id, source) = tests::fixture(&root);
    let (writer, _lock) = locked_writer(&tool, &id);
    let log = tool.join("arguments");
    let mail = db.mailbox_send(&session, None, "private").unwrap();
    let deliver = || {
        writer
            .remind_when_idle(&db, &session, || {
                db.mailbox_read(&session, &mail.id)
                    .unwrap()
                    .read_at
                    .is_none()
            })
            .unwrap()
    };

    append(&source, event("task_started", "first"));
    append(
        &source,
        serde_json::json!({"type":"response_item","payload":{
            "type":"message","role":"assistant","content": [event("task_complete", "first")]
        }}),
    );
    assert!(!deliver());
    append(
        &source,
        serde_json::json!({"type":"event_msg","payload":{"type":"task_complete"}}),
    );
    assert!(!deliver());
    append(&source, event("task_complete", "old"));
    assert!(!deliver());
    db.mailbox_mark(&session, &mail.id, mail.revision, true)
        .unwrap();
    db.mailbox_send(&session, None, "unrelated private body")
        .unwrap();
    append(&source, event("task_complete", "first"));
    assert!(deliver());
    assert!(!log.exists());

    // Another turn can start even during the final eligibility check.
    assert!(!writer
        .remind_when_idle(&db, &session, || {
            append(&source, event("task_started", "second"));
            true
        })
        .unwrap());
    assert!(!log.exists());
    append(&source, event("turn_aborted", "second"));
    assert!(writer.remind_when_idle(&db, &session, || true).unwrap());
    let notice = if cfg!(windows) {
        "notice"
    } else {
        "【来信提醒】"
    };
    assert_eq!(
        fs::read_to_string(&log)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["queue", "--thread", &id, "--message", notice]
    );
    assert_eq!(db.mailbox_unread(&session).unwrap(), 1);
    append(&source, event("task_started", "third"));
    assert!(!writer.remind_when_idle(&db, &session, || true).unwrap());
    // An explicit manual request retains the original queue behavior.
    writer.remind(&db, &session, || true).unwrap();
    assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 10);
    append(&source, event("task_complete", "third"));
    fs::write(tool.join("reject"), "").unwrap();
    assert!(writer.remind_when_idle(&db, &session, || true).is_err());
    assert_eq!(fs::read_to_string(log).unwrap().lines().count(), 15);
}

#[test]
fn legacy_fallback_requires_a_live_writer_and_current_unarchived_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let tool = root.join("tool home");
    let (_home, db, session, id, source) = tests::fixture(&root);
    let (writer, lock) = locked_writer(&tool, &id);
    let log = tool.join("arguments");
    // A verified header with no lifecycle records still supports older writers.
    assert!(writer.remind_when_idle(&db, &session, || true).unwrap());
    assert!(!writer
        .remind_when_idle(&db, &session, || {
            drop(lock);
            true
        })
        .unwrap());
    let (writer, _lock) = locked_writer(&tool, &id);
    let header = fs::read(&source).unwrap();
    let other =
        serde_json::json!({"type":"session_meta","payload":{"id":Uuid::new_v4(),"cwd":root}});
    fs::write(&source, format!("{other}\n")).unwrap();
    assert!(writer.remind_when_idle(&db, &session, || true).is_err());
    fs::write(&source, header).unwrap();
    assert!(writer
        .remind_when_idle(&db, &session, || {
            assert!(archive_session_conn(&db.write(), &session, &now()).unwrap());
            true
        })
        .is_err());
    assert_eq!(fs::read_to_string(log).unwrap().lines().count(), 5);
}

#[test]
fn partial_or_truncated_evidence_defers_until_a_complete_boundary() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("tail.jsonl");
    let allowed = || can_queue(&StableFile::open(&path).unwrap(), false).unwrap();
    let done = event("task_complete", "previous");
    fs::write(&path, format!("{done}\n{{")).unwrap();
    assert!(!allowed());
    fs::write(&path, format!("{done}\n{{bad}}\n")).unwrap();
    assert!(!allowed());
    let start = event("task_started", "long");
    let tool =
        serde_json::json!({"type":"response_item","payload":{"output":"x".repeat(1024 * 1024)}});
    fs::write(&path, format!("{start}\n{tool}\n")).unwrap();
    assert!(!allowed());
    append(
        &path,
        serde_json::json!({"type":"event_msg","payload":{"type":"task_aborted"}}),
    );
    assert!(allowed());

    for (last, expected) in [(start, false), (done, true)] {
        let bytes = zstd::stream::encode_all(format!("{last}\n").as_bytes(), 1).unwrap();
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            can_queue(&StableFile::open(&path).unwrap(), true).unwrap(),
            expected
        );
    }
}

#[test]
fn legacy_start_requires_a_legacy_end() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("mixed.jsonl");
    let allowed = || can_queue(&StableFile::open(&path).unwrap(), false).unwrap();
    File::create(&path).unwrap();
    append(
        &path,
        serde_json::json!({"type":"event_msg","payload":{"type":"task_started"}}),
    );
    append(&path, event("task_complete", "previous"));
    assert!(!allowed());
    append(
        &path,
        serde_json::json!({"type":"event_msg","payload":{"type":"task_complete"}}),
    );
    assert!(allowed());
}
