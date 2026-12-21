use super::*;
use crate::domain::{AgentTool, ParsedSessionMessage, SessionMessageRole, SourceCursorUpdate};
use crate::workspace::home::NoEndingHome;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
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

fn records(path: &Path) -> Vec<Value> {
    tools::read_input(path)
}
fn result_value(title: &str) -> Value {
    json!({"summary":{"items":[{"title":title,"description":"","details":[]}]}})
}

pub(super) fn submit_result(
    dir: &Path,
    kind: &str,
    id: &str,
    body: Value,
) -> crate::cli::CliResult<Value> {
    submit_reply(
        dir,
        json!({"status":"completed"}),
        json!({format!("{kind}-{id}"):body}),
    )
}

pub(super) fn submit_reply(
    dir: &Path,
    reply: Value,
    results: Value,
) -> crate::cli::CliResult<Value> {
    tools::request(
        dir,
        json!({"action":"submit","submission":{"reply":reply,"results":results}}),
    )
}

fn result(dir: &Path, kind: &str, id: &str, title: &str) {
    records(&dir.join(format!("{kind}-{id}.jsonl")));
    submit_result(dir, kind, id, result_value(title)).unwrap();
}

fn summary_at(db: &Db, kind: &str, id: &str) -> (i64, crate::domain::Summary) {
    match kind {
        "session" => {
            let view = session_context_view(db, id).unwrap();
            (view.revision, view.fields.unwrap().summary)
        }
        "task" => {
            let view = workstream_context_view(db, id).unwrap();
            (view.context_revision, view.summary.unwrap())
        }
        _ => unreachable!(),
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
fn code<T: std::fmt::Debug>(result: Result<T>) -> String {
    match result.unwrap_err() {
        AppError::ContextUpdateFailed(error) => error.code,
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn session_full_input_increment_regeneration_and_long_summary() {
    let f = ServiceFixture::new();
    let home = f.home();
    let id = f.add_session(50, 6000);
    extractor::ExtractionSettings {
        tool: "codex".into(),
        runtime: crate::agent_runtime::AgentRuntimeOverrides {
            model: Some("extraction-model".into()),
            effort: Some("high".into()),
            provider: None,
        },
    }
    .save(f.db())
    .unwrap();
    crate::agent_runtime::set_runtime_overrides(
        f.db(),
        AgentTool::Codex,
        &crate::agent_runtime::AgentRuntimeOverrides {
            model: Some("unrelated-global-model".into()),
            effort: Some("low".into()),
            provider: None,
        },
    )
    .unwrap();
    f.db()
        .write()
        .execute(
            "UPDATE sessions SET cwd=?1, started_at='2026-09-01T00:00:00Z' WHERE id=?2",
            rusqlite::params!["/workspace/项目 with spaces", id],
        )
        .unwrap();
    f.db()
        .write()
        .execute(
            "UPDATE session_messages SET ts='2026-10-01T00:00:00Z' WHERE session_id=?1 AND sequence=50",
            [&id],
        )
        .unwrap();
    let long = "**结论**：".repeat(500);
    let mut calls = 0;
    let mut invocation = PathBuf::new();
    let mut runner = |cli: &CliExtractor, prompt: &str, dir: &Path| {
        assert_eq!(cli.agent, AgentTool::Codex);
        assert_eq!(cli.opts.model.as_deref(), Some("extraction-model"));
        assert_eq!(cli.opts.effort.as_deref(), Some("high"));
        calls += 1;
        invocation = dir.to_path_buf();
        let input = records(&dir.join(format!("session-{id}.jsonl")));
        assert_eq!(input[0]["message_count"], 50);
        assert_eq!(input[0]["current_summary"], Value::Null);
        assert_eq!(input[0]["working_directory"], "/workspace/项目 with spaces");
        assert_eq!(input[0]["started_at"], "2026-09-01T00:00:00Z");
        assert_eq!(input[0]["last_message_at"], "2026-10-01T00:00:00Z");
        assert_eq!(input[0]["summary_through_at"], Value::Null);
        for seq in 1..=50 {
            let reconstructed: String = input
                .iter()
                .filter(|r| r["sequence"] == seq)
                .map(|r| r["content"].as_str().unwrap())
                .collect();
            assert_eq!(reconstructed, "x".repeat(6000));
        }
        assert_eq!(input.last().unwrap()["marker"], "END_OF_SESSION_INPUT");
        assert!(prompt.contains("SKILL.md"));
        assert!(!prompt.contains(&"x".repeat(6000)));
        result(dir, "session", &id, &long);
        Ok(())
    };
    extract_session(f.db(), &id, Some(&home), false, &mut runner).unwrap();
    assert_eq!(calls, 1);
    assert!(!invocation.exists());
    append(&f, &id, "验证完成", false);
    let mut runner = |_: &CliExtractor, _: &str, dir: &Path| {
        let input = records(&dir.join(format!("session-{id}.jsonl")));
        assert_eq!(
            summary_content(&input[0]["current_summary"]),
            summary_content(json!(crate::domain::Summary::single(long.clone())))
        );
        assert_eq!(input[0]["from_sequence"], 51);
        assert_eq!(input[0]["message_count"], 1);
        assert_eq!(input[0]["summary_through_at"], "2026-10-01T00:00:00Z");
        assert_eq!(input[0]["last_message_at"], Value::Null);
        result(dir, "session", &id, "**结果**：验证完成");
        Ok(())
    };
    extract_session(f.db(), &id, Some(&home), false, &mut runner).unwrap();
    assert!(!session_context_view(f.db(), &id).unwrap().pending);
    let mut runner = |_: &CliExtractor, _: &str, dir: &Path| {
        let input = records(&dir.join(format!("session-{id}.jsonl")));
        assert_eq!(input[0]["current_summary"], Value::Null);
        assert_eq!(input[0]["message_count"], 51);
        assert_eq!(input[0]["summary_through_at"], Value::Null);
        result(dir, "session", &id, "重新整理");
        Ok(())
    };
    extract_session(f.db(), &id, Some(&home), true, &mut runner).unwrap();
    let ctx = f.db().get_session_context(&id).unwrap().unwrap();
    assert_eq!(ctx.revision, 3);
    assert_eq!(
        summary_content(ctx.fields.summary),
        summary_content(crate::domain::Summary::single("重新整理"))
    );
    append(&f, &id, "改写后唯一保留的对话", true);
    assert_eq!(
        summary_content(
            f.db()
                .get_session_context(&id)
                .unwrap()
                .unwrap()
                .fields
                .summary
        ),
        summary_content(crate::domain::Summary::single("重新整理"))
    );
    let mut runner = |_: &CliExtractor, _: &str, dir: &Path| {
        let input = records(&dir.join(format!("session-{id}.jsonl")));
        assert_eq!(input[0]["current_summary"], Value::Null);
        assert_eq!(input[0]["from_sequence"], 1);
        assert_eq!(input[0]["message_count"], 1);
        assert!(input.iter().any(|r| r["content"] == "改写后唯一保留的对话"));
        result(dir, "session", &id, "仅根据当前对话生成的新摘要");
        Ok(())
    };
    extract_session(f.db(), &id, Some(&home), false, &mut runner).unwrap();
    assert_eq!(
        summary_content(
            f.db()
                .get_session_context(&id)
                .unwrap()
                .unwrap()
                .fields
                .summary
        ),
        summary_content(crate::domain::Summary::single("仅根据当前对话生成的新摘要"))
    );
    assert_eq!(
        f.db()
            .read()
            .query_row(
                "SELECT COUNT(*) FROM session_contexts WHERE session_id=?1",
                [&id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn skip_advances_progress_preserves_valid_summary_and_avoids_repeat_calls() {
    let f = ServiceFixture::new();
    let home = f.home();
    let id = f.add_session(1, 10);
    seed(&f, &id, "有效旧摘要");
    append(&f, &id, "谢谢", false);
    let mut skip = |_: &CliExtractor, _: &str, dir: &Path| {
        records(&dir.join(format!("session-{id}.jsonl")));
        submit_reply(
            dir,
            json!({"status":"skipped","reason":"no_summary_content"}),
            json!({}),
        )
        .unwrap();
        Ok(())
    };
    let out = extract_session(f.db(), &id, Some(&home), false, &mut skip).unwrap();
    assert_eq!(out.status, ContextUpdateStatus::Skipped);
    let view = session_context_view(f.db(), &id).unwrap();
    assert!(!view.pending);
    assert_eq!(
        summary_content(view.fields.unwrap().summary),
        summary_content(crate::domain::Summary::single("有效旧摘要"))
    );
    assert_eq!(view.processed_through_seq, 2);
    let mut never =
        |_: &CliExtractor, _: &str, _: &Path| panic!("no increment must not launch an AgentTool");
    assert_eq!(
        extract_session(f.db(), &id, Some(&home), false, &mut never)
            .unwrap()
            .status,
        ContextUpdateStatus::NoChange
    );
}

#[test]
fn session_appends_remain_pending_but_history_rewrites_reject_commit() {
    let f = ServiceFixture::new();
    let home = f.home();
    let id = f.add_session(1, 10);
    let mut runner = |_: &CliExtractor, _: &str, dir: &Path| {
        append(&f, &id, "late message", false);
        result(dir, "session", &id, "snapshot summary");
        Ok(())
    };
    extract_session(f.db(), &id, Some(&home), false, &mut runner).unwrap();
    let view = session_context_view(f.db(), &id).unwrap();
    assert!(view.pending);
    assert_eq!(view.processed_through_seq, 1);
    let mut runner = |_: &CliExtractor, _: &str, dir: &Path| {
        records(&dir.join(format!("session-{id}.jsonl")));
        append(&f, &id, "rewritten", true);
        assert_eq!(
            submit_result(dir, "session", &id, result_value("stale"))
                .unwrap_err()
                .code,
            "stale_result"
        );
        Ok(())
    };
    assert_eq!(
        code(extract_session(
            f.db(),
            &id,
            Some(&home),
            false,
            &mut runner
        )),
        "invalid_output"
    );
    assert_eq!(
        f.db().get_session_context(&id).unwrap().unwrap().revision,
        1
    );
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

#[test]
fn invalid_submissions_leave_the_previous_summary_and_coverage_intact() {
    let f = ServiceFixture::new();
    let home = f.home();
    let id = f.add_session(1, 10);
    seed(&f, &id, "valid summary");
    append(&f, &id, "new material", false);
    let mut runner = |_: &CliExtractor, _: &str, dir: &Path| {
        records(&dir.join(format!("session-{id}.jsonl")));
        for value in [
            json!({"summary":{"items":[{"title":" ","description":"","details":[]}]}}),
            json!({"summary":{"items":[]},"revision":10}),
            json!({"summary":{"items":[{"id":"unknown-item","title":"事项","description":"","details":[]}]}}),
        ] {
            assert_eq!(
                submit_result(dir, "session", &id, value).unwrap_err().code,
                "invalid_result"
            );
        }
        Ok(())
    };
    assert_eq!(
        code(extract_session(
            f.db(),
            &id,
            Some(&home),
            false,
            &mut runner
        )),
        "invalid_output"
    );
    let view = session_context_view(f.db(), &id).unwrap();
    assert_eq!(view.fields.unwrap().summary.items[0].title, "valid summary");
    assert_eq!(view.processed_through_seq, 1);
    assert!(view.pending);
}

#[test]
fn unconfigured_agent_never_invokes_cli_and_logs_only_operation_metadata() {
    let f = ServiceFixture::new();
    let home = f.home();
    let id = f.add_session(1, 10);
    f.db()
        .write()
        .execute(
            "UPDATE session_messages SET content='PRIVATE_MESSAGE' WHERE session_id=?1",
            [&id],
        )
        .unwrap();
    f.db()
        .set_setting(
            "context.extraction",
            r#"{"tool":"none","runtime":{"model":null,"provider":null,"effort":null}}"#,
        )
        .unwrap();
    let mut never = |_: &CliExtractor, _: &str, _: &Path| panic!("no configured AgentTool");
    assert_eq!(
        code(extract_session(f.db(), &id, Some(&home), false, &mut never)),
        "agent_not_configured"
    );
    let logs: String = std::fs::read_dir(diagnostics::log_dir(&home))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    assert!(!logs.contains("PRIVATE_MESSAGE"));
    assert!(!logs.contains("current_summary"));
    assert!(logs.contains("agent_not_configured"));
    assert!(logs.contains("operation_id"));
    assert!(!diagnostics::runtime_dir(&home)
        .join(format!("session-{id}"))
        .exists());
}

pub(super) fn project_fixture(
    f: &ServiceFixture,
    id: &str,
    session_ids: &[&str],
) -> (crate::domain::Project, String) {
    let p = crate::domain::Project {
        id: id.into(),
        name: format!("Project {id}"),
        git_id: None,
        name_customized: false,
        visibility: "normal".into(),
        created_at: crate::storage::now(),
        updated_at: crate::storage::now(),
    };
    f.db().upsert_project(&p).unwrap();
    let path = f
        .db()
        .tx(|tx| {
            let path = crate::storage::workspace::insert_workspace_path_conn(
                tx,
                f.root.join(id).to_str().unwrap(),
                id,
            )?;
            for sid in session_ids {
                crate::storage::session_paths::attach_session_workspace_path_conn(
                    tx,
                    sid,
                    Some(&path),
                )?;
            }
            Ok(path)
        })
        .unwrap();
    (p, path)
}

#[test]
fn structured_summary_updates_can_reorganize_all_fields_without_changing_extraction_frontiers() {
    let f = ServiceFixture::new();
    let home = f.home();
    let id = f.add_session(2, 10);
    let first = json!({"items":[
        {"title":"旧方案","description":"待验证","details":["保留目录","还有重复内容"]},
        {"title":"相关事项","description":"补充背景","details":["重复内容"]}
    ]});
    let mut runner = |_: &CliExtractor, _: &str, dir: &Path| {
        assert_eq!(
            records(&dir.join(format!("session-{id}.jsonl")))[0]["current_summary"],
            Value::Null
        );
        submit_result(dir, "session", &id, json!({"summary":first})).unwrap();
        Ok(())
    };
    extract_session(f.db(), &id, Some(&home), false, &mut runner).unwrap();
    append(&f, &id, "合并两项，调整结论并删去重复细则", false);
    let retained_id = summary_at(f.db(), "session", &id).1.items[0].id.clone();
    let merged = json!({"items":[{"id":retained_id,"title":"最终方案","description":"已确认合并","details":["保留目录并统一说明"]}]});
    let mut runner = |_: &CliExtractor, _: &str, dir: &Path| {
        let input = records(&dir.join(format!("session-{id}.jsonl")));
        assert_eq!(input[0]["current_summary"]["items"][0]["title"], "旧方案");
        assert_eq!(input[0]["current_summary"]["items"][1]["title"], "相关事项");
        assert_eq!(input[0]["message_count"], 1);
        submit_result(dir, "session", &id, json!({"summary":merged})).unwrap();
        Ok(())
    };
    extract_session(f.db(), &id, Some(&home), false, &mut runner).unwrap();
    let view = session_context_view(f.db(), &id).unwrap();
    assert_eq!(
        summary_content(serde_json::to_value(view.fields.unwrap().summary).unwrap()),
        summary_content(
            json!({"items":[{"title":"最终方案","description":"已确认合并","details":["保留目录并统一说明"]}]})
        )
    );
    assert_eq!(
        summary_at(f.db(), "session", &id).1.items[0].id,
        retained_id
    );
    assert_eq!(view.revision, 2);
    assert_eq!(view.processed_through_seq, 3);
    assert!(!view.pending);
}

fn summary_content(value: impl serde::Serialize) -> serde_json::Value {
    let mut value = serde_json::to_value(value).unwrap();
    if let Some(items) = value.get_mut("items").and_then(|i| i.as_array_mut()) {
        for item in items {
            item.as_object_mut().unwrap().remove("id");
        }
    }
    value
}
