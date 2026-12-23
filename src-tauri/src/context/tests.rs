use super::interactive::{read, session_context, submit, Mode};
use super::summary::Submission;
use super::*;
use crate::domain::{AgentTool, ParsedSessionMessage, SessionMessageRole, SourceCursorUpdate};
use crate::workspace::home::NoEndingHome;
use serde_json::{json, Value};
use std::path::PathBuf;

pub(super) fn context(
    db: &Db,
    home: &NoEndingHome,
    kind: &str,
    id: &str,
    mode: Mode,
) -> crate::cli::CliResult<Value> {
    let access = crate::cli::access::Access::load(db, home, id)?;
    session_context(db, home, kind, id, mode, &access)
}

pub(super) struct ServiceFixture {
    db: Option<Db>,
    root: PathBuf,
}

impl ServiceFixture {
    pub(super) fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "noending-context-service-{}",
            crate::storage::new_id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open(&root.join("db.sqlite")).unwrap();
        Self { db: Some(db), root }
    }

    pub(super) fn db(&self) -> &Db {
        self.db.as_ref().unwrap()
    }

    pub(super) fn home(&self) -> NoEndingHome {
        NoEndingHome::new(self.root.join("home").to_str().unwrap(), None).unwrap()
    }

    pub(super) fn add_session(&self, message_count: usize, message_size: usize) -> String {
        let db = self.db();
        let root_id = format!("context-service-root-{}", crate::storage::new_id());
        let session_id = db
            .upsert_logical_session(
                AgentTool::Codex,
                &root_id,
                None,
                Some("Context service fixture"),
                None,
                None,
                None,
                None,
                None,
                "context_service_test",
                "/tmp/context-service-fixture",
                &serde_json::json!({}),
            )
            .unwrap()
            .0;
        let content = "x".repeat(message_size);
        let messages: Vec<ParsedSessionMessage> = (0..message_count)
            .map(|i| ParsedSessionMessage {
                source_message_id: Some(format!("source-{i}")),
                ts: None,
                role: SessionMessageRole::User,
                content: content.clone(),
            })
            .collect();
        db.commit_ingest(
            &session_id,
            &messages,
            &SourceCursorUpdate {
                file_identity: "context-service-fixture".into(),
                generation: 0,
                byte_offset: 10_000,
                last_seen_size: 10_000,
                mtime: None,
                start_byte_offset: 0,
                prefix_hash: String::new(),
            },
        )
        .unwrap();
        session_id
    }
}

