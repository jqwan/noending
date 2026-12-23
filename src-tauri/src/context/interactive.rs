//! Session-bound snapshots, read receipts, and submissions for CLI and MCP.
use super::*;
use crate::cli::{transport, CliError, CliResult};
use crate::error::other;
use crate::workspace::home::NoEndingHome;
use rmcp::schemars::{self, JsonSchema};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use summary::Submission;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Update,
    Regenerate,
}
impl Mode {
    fn regenerate(self) -> bool {
        matches!(self, Self::Regenerate)
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    owner_session: String,
    mode: Mode,
    snapshot: SessionSnapshot,
    delivered: HashMap<String, HashSet<usize>>,
    final_receipt: Option<SubmissionReceipt>,
    expires_at: chrono::DateTime<chrono::Utc>,
}
#[derive(Serialize, Deserialize)]
struct SubmissionReceipt {
    hash: String,
    value: Value,
}
impl SubmissionReceipt {
    fn replay(&self, hash: &str) -> Result<Value> {
        if self.hash != hash {
            return Err(invalid("此目标已提交，请重新查询提取范围"));
        }
        Ok(self.value.clone())
    }
}

// Keep issued contexts and per-target locks at their existing paths.
fn runtime_dir(home: &NoEndingHome) -> PathBuf {
    home.runtime_dir.join("context-extraction")
}

fn directory(home: &NoEndingHome, id: &str) -> CliResult<PathBuf> {
    if uuid::Uuid::parse_str(id).is_err() {
        return Err(CliError::new("invalid_arguments", "提取上下文 ID 无效"));
    }
    Ok(runtime_dir(home).join("queries").join(id))
}
fn save(path: &Path, scope: &Scope) -> CliResult<()> {
    let temp = path.join("scope.tmp");
    transport::private_write(&temp, &serde_json::to_string(scope)?)?;
    fs::rename(temp, path.join("scope.json"))?;
    Ok(())
}
fn load(path: &Path) -> CliResult<Scope> {
    let scope: Scope = serde_json::from_str(
        &fs::read_to_string(path.join("scope.json"))
            .map_err(|_| CliError::new("context_unavailable", "提取上下文不存在，请重新查询"))?,
    )
    .map_err(|_| CliError::new("context_unavailable", "提取上下文已失效，请重新查询"))?;
    if chrono::Utc::now() >= scope.expires_at {
        return Err(CliError::new(
            "context_expired",
            "提取上下文已过期，请重新查询",
        ));
    }
    Ok(scope)
}

impl Scope {
    fn new(db: &Db, kind: &str, id: &str, mode: Mode, owner: &str) -> Result<Self> {
        if kind != "session" {
            return Err(other("未知提取目标"));
        }
        let scope = Self {
            owner_session: owner.to_owned(),
            mode,
            snapshot: SessionSnapshot::read(
                db,
                db.get_session(id)?.ok_or_else(stale)?,
                mode.regenerate(),
            )?,
            delivered: HashMap::new(),
            final_receipt: None,
            expires_at: chrono::Utc::now() + chrono::Duration::hours(24),
        };
        scope.validate_target(db)?;
        Ok(scope)
    }

    fn target_key(&self) -> String {
        format!("session-{}", self.snapshot.session.id)
    }

    fn validate_target(&self, db: &Db) -> Result<()> {
        let conn = db.read();
        self.snapshot.validate(&conn)
    }

    fn input_name(&self) -> String {
        format!("{}.jsonl", self.target_key())
    }

    fn describe(&self, db: &Db) -> Result<Value> {
        let name = self.input_name();
        let count = self.input(&name)?.count(&db.read())?;
        Ok(json!({
            "kind":"session","id":self.snapshot.session.id,"mode":self.mode,
            "expires_at":self.expires_at,"result_key":self.target_key(),
            "inputs":[{"name":name,"record_count":count}]
        }))
    }

    fn input(&self, name: &str) -> Result<query::Input<'_>> {
        if name != self.input_name() {
            return Err(invalid("输入不在本次提取范围内"));
        }
        Ok(query::Input {
            snapshot: &self.snapshot,
            include_summary: !self.mode.regenerate()
                && self.snapshot.summary_generation == Some(self.snapshot.generation),
        })
    }

    fn read(
        &mut self,
        db: &Db,
        name: &str,
        cursor: usize,
        limit: usize,
        search: Option<&str>,
    ) -> Result<Value> {
        if !(1..=50).contains(&limit) || search.is_some_and(|text| text.trim().is_empty()) {
            return Err(invalid("limit 必须为 1～50，搜索内容不能为空"));
        }
        let page = self.input(name)?.page(db, cursor, limit, search)?;
        if search.is_none() {
            self.delivered.entry(name.into()).or_default().extend(
                page["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["cursor"].as_u64().unwrap() as usize),
            );
        }
        Ok(page)
    }

    fn require_read(&self, conn: &rusqlite::Connection, name: &str) -> Result<()> {
        let count = self.input(name)?.count(conn)?;
        if self.delivered.get(name).map_or(0, HashSet::len) != count {
            return Err(invalid(format!("输入尚未完整读取：{name}")));
        }
        Ok(())
    }

    fn submit(&mut self, db: &Db, submission: Submission) -> Result<Value> {
        let canonical = serde_json::to_value(&submission)?;
        let hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&canonical)?));
        let Submission { reply, results } = submission;
        if let Some(receipt) = &self.final_receipt {
            return receipt.replay(&hash);
        }
        let reply = summary::parse_session_reply(&reply.to_string()).map_err(invalid)?;
        self.validate_target(db)?;
        if let SessionReply::Failed { error } = reply {
            if !results.is_empty() {
                return Err(invalid("失败的提取不应附带摘要"));
            }
            return Err(AppError::context(ContextUpdateError::ModelCallFailed(
                error,
            )));
        }
        let value = if let Some(value) = self.no_change() {
            if !results.is_empty() {
                return Err(invalid("当前范围没有需要保存的摘要"));
            }
            value
        } else {
            json!(self.commit_session(db, &reply, results)?)
        };
        self.final_receipt = Some(SubmissionReceipt {
            hash,
            value: value.clone(),
        });
        Ok(value)
    }

    fn commit_session(
        &self,
        db: &Db,
        reply: &SessionReply,
        results: HashMap<String, Value>,
    ) -> Result<SessionUpdateOutcome> {
        let snapshot = &self.snapshot;
        let id = &snapshot.session.id;
        let revision = db.tx(|tx| {
            self.require_read(tx, &self.input_name())?;
            let fields = summary::fields(tx, id, snapshot.revision(), reply, results)?;
            snapshot.commit(tx, &fields)
        })?;
        Ok(SessionUpdateOutcome {
            session_id: id.clone(),
            status: submitted_status(reply),
            revision,
        })
    }

    fn no_change(&self) -> Option<Value> {
        (!self.snapshot.pending()).then(|| {
            json!(SessionUpdateOutcome {
                session_id: self.snapshot.session.id.clone(),
                status: ContextUpdateStatus::NoChange,
                revision: self.snapshot.revision(),
            })
        })
    }
}

fn submitted_status(reply: &SessionReply) -> ContextUpdateStatus {
    if matches!(reply, SessionReply::Skipped { .. }) {
        ContextUpdateStatus::Skipped
    } else {
        ContextUpdateStatus::Updated
    }
}

fn authorize_input(scope: &Scope, access: &crate::cli::access::Access) -> CliResult<()> {
    access.require(
        scope.owner_session == access.session
            && access.can_extract(
                crate::cli::service::Kind::Session,
                &scope.snapshot.session.id,
            ),
    )
}

pub(crate) fn check_access(
    home: &NoEndingHome,
    context_id: &str,
    access: &crate::cli::access::Access,
) -> CliResult<()> {
    let scope = load(&directory(home, context_id)?)?;
    authorize_input(&scope, access)
}