impl Drop for ServiceFixture {
    fn drop(&mut self) {
        drop(self.db.take());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub(super) fn append(f: &ServiceFixture, id: &str, text: &str, rewrite: bool) {
    let old = f.db().get_session(id).unwrap().unwrap().source_cursor();
    f.db()
        .commit_ingest(
            id,
            &[ParsedSessionMessage {
                source_message_id: Some(crate::storage::new_id()),
                ts: None,
                role: SessionMessageRole::Assistant,
                content: text.into(),
            }],
            &SourceCursorUpdate {
                file_identity: old.source_file_identity,
                generation: old.generation + i64::from(rewrite),
                start_byte_offset: if rewrite { 0 } else { old.byte_offset },
                byte_offset: old.byte_offset + 100,
                last_seen_size: old.byte_offset + 100,
                mtime: None,
                prefix_hash: String::new(),
            },
        )
        .unwrap();
}
pub(super) fn seed(f: &ServiceFixture, id: &str, body: &str) {
    let (generation, latest) = f.db().get_session_ingest_state(id).unwrap();
    f.db()
        .tx(|tx| {
            commit_session_context_conn(
                tx,
                id,
                &SessionContextFields {
                    summary: crate::domain::Summary::single(body),
                },
                0,
                generation,
                latest,
            )
        })
        .unwrap();
}

#[test]
fn summary_reply_contract_rejects_unknown_duplicate_and_inconsistent_fields() {
    for invalid in [
        r#"{"status":"completed","extra":true}"#,
        r#"{"status":"completed","status":"failed","error":"x"}"#,
        r#"{"status":"skipped","reason":"other"}"#,
        r#"{"status":"failed","error":" "}"#,
        r#"```json
{"status":"completed"}
```"#,
    ] {
        assert!(summary::parse_session_reply(invalid).is_err(), "{invalid}");
    }
}

pub(super) fn read_all(f: &ServiceFixture, context: &Value) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut cursor = 0;
    loop {
        let page = read(
            f.db(),
            &f.home(),
            context["context_id"].as_str().unwrap(),
            context["inputs"][0]["name"].as_str().unwrap(),
            cursor,
            8,
            None,
        )
        .unwrap();
        rows.extend(
            page["records"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["record"].clone()),
        );
        match page["next_cursor"].as_u64() {
            Some(next) => cursor = next as usize,
            None => break,
        }
    }
    assert_eq!(context["inputs"][0]["record_count"], rows.len());
    assert_eq!(rows.last().unwrap()["marker"], "END_OF_SESSION_INPUT");
    rows
}

fn save_summary(f: &ServiceFixture, c: &Value, value: Value) -> crate::cli::CliResult<Value> {
    submit(
        f.db(),
        &f.home(),
        c["context_id"].as_str().unwrap(),
        Submission {
            reply: json!({"status":"completed"}),
            results: [(c["result_key"].as_str().unwrap().to_owned(), value)].into(),
        },
    )
}

#[test]
fn session_pages_preserve_unicode_timestamps_and_long_summaries_across_rewrites() {
    let f = ServiceFixture::new();
    let home = f.home();
    let db = f.db();
    let id = f.add_session(50, 6000);
    let open = |mode| context(db, &home, "session", &id, mode).unwrap();
    let unicode = format!("{}{}", "甲".repeat(2000), "乙".repeat(2000));
    db.write()
        .execute(
            "UPDATE sessions SET cwd=?1, started_at='2026-09-01T00:00:00Z' WHERE id=?2",
            rusqlite::params!["/workspace/项目 with spaces", id],
        )
        .unwrap();
    db.write().execute(
        "UPDATE message_facts SET content=?1,ts='2026-10-01T00:00:00Z' WHERE session_key=(SELECT session_key FROM sessions WHERE id=?2) AND sequence=50",
        rusqlite::params![unicode, id],
    ).unwrap();
    let c = open(Mode::Update);
    let search = read(
        db,
        &home,
        c["context_id"].as_str().unwrap(),
        &format!("session-{id}.jsonl"),
        0,
        8,
        Some("甲乙"),
    )
    .unwrap();
    assert_eq!(search["records"][0]["record"]["content"], "甲".repeat(2000));
    assert_eq!(search["records"][1]["record"]["content"], "乙".repeat(2000));
    let input = read_all(&f, &c);
    assert_eq!(input[0]["message_count"], 50);
    assert_eq!(input[0]["current_summary"], Value::Null);
    assert_eq!(input[0]["working_directory"], "/workspace/项目 with spaces");
    assert_eq!(input[0]["started_at"], "2026-09-01T00:00:00Z");
    assert_eq!(input[0]["last_message_at"], "2026-10-01T00:00:00Z");
    assert_eq!(input[0]["summary_through_at"], Value::Null);
    let ascii = "x".repeat(6000);
    for seq in 1..=50 {
        let text: String = input
            .iter()
            .filter(|r| r["sequence"] == seq)
            .map(|r| r["content"].as_str().unwrap())
            .collect();
        assert_eq!(&text, if seq == 50 { &unicode } else { &ascii });
    }

    let long = "结论".repeat(2000);
    let result =
        |title: &str| json!({"summary":{"items":[{"title":title,"description":"","details":[]}]}});
    save_summary(&f, &c, result(&long)).unwrap();
    append(&f, &id, "验证完成", false);
    let update = open(Mode::Update);
    let input = read_all(&f, &update);
    assert_eq!(input[0]["current_summary"]["items"][0]["title"], long);
    assert_eq!(input[0]["from_sequence"], 51);
    assert_eq!(input[0]["message_count"], 1);
    assert_eq!(input[0]["summary_through_at"], "2026-10-01T00:00:00Z");
    assert_eq!(input[0]["last_message_at"], Value::Null);
    save_summary(&f, &update, result("验证完成")).unwrap();
    assert!(!session_context_view(db, &id).unwrap().pending);

    let regenerate = open(Mode::Regenerate);
    let input = read_all(&f, &regenerate);
    assert_eq!(input[0]["current_summary"], Value::Null);
    assert_eq!(input[0]["message_count"], 51);
    assert_eq!(input[0]["summary_through_at"], Value::Null);
    save_summary(&f, &regenerate, result("重新整理")).unwrap();
    append(&f, &id, "改写后的对话", true);
    let old = session_context_view(db, &id).unwrap();
    assert_eq!(old.revision, 3);
    assert_eq!(old.fields.unwrap().summary.items[0].title, "重新整理");
    let rewrite = open(Mode::Update);
    let input = read_all(&f, &rewrite);
    assert_eq!(input[0]["current_summary"], Value::Null);
    assert_eq!(input[0]["from_sequence"], 1);
    assert_eq!(input[0]["message_count"], 1);
    assert_eq!(input[1]["content"], "改写后的对话");
    save_summary(&f, &rewrite, result("仅根据当前对话生成的新摘要")).unwrap();
    let view = session_context_view(db, &id).unwrap();
    assert_eq!(view.revision, 4);
    assert_eq!(
        view.fields.unwrap().summary.items[0].title,
        "仅根据当前对话生成的新摘要"
    );
    assert!(!view.pending);
}

#[test]
fn skipping_pending_material_preserves_the_summary_and_advances_coverage_once() {
    let f = ServiceFixture::new();
    let db = f.db();
    let home = f.home();
    let id = f.add_session(1, 10);
    seed(&f, &id, "有效旧摘要");
    let previous = db.get_session_context(&id).unwrap().unwrap().fields;
    append(&f, &id, "谢谢", false);
    let skip = || {
        let c = context(db, &home, "session", &id, Mode::Update).unwrap();
        read_all(&f, &c);
        submit(
            db,
            &home,
            c["context_id"].as_str().unwrap(),
            Submission {
                reply: json!({"status":"skipped","reason":"no_summary_content"}),
                results: Default::default(),
            },
        )
        .unwrap()
    };
    assert_eq!(skip()["status"], "skipped");
    assert_eq!(skip()["status"], "no_change");
    let view = session_context_view(db, &id).unwrap();
    assert_eq!(view.revision, 2);
    assert_eq!(view.processed_through_seq, 2);
    assert_eq!(view.fields.unwrap(), previous);
    assert!(!view.pending);

    db.commit_ingest(
        &id,
        &[],
        &SourceCursorUpdate {
            file_identity: "empty-rewrite".into(),
            generation: 1,
            byte_offset: 0,
            last_seen_size: 0,
            mtime: None,
            start_byte_offset: 0,
            prefix_hash: String::new(),
        },
    )
    .unwrap();
    assert!(session_context_view(db, &id).unwrap().pending);
    assert_eq!(skip()["status"], "skipped");
    let rewritten = session_context_view(db, &id).unwrap();
    assert_eq!(rewritten.revision, 3);
    assert_eq!(rewritten.processed_through_seq, 0);
    assert_eq!(rewritten.fields.unwrap(), previous);
    assert!(!rewritten.pending);
}

#[test]
fn invalid_submissions_preserve_the_previous_revision_until_a_valid_merge() {
    let f = ServiceFixture::new();
    let db = f.db();
    let id = f.add_session(2, 10);
    let open = || context(db, &f.home(), "session", &id, Mode::Update).unwrap();
    let first = open();
    read_all(&f, &first);
    save_summary(
        &f,
        &first,
        json!({"summary":{"items":[
            {"title":"旧方案","description":"待验证","details":["保留目录","还有重复内容"]},
            {"title":"相关事项","description":"补充背景","details":["重复内容"]}
        ]}}),
    )
    .unwrap();
    append(&f, &id, "合并两项，调整结论并删去重复细则", false);
    let update = open();
    let input = read_all(&f, &update);
    let items = &input[0]["current_summary"]["items"];
    assert_eq!(items[0]["title"], "旧方案");
    assert_eq!(items[1]["title"], "相关事项");
    assert_eq!(input[0]["message_count"], 1);
    for invalid in [
        json!({"summary":{"items":[{"title":" ","description":"","details":[]}]}}),
        json!({"summary":{"items":items},"revision":10}),
        json!({"summary":{"items":[{"id":"unknown-item","title":"事项","description":"","details":[]}]}}),
    ] {
        assert_eq!(
            save_summary(&f, &update, invalid).unwrap_err().code,
            "invalid_result"
        );
    }
    let before = session_context_view(db, &id).unwrap();
    assert_eq!(before.revision, 1);
    assert_eq!(before.processed_through_seq, 2);
    assert_eq!(json!(before.fields.unwrap().summary.items), *items);
    assert!(before.pending);

    let merged = json!({"items":[{"id":items[0]["id"],"title":"最终方案","description":"已确认合并","details":["保留目录并统一说明"]}]});
    save_summary(&f, &update, json!({"summary":merged})).unwrap();
    let view = session_context_view(db, &id).unwrap();
    assert_eq!(json!(view.fields.unwrap().summary), merged);
    assert_eq!(view.revision, 2);
    assert_eq!(view.processed_through_seq, 3);
    assert!(!view.pending);
}