pub(crate) fn session_context(
    db: &Db,
    home: &NoEndingHome,
    kind: &str,
    id: &str,
    mode: Mode,
    access: &crate::cli::access::Access,
) -> CliResult<Value> {
    let scope = Scope::new(db, kind, id, mode, &access.session)?;
    authorize_input(&scope, access)?;
    publish(db, home, scope)
}

fn publish(db: &Db, home: &NoEndingHome, scope: Scope) -> CliResult<Value> {
    let context_id = crate::storage::new_id();
    let path = directory(home, &context_id)?;
    let mut description = scope.describe(db)?;
    description["context_id"] = json!(context_id);
    description["requirements"] = json!(prompts::PromptTemplates::default());
    transport::private_dir(&path)?;
    save(&path, &scope)?;
    Ok(description)
}

// A CLI may be paging immediately after another reader has saved its cursor.
// Retry only the OS lock, before loading state or applying a submission.
fn lock_snapshot(path: &Path) -> std::io::Result<fs::File> {
    crate::platform::file_lock::exclusive_wait(
        &path.join("lock"),
        std::time::Duration::from_millis(200),
    )
}

pub(crate) fn read(
    db: &Db,
    home: &NoEndingHome,
    id: &str,
    input: &str,
    cursor: usize,
    limit: usize,
    search: Option<&str>,
) -> CliResult<Value> {
    let path = directory(home, id)?;
    let _lock = lock_snapshot(&path)?;
    let mut scope = load(&path)?;
    let page = scope.read(db, input, cursor, limit, search)?;
    if search.is_none() {
        save(&path, &scope)?;
    }
    Ok(page)
}

pub(crate) fn submit(
    db: &Db,
    home: &NoEndingHome,
    id: &str,
    submission: Submission,
) -> CliResult<Value> {
    submit_with_delegation(db, home, id, submission, None)
}

pub(crate) fn submit_with_delegation(
    db: &Db,
    home: &NoEndingHome,
    id: &str,
    submission: Submission,
    mail: Option<&str>,
) -> CliResult<Value> {
    let path = directory(home, id)?;
    let _lock = lock_snapshot(&path)?;
    let mut scope = load(&path)?;
    let _targets =
        summary::lock_target(&runtime_dir(home), &scope.target_key()).map_err(|error| {
            if matches!(&error, AppError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock) {
                CliError::new("summary_busy", "相关摘要正在提取，请稍后重试")
            } else {
                error.into()
            }
        })?;
    if let Some(mail) = mail {
        if !super::delegation::matches(db, mail, &scope.snapshot.session.id, scope.mode)? {
            return Err(CliError::new(
                "invalid_arguments",
                "委托仅适用于指定目标、模式的最终提交",
            ));
        }
        let payload = serde_json::to_vec(&json!({"context":id,"submission":submission}))?;
        return crate::cli::receipts::execute_at(
            &super::delegation::receipt_path(home, mail),
            &payload,
            || {
                if scope.final_receipt.is_some() {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "这个上下文已完成，请为本次委托重新取得提取范围",
                    ));
                }
                let value = scope.submit(db, submission)?;
                save(&path, &scope).map_err(|error| {
                    CliError::new(
                        "request_interrupted",
                        format!("摘要已提交，但上下文回执未能写入，请核对摘要：{error}"),
                    )
                })?;
                Ok(value)
            },
        );
    }
    let value = scope.submit(db, submission)?;
    save(&path, &scope)?;
    Ok(value)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::tests::{append, context, read_all, seed, ServiceFixture};

    #[test]
    fn context_requires_its_original_session_and_current_access() {
        use crate::cli::access::Access;
        let f = ServiceFixture::new();
        let db = f.db();
        let home = f.home();
        let id = f.add_session(1, 10);
        let access = Access::load(db, &home, &id).unwrap();
        let c = session_context(db, &home, "session", &id, Mode::Update, &access).unwrap();
        let cid = c["context_id"].as_str().unwrap();
        check_access(&home, cid, &access).unwrap();
        let path = directory(&home, cid).unwrap();
        let mut scope = load(&path).unwrap();
        scope.owner_session = f.add_session(1, 10);
        save(&path, &scope).unwrap();
        assert_eq!(
            check_access(&home, cid, &access).unwrap_err().code,
            "permission_denied"
        );
        scope.owner_session = id.clone();
        save(&path, &scope).unwrap();
        db.write()
            .execute(
                "UPDATE sessions SET archived_at=?1 WHERE id=?2",
                rusqlite::params![crate::storage::now(), id],
            )
            .unwrap();
        let archived = Access::load(db, &home, &id).unwrap();
        assert_eq!(
            check_access(&home, cid, &archived).unwrap_err().code,
            "permission_denied"
        );
    }

    #[test]
    fn snapshot_serializes_short_contention_and_refuses_a_busy_writer() {
        let dir = tempfile::tempdir().unwrap();
        let guard = lock_snapshot(dir.path()).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(25));
            drop(guard);
        });
        let _writer = lock_snapshot(dir.path()).unwrap();
        release.join().unwrap();
        assert_eq!(
            lock_snapshot(dir.path()).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    fn complete(results: HashMap<String, Value>) -> Submission {
        Submission {
            reply: json!({"status":"completed"}),
            results,
        }
    }
    fn result(id: &str, title: &str) -> HashMap<String, Value> {
        HashMap::from([(
            format!("session-{id}"),
            json!({"summary":{"items":[{"title":title,"description":"","details":[]}]}}),
        )])
    }
    #[test]
    fn delegation_tracks_only_its_recipient_and_its_own_final_submission() {
        use crate::context::delegation;
        let f = ServiceFixture::new();
        let db = f.db();
        let home = f.home();
        let target = f.add_session(2, 20);
        let other = f.add_session(1, 8);
        let recipient = target.clone();
        assert!(delegation::send(db, &home, &target, Mode::Regenerate, &other, "invalid").is_err());
        assert_eq!(db.mailbox_unread(&other).unwrap(), 0);
        let latest = || delegation::latest(db, &home, &target).unwrap();
        let send = || {
            delegation::send(
                db,
                &home,
                &target,
                Mode::Regenerate,
                &recipient,
                &crate::storage::new_id(),
            )
            .unwrap()
        };
        assert!(latest().is_none());
        send();
        let first = latest().unwrap();
        assert_eq!(first.state, "delivered");
        let mail = &first.message_id;
        assert_eq!(uuid::Uuid::parse_str(mail).unwrap().to_string(), *mail);
        assert!(delegation::verify_recipient(db, &mail[..8], &recipient).is_err());
        let ordinary_mail = db.mailbox_send(&recipient, None, "非委托来信").unwrap();
        assert!(delegation::verify_recipient(db, &ordinary_mail.id, &recipient).is_err());
        assert!(db
            .mailbox_read(&recipient, mail)
            .unwrap()
            .body
            .contains(mail));
        assert!(delegation::verify_recipient(db, mail, &other).is_err());
        delegation::verify_recipient(db, mail, &recipient).unwrap();
        db.mailbox_mark(&recipient, mail, 1, true).unwrap();
        assert_eq!(latest().unwrap().state, "read");

        let ordinary = context(db, &home, "session", &target, Mode::Update).unwrap();
        read_all(&f, &ordinary);
        let plain_id = ordinary["context_id"].as_str().unwrap();
        let submission = || complete(result(&target, "已阅读"));
        assert!(submit_with_delegation(db, &home, plain_id, submission(), Some(mail)).is_err());
        submit(db, &home, plain_id, submission()).unwrap();
        assert_eq!(latest().unwrap().state, "read");

        let c = context(db, &home, "session", &target, Mode::Regenerate).unwrap();
        let cid = c["context_id"].as_str().unwrap();
        read_all(&f, &c);
        let finish = || submit_with_delegation(db, &home, cid, submission(), Some(mail));
        let saved = finish().unwrap();
        assert_eq!(saved["status"], "updated");
        assert_eq!(latest().unwrap().state, "saved");
        assert_eq!(finish().unwrap(), saved);
        send();
        assert_eq!(finish().unwrap(), saved);
        let second = latest().unwrap();
        assert_eq!(second.state, "delivered");
        assert!(
            submit_with_delegation(db, &home, cid, submission(), Some(&second.message_id)).is_err()
        );
        let failed = latest().unwrap();
        assert_eq!(failed.state, "failed");
        assert!(failed.error.unwrap().contains("上下文已完成"));
        send();
        let third = latest().unwrap();
        let c = context(db, &home, "session", &target, Mode::Regenerate).unwrap();
        let report = Submission {
            reply: json!({"status":"failed","error":"材料缺页"}),
            results: HashMap::new(),
        };
        let err = submit_with_delegation(
            db,
            &home,
            c["context_id"].as_str().unwrap(),
            report,
            Some(&third.message_id),
        )
        .unwrap_err();
        assert_eq!(err.code, "agent_failed");
        assert!(latest().unwrap().error.unwrap().contains("材料缺页"));
    }
    #[test]
    fn delegation_replays_once_even_after_deleting_the_letter_and_rejects_changed_target() {
        let f = ServiceFixture::new();
        let db = f.db();
        let target = f.add_session(1, 5);
        let other = f.add_session(1, 5);
        let recipient = target.clone();
        let event = crate::storage::new_id();
        let send = |recipient: &str| {
            delegation::send(db, &f.home(), &target, Mode::Update, recipient, &event)
        };
        std::thread::scope(|scope| {
            let concurrent = scope.spawn(|| send(&recipient).unwrap());
            let created = send(&recipient).unwrap();
            assert_ne!(concurrent.join().unwrap(), created);
        });
        assert!(send(&other)
            .unwrap_err()
            .to_string()
            .contains("request_conflict"));
        let current = delegation::latest(db, &f.home(), &target).unwrap().unwrap();
        assert_ne!(current.message_id, event);
        assert_eq!(db.mailbox_unread(&recipient).unwrap(), 1);
        assert!(db
            .mailbox_delete(&recipient, &current.message_id, 1)
            .is_err());
        // Simulate removal outside the protected desktop edit path.
        db.write()
            .execute(
                "DELETE FROM mailbox_messages WHERE id=?",
                [&current.message_id],
            )
            .unwrap();
        assert!(!send(&recipient).unwrap());
        assert_eq!(db.mailbox_unread(&recipient).unwrap(), 0);
        assert!(delegation::latest(db, &f.home(), &target)
            .unwrap()
            .is_none());
    }
    #[test]
    fn current_session_replays_submissions_and_leaves_later_appends_pending() {
        let f = ServiceFixture::new();
        let id = f.add_session(2, 20);
        let c = context(f.db(), &f.home(), "session", &id, Mode::Update).unwrap();
        append(&f, &id, "after snapshot", false);
        read_all(&f, &c);
        let out = submit(
            f.db(),
            &f.home(),
            c["context_id"].as_str().unwrap(),
            complete(result(&id, "已核实结论")),
        )
        .unwrap();
        assert_eq!(out["status"], "updated");
        let view = session_context_view(f.db(), &id).unwrap();
        assert_eq!(view.processed_through_seq, 2);
        assert_eq!(view.latest_message_seq, 3);
        assert!(view.pending);
        assert_eq!(view.fields.unwrap().summary.items[0].title, "已核实结论");
        let replay = submit(
            f.db(),
            &f.home(),
            c["context_id"].as_str().unwrap(),
            complete(result(&id, "已核实结论")),
        )
        .unwrap();
        assert_eq!(replay, out);
        assert_eq!(session_context_view(f.db(), &id).unwrap().revision, 1);
    }
    #[test]
    fn update_reads_only_pending_messages_and_regenerate_excludes_old_summary_as_evidence() {
        let f = ServiceFixture::new();
        let id = f.add_session(2, 20);
        seed(&f, &id, "历史摘要");
        append(&f, &id, "new material", false);
        for (mode, from, count, old) in
            [(Mode::Update, 3, 1, true), (Mode::Regenerate, 1, 3, false)]
        {
            let c = context(f.db(), &f.home(), "session", &id, mode).unwrap();
            let page = read(
                f.db(),
                &f.home(),
                c["context_id"].as_str().unwrap(),
                &format!("session-{id}.jsonl"),
                0,
                8,
                None,
            )
            .unwrap();
            let header = &page["records"][0]["record"];
            assert_eq!(header["from_sequence"], from);
            assert_eq!(header["message_count"], count);
            assert_eq!(!header["current_summary"].is_null(), old);
            assert_eq!(header["item_identities"].as_array().unwrap().len(), 1);
        }
    }
    #[test]
    fn search_is_not_complete_reading_and_invalid_results_leave_progress_unchanged() {
        let f = ServiceFixture::new();
        let id = f.add_session(2, 20);
        let c = context(f.db(), &f.home(), "session", &id, Mode::Update).unwrap();
        let cid = c["context_id"].as_str().unwrap();
        read(
            f.db(),
            &f.home(),
            cid,
            &format!("session-{id}.jsonl"),
            0,
            8,
            Some("x"),
        )
        .unwrap();
        let err = submit(
            f.db(),
            &f.home(),
            cid,
            complete(result(&id, "must not persist")),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_result");
        assert_eq!(session_context_view(f.db(), &id).unwrap().revision, 0);
        read_all(&f, &c);
        let invalid = HashMap::from([(format!("session-{id}"), json!({"summary":{"items":[]}}))]);
        assert!(submit(f.db(), &f.home(), cid, complete(invalid)).is_err());
        assert_eq!(session_context_view(f.db(), &id).unwrap().revision, 0);
        submit(f.db(), &f.home(), cid, complete(result(&id, "valid"))).unwrap();
        assert_eq!(session_context_view(f.db(), &id).unwrap().revision, 1);
    }
    #[test]
    fn history_rewrite_and_summary_conflicts_reject_a_context_without_overwriting_data() {
        for rewrite in [false, true] {
            let f = ServiceFixture::new();
            let id = f.add_session(2, 20);
            let c = context(f.db(), &f.home(), "session", &id, Mode::Update).unwrap();
            read_all(&f, &c);
            if rewrite {
                append(&f, &id, "replacement", true);
            } else {
                seed(&f, &id, "other writer");
            }
            let err = submit(
                f.db(),
                &f.home(),
                c["context_id"].as_str().unwrap(),
                complete(result(&id, "stale")),
            )
            .unwrap_err();
            assert_eq!(err.code, "stale_result");
            assert_eq!(
                session_context_view(f.db(), &id).unwrap().revision,
                if rewrite { 0 } else { 1 }
            );
        }
    }

    #[test]
    fn expiry_and_other_input_names_are_rejected() {
        let f = ServiceFixture::new();
        let id = f.add_session(2, 20);
        let c = context(f.db(), &f.home(), "session", &id, Mode::Update).unwrap();
        let cid = c["context_id"].as_str().unwrap();
        assert!(read(f.db(), &f.home(), cid, "session-other.jsonl", 0, 8, None).is_err());
        let path = directory(&f.home(), c["context_id"].as_str().unwrap()).unwrap();
        let mut scope = load(&path).unwrap();
        scope.expires_at = chrono::Utc::now() - chrono::Duration::seconds(1);
        save(&path, &scope).unwrap();
        assert_eq!(load(&path).err().unwrap().code, "context_expired");
    }
}
