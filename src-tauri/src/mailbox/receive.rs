//! The returned letters, their read marks and any accepted orders share one commit.
use crate::{
    cli::{CliError, CliResult},
    error::Result,
    schedules,
    storage::{mailbox::REMINDABLE, now, Db},
    workspace::{dispatch, item_worktrees},
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PAGE: usize = 50;
const MAX_BYTES: usize = 512 * 1024;

// A recently submitted work reminder already asks the recipient to take
// all pending letters. Do not suppress a later reminder after acceptance.
pub(crate) fn pending(db: &Db, session: &str) -> Result<bool> {
    Ok(db.read().query_row("SELECT EXISTS(
        SELECT 1 FROM dispatch_state d
        WHERE d.target_session_id=?1 AND d.active=1 AND d.feedback='none' AND d.accepted_at IS NULL
        AND d.delivery IN ('queued','sending','delivered') AND julianday(d.attempted_at)>julianday('now','-60 seconds')
    )",[session],|r|r.get(0))?)
}

const LETTER_COLUMNS: &str = "m.id,m.sender_session_id,m.body,m.created_at,m.reply_to,m.feedback,m.seq,m.reply_required,d.id,m.headers";

struct Batch {
    items: Vec<Letter>,
    more: bool,
    retry_after_ms: Option<i64>,
}

impl Batch {
    fn value(&self, c: &Connection) -> Result<Value> {
        let mut result = json!({"items":self.items,"more":self.more});
        // Classify on output only. Changing guidance must not change receipt digests.
        let mut hints = Vec::new();
        for (letter, item) in self
            .items
            .iter()
            .zip(result["items"].as_array_mut().unwrap())
        {
            let kind = letter.kind();
            item["type"] = json!(kind);
            item["refs"] = json!(crate::storage::mailbox::projected_refs(
                c,
                &letter.id,
                &letter.fields
            )?);
            if let Some(parent) = letter
                .fields
                .answer_to
                .as_ref()
                .or(letter.fields.supplement_to.as_ref())
            {
                item["reply_to"] = json!(parent);
            }
            let hint=match kind {
                "task_notice" if !letter.fields.dispatch_refs.is_empty() => "按 dispatch_refs 核对当前轮次。已读送验用 task_get {dispatch_id} 回看。",
                "task_notice" => "逐封核对。用 task_get 查关联任务和当前状态，处理异常或留下原因及复查条件。",
                "assignment" => "已接单，不另建任务。授权内自主排查。用 workspace_write 调 task_report，沿用本轮 dispatch_id。progress 报进度，疑问或受阻用 help 问负责人，查收追加后用 submit 送验并锁定本轮。",
                "help" => "求助用 task_append {reply_to:求助信id,instruction:答复}。",
                "submission" => "核对本轮成果后用 task_review，reply_id 填送验信 id。",
                "supplement" | "answer" => "答复和追加要求并入原派工，继续用原 dispatch_id 回报。",
                "handoff" => "交接用 task_get 核对负责人、状态与在途工作，仍由本人负责且进行中才接续。",
                "dispatch_alert" => "dispatch_refs 逐行对应 task_get 中的派工轮次。",
                "upgrade" => "核对 service_status、工作区和互联。受派时用 task_report，结果不明勿重复安装。",
                "mail" | "reply" if letter.reply_required => super::REPLY_HINT,
                _ => continue,
            };
            if !hints.iter().any(|s| s == hint) {
                hints.push(hint.to_owned());
            }
            // Answers reference a help letter too, but the worktree belongs to
            // the original order. Resolve it afresh even on receipt replay.
            let original = match kind {
                "assignment" => Some(&letter.id),
                "supplement" | "answer" => letter.fields.supplement_to.as_ref(),
                _ => None,
            };
            let Some(original) = original else { continue };
            if let Some(tree) = item_worktrees::info(c, original)? {
                let hint = match tree["path"].as_str().filter(|p| !p.is_empty()) {
                    Some(path) => {
                        let staging = if tree["shared"] == true {
                            "共享目录由负责人统一暂存。"
                        } else if letter.from.starts_with("peer:") {
                            "跨端成果按约定交给负责人集成。"
                        } else {
                            "送验前只暂存本轮成果。"
                        };
                        format!("原信 {original} 仅在「{path}」工作。{staging}")
                    }
                    None => format!(
                        "原信 {original} 的工作树不可用。停止操作并向负责人求助，勿改用主目录。"
                    ),
                };
                if !hints.contains(&hint) {
                    hints.push(hint);
                }
                item["worktree"] = tree;
            }
        }
        if !hints.is_empty() {
            result["hint"] = json!(hints.join(" "));
        }
        if let Some(ms) = self.retry_after_ms {
            result["retry_after_ms"] = json!(ms);
        }
        Ok(result)
    }

    fn digest(&self) -> Result<Vec<u8>> {
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &self.items)?;
        Ok(hash.finalize().to_vec())
    }

    fn save(&self, c: &Connection, session: &str, id: &str) -> Result<()> {
        // Even an empty poll needs a request marker so retrying it cannot
        // consume a later arrival. No message content goes into a receipt.
        let refs = if self.items.is_empty() {
            None
        } else {
            Some(serde_json::to_string(
                &self.items.iter().map(|m| m.seq).collect::<Vec<_>>(),
            )?)
        };
        let digest = refs.as_ref().map(|_| self.digest()).transpose()?;
        c.execute(
            "INSERT INTO mailbox_receive_receipts(session_id,request_id,sequences,more,retry_after_ms,digest)
             VALUES(?,?,?,?,?,?)",
            params![session,id,refs,self.more,self.retry_after_ms,digest],
        )?;
        Ok(())
    }
}

pub(crate) fn receipt(c: &Connection, session: &str, id: &str) -> CliResult<Option<Value>> {
    let stored = c
        .query_row(
            "SELECT sequences,more,retry_after_ms,digest FROM mailbox_receive_receipts
         WHERE session_id=? AND request_id=?",
            params![session, id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((refs, more, retry_after_ms, digest)) = stored else {
        return Ok(None);
    };
    let mut page = Batch {
        items: Vec::new(),
        more,
        retry_after_ms,
    };
    if let Some(refs) = refs {
        let mut stmt = c.prepare_cached(&format!(
            "SELECT {LETTER_COLUMNS} FROM json_each(?1) refs
             JOIN mailbox_messages m ON m.seq=refs.value LEFT JOIN dispatch_state d ON d.message_id=m.id
             WHERE m.recipient_session_id=?2 ORDER BY refs.key"
        ))?;
        page.items = stmt
            .query_map(params![refs, session], letter)?
            .collect::<rusqlite::Result<_>>()?;
        // Never substitute edited content, skip a deleted item or deliver a
        // replacement batch on a retry. Replay does not re-accept work.
        if Some(page.digest()?) != digest {
            return Err(CliError::new(
                "request_expired",
                "原信已变更或删除，无法重放本次收信",
            ));
        }
    }
    Ok(Some(page.value(c)?))
}

fn binding(c: &Connection, session: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatch_state d
             JOIN sessions s ON s.id=?1 JOIN workspace_paths p ON p.id=s.workspace_path_id
             WHERE d.target_session_id='' AND d.active=1 AND d.delivery='sending' AND d.selection IS NOT NULL
             AND julianday(d.attempted_at)>julianday('now','-90 seconds')
             AND d.tool=s.agent_tool AND d.project_id=p.project_id)",
        [session],
        |r| r.get(0),
    )?)
}

pub(crate) fn batch(db: &Db, session: &str, id: &str) -> CliResult<Value> {
    crate::packages::official::require_session(db, session)?;
    if let Some(old) = receipt(&db.read(), session, id)? {
        return Ok(old);
    }
    // A newly started terminal can call before a dispatch has bound its
    // native session. Never substitute another receiver in the same project.
    for _ in 0..25 {
        if !binding(&db.read(), session)? {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(old) = receipt(&tx, session, id)? {
        return Ok(old);
    }
    let result = collect(&tx, session, chrono::Utc::now().timestamp())?;
    let value = result.value(&tx)?;
    result.save(&tx, session, id)?;
    tx.commit()?;
    Ok(value)
}

#[derive(serde::Serialize)]
struct Letter {
    #[serde(skip)]
    seq: i64,
    id: String,
    reply_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    dispatch_id: Option<String>,
    from: String,
    #[serde(flatten)]
    fields: crate::storage::mailbox::LetterFields,
    body: String,
    created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    feedback: Option<String>,
}

impl Letter {
    // Each line corresponds to one immutable reference. Narrow the *unread*
    // system notice before saving the receipt, so replay stays byte-stable.
    fn retain_pending_reviews(&mut self, c: &Connection) -> Result<()> {
        let indices = c
            .prepare_cached(crate::storage::mailbox::REVIEW_LINES)?
            .query_map([&self.id], |r| r.get::<_, usize>(0))?
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
        if indices.len() == self.fields.dispatch_refs.len() {
            return Ok(());
        }
        if indices.is_empty() || self.body.lines().count() != self.fields.dispatch_refs.len() {
            return Err(crate::error::other("送验提醒与当前轮次不匹配"));
        }
        let refs = std::mem::take(&mut self.fields.dispatch_refs);
        let mut lines = Vec::with_capacity(indices.len());
        for (n, (line, reference)) in self.body.lines().zip(refs).enumerate() {
            if indices.contains(&n) {
                self.fields.dispatch_refs.push(reference);
                lines.push(line);
            }
        }
        self.body = lines.join("\n");
        c.execute("UPDATE mailbox_messages SET body=?2,headers=json_set(headers,'$.dispatch_refs',json(?3))
                   WHERE id=?1 AND sender_session_id='system' AND read_at IS NULL",
            params![self.id,self.body,serde_json::to_string(&self.fields.dispatch_refs)?])?;
        Ok(())
    }

    // Only verified relations and host-written headers carry task authority.
    fn kind(&self) -> &'static str {
        crate::storage::mailbox::refs_kind(
            &self.fields,
            &self.from,
            self.reply_to.is_some(),
            self.dispatch_id.is_some(),
            self.feedback.as_deref(),
        )
    }
}

fn letter(row: &rusqlite::Row<'_>) -> rusqlite::Result<Letter> {
    Ok(Letter {
        seq: row.get(6)?,
        reply_required: row.get(7)?,
        dispatch_id: row.get(8)?,
        fields: crate::storage::mailbox::LetterFields::read(row, 9)?,
        id: row.get(0)?,
        from: row.get(1)?,
        body: row.get(2)?,
        created_at: row.get(3)?,
        reply_to: row.get(4)?,
        feedback: row.get(5)?,
    })
}

fn collect(c: &Connection, session: &str, at: i64) -> Result<Batch> {
    if !schedules::active_session(c, session)? {
        return Err(crate::error::other("此会话已失效"));
    }
    schedules::deliver_due(c, session, at)?;
    // Dispatches can arrive before their delivery callback. A desktop preview
    // does not accept an order, and a revoked or unbound order is never mail
    // that the session can execute. Select first, then mutate outside the scan.
    let mut stmt = c.prepare_cached(&format!(
        "SELECT {LETTER_COLUMNS}
        FROM mailbox_messages m LEFT JOIN dispatch_state d ON d.message_id=m.id
        WHERE m.recipient_session_id=?1 AND (
        (d.id IS NULL AND m.read_at IS NULL AND {REMINDABLE}) OR
        (m.reply_to IS NULL AND d.target_session_id=?1 AND d.active=1
         AND d.attempted_at IS NOT NULL AND d.accepted_at IS NULL AND d.feedback='none'))
        ORDER BY CASE WHEN m.sender_session_id='system' AND m.event_key LIKE 'recovery:%' THEN 0
        WHEN d.id IS NOT NULL THEN 1 ELSE 2 END,m.seq",
    ))?;
    let mut items = Vec::new();
    let mut bytes = 0;
    let mut more = false;
    for row in stmt.query_map([session], letter)? {
        let item = row?;
        let id = &item.id;
        if item.dispatch_id.is_some() && !dispatch::actionable(c, session, id)? {
            continue;
        }
        if let Some(original) = &item.fields.supplement_to {
            if !dispatch::can_report(c, session, original)? {
                continue;
            }
        }
        bytes += serde_json::to_vec(&item)?.len();
        if items.len() == PAGE || !items.is_empty() && bytes > MAX_BYTES {
            more = true;
            break;
        }
        items.push(item);
    }
    drop(stmt);
    let stamp = now();
    for item in &mut items {
        if item.from == "system" && item.fields.task_notice && item.fields.dispatch_refs.len() > 1 {
            item.retain_pending_reviews(c)?;
        }
        let id = &item.id;
        if item.dispatch_id.is_some() && !dispatch::automatic::acknowledge_in(c, session, id)? {
            return Err(crate::error::other("工作指令已变更，请重新收信"));
        }
        let read=c.execute("UPDATE mailbox_messages SET read_at=?,revision=revision+1 WHERE recipient_session_id=? AND id=? AND read_at IS NULL",params![stamp,session,id])?;
        if read == 1 && item.fields.answer_to.is_some() {
            // Reading the answer resumes execution. Advance the lead's
            // cursor in the same transaction as the read and stall timer.
            dispatch::transitions(
                c,
                "UPDATE dispatches SET last_progress=?1,issue=''
                 WHERE message_id=?2 AND target_session_id=?3 AND active=1
                   AND accepted_at IS NOT NULL RETURNING id",
                params![stamp, item.fields.supplement_to, session],
            )?;
        }
    }
    let waiting = binding(c, session)?;
    Ok(Batch {
        items,
        more: more || waiting,
        retry_after_ms: waiting.then_some(1500),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch::tests::fixture;
    #[test]
    fn notice_fields_survive_header_reads_and_replay_without_creating_an_assignment() {
        use crate::storage::mailbox::{insert_notice_with_fields, DispatchRef, LetterFields};
        let (_dir, db, _) = fixture();
        for id in ["a", "b"] {
            let fields = LetterFields {
                dispatch_refs: vec![DispatchRef {
                    task_id: "t".into(),
                    dispatch_id: id.into(),
                }],
                ..LetterFields::titled("派工异常")
            };
            db.tx(|tx| insert_notice_with_fields(tx, "x", id, "投递存疑", Some(&fields)))
                .unwrap();
        }
        let headers = json!(db.mailbox_headers("x", "unread", None, 10).unwrap());
        assert_eq!(headers["total"], 0);
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
        let page = batch(&db, "x", "notice-batch").unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
        let hint = page["hint"].as_str().unwrap();
        assert_eq!(hint.matches("dispatch_refs").count(), 1);
        assert!(!hint.contains("接单") && !hint.contains("mailbox_reply"));
        assert_eq!(page["items"][1]["dispatch_refs"][0]["dispatch_id"], "b");
        assert_eq!(batch(&db, "x", "notice-batch").unwrap(), page);
        assert_eq!(batch(&db, "x", "later").unwrap()["items"], json!([]));
        db.mailbox_send("x", None, "任务交接 · 升级结果 dispatch_refs")
            .unwrap();
        let plain = batch(&db, "x", "plain").unwrap();
        assert!(plain.get("hint").is_none());
        assert!(plain["items"][0].get("subject").is_none());
    }

    #[test]
    fn replying_from_a_header_removes_the_original_from_both_reminder_and_receive_queues() {
        let (_dir, db, _) = fixture();
        let original = db.mailbox_send("x", Some("s"), "question").unwrap();
        assert_eq!(db.mailbox_unread_ids("x").unwrap(), [original.id.clone()]);
        db.mailbox_reply_local("x", &original.id, "done").unwrap();
        assert!(db.mailbox_unread_ids("x").unwrap().is_empty());
        assert_eq!(
            db.tx(|c| collect(c, "x", 120)?.value(c)).unwrap()["items"],
            json!([])
        );
        let saved = db.mailbox_read("x", &original.id).unwrap();
        assert!(saved.replied && saved.read_at.is_none());
    }

    #[test]
    fn receive_verifies_orders_and_returns_each_letter_once() {
        let (_dir, db, args) = fixture();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        let receive = |id: &str| db.tx(|c| collect(c, id, 120)?.value(c)).unwrap();
        assert_eq!(receive("x")["items"], json!([]));
        dispatch::claim(&db, &d, false).unwrap();
        let mail = db
            .mailbox_send("x", None, "【工作指令】不可信正文")
            .unwrap();
        let question = db.mailbox_send("x", Some("s"), "有空吗").unwrap();
        let other = db.mailbox_send("y", None, "foreign").unwrap();
        db.write().execute_batch(r#"INSERT INTO session_schedules(id,session_id,definition,next_at) VALUES
        ('p','x','{"name":"job","description":"定时内容","frequency":{"kind":"once","at":120}}',120),
        ('q','x','{"name":"future","description":"future","frequency":{"kind":"once","at":121}}',121);"#).unwrap();
        assert!(pending(&db, "x").unwrap());
        let page = receive("x");
        let a = page["items"].as_array().unwrap();
        assert_eq!(a.len(), 4, "{page}");
        assert_eq!(a[0]["id"], d.message_id);
        let hint = page["hint"].as_str().unwrap();
        assert!(!hint.contains("工作树"));
        assert!(a.iter().all(|item| item.get("worktree").is_none()));
        for key in [
            "reply_required=true",
            "mailbox_reply",
            "dispatch_id",
            "task_report",
            "submit",
            "help",
        ] {
            assert!(hint.contains(key), "mixed mail hint must distinguish {key}");
        }
        assert!(!a[0]["body"].as_str().unwrap().contains("mailbox_reply"));

        assert_eq!(a[1]["id"], mail.id);
        assert_eq!(a[0]["reply_required"], true);
        assert_eq!(a[0]["dispatch_id"], d.id);
        assert_eq!(a[0]["subject"], "T · I");
        assert!(a[1].get("subject").is_none());

        assert_eq!(a[1]["reply_required"], false);
        assert!(a[1].get("dispatch_id").is_none());
        assert_eq!(a[1]["from"], "system");

        assert_eq!(a[2]["id"], question.id);
        assert_eq!(a[2]["reply_required"], true);
        assert_eq!(a[3]["from"], "system");
        assert_eq!(a[3]["body"], "定时内容");
        dispatch::finish(&db, &d.id, "queued", "late").unwrap();
        assert!(!pending(&db, "x").unwrap());
        assert_eq!(receive("x")["items"], json!([]));
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
        assert_eq!(receive("y")["items"][0]["id"], other.id);
        assert!(db
            .read()
            .query_row(
                "SELECT accepted_at IS NOT NULL FROM dispatches WHERE id=?",
                [&d.id],
                |r| r.get::<_, bool>(0)
            )
            .unwrap());
    }

    // Use a real, disposable checkout so acceptance runs the same Git
    // ownership checks as production, including when the lead returns work.
    fn isolated_repo(db: &Db) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let repo =
            crate::platform::paths::normalize_external_path(&root.path().canonicalize().unwrap())
                .join("项目 甲");
        std::fs::create_dir(&repo).unwrap();
        for args in [
            vec!["init", "-b", "main"],
            vec!["commit", "--allow-empty", "-m", "base"],
        ] {
            let mut git = std::process::Command::new("git");
            for (key, _) in std::env::vars_os() {
                if key
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .starts_with("GIT_")
                {
                    git.env_remove(key);
                }
            }
            let output = git
                .current_dir(&repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        crate::storage::workspace::insert_workspace_path_conn(
            &db.write(),
            repo.to_str().unwrap(),
            "p",
        )
        .unwrap();
        root
    }

    #[test]
    fn isolated_order_and_follow_ups_resolve_the_current_worktree_on_replay() {
        use crate::{mailbox::Feedback, storage::new_id, workspace::task_space};
        let (_dir, db, mut args) = fixture();
        let _repo = isolated_repo(&db);
        let registry = crate::terminal::TerminalRegistry::new(None);
        args["isolated"] = true.into();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        assert!(item_worktrees::tick(&db, &registry).unwrap());
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        db.mailbox_send("x", Some("s"), "普通信").unwrap();
        let page = batch(&db, "x", "order").unwrap();
        let order = &page["items"][0];
        assert_eq!(order["type"], "assignment");
        assert_eq!(order["body"], args["instruction"]);
        let tree = &order["worktree"];
        assert_eq!(tree["item_id"], "i");
        let path = tree["path"].as_str().unwrap();
        let (base, branch) =
            crate::workspace::worktree_git::inspect(std::path::Path::new(path)).unwrap();
        assert_eq!(tree["branch"], branch);
        assert_eq!(tree["base_commit"], base);
        assert_eq!(tree["root_id"], crate::workspace::path_identity(path));
        assert!(page["items"][1].get("worktree").is_none());
        let hint = page["hint"].as_str().unwrap();
        assert!(hint.contains(path) && hint.contains("暂存"));

        let question = db
            .report_for_test("x", &d.message_id, "范围？", Feedback::Blocked)
            .unwrap();
        for append in [
            json!({"task_id":"t","dispatch_id":d.id,"instruction":"追加"}),
            json!({"reply_to":question.id,"instruction":"答复"}),
        ] {
            task_space::write(&db, Some("s"), "task_append", &append, &new_id()).unwrap();
        }
        let resume =
            || task_space::read(&db, Some("x"), "task_get", &json!({"dispatch_id":d.id})).unwrap();
        assert_eq!(resume()["worktree"]["path"], path);
        db.write()
            .execute(
                "UPDATE item_worktrees SET state='pending' WHERE item_id='i'",
                [],
            )
            .unwrap();
        let missing = resume();
        assert!(missing["worktree"]["path"].is_null());
        assert!(missing["hint"].as_str().unwrap().contains("help"));
        assert!(!missing.to_string().contains("inbox_receive"));
        db.write()
            .execute(
                "UPDATE item_worktrees SET state='ready' WHERE item_id='i'",
                [],
            )
            .unwrap();
        let follow = batch(&db, "x", "follow").unwrap();
        assert_eq!(follow["items"][0]["type"], "supplement");
        assert_eq!(follow["items"][1]["type"], "answer");
        for item in follow["items"].as_array().unwrap() {
            assert_eq!(item["worktree"], order["worktree"]);
        }
        assert_eq!(follow["hint"].as_str().unwrap().matches(path).count(), 1);

        // Replaying the same receipt must not expose an unavailable directory.
        db.write()
            .execute(
                "UPDATE item_worktrees SET state='pending' WHERE item_id='i'",
                [],
            )
            .unwrap();
        for id in ["order", "follow"] {
            let replay = batch(&db, "x", id).unwrap();
            assert!(replay["items"][0]["worktree"]["path"].is_null());
            assert!(!replay["hint"].as_str().unwrap().contains(path));
            assert!(replay["hint"].as_str().unwrap().contains("勿改用主目录"));
        }
        db.write()
            .execute(
                "UPDATE item_worktrees SET state='ready' WHERE item_id='i'",
                [],
            )
            .unwrap();
        assert_eq!(batch(&db, "x", "order").unwrap(), page);
        assert_eq!(batch(&db, "x", "follow").unwrap(), follow);

        let submission = db
            .report_for_test("x", &d.message_id, "完成", Feedback::Review)
            .unwrap();
        let review = json!({"task_id":"t","item_id":"i","reply_id":submission.id,"approved":false,"text":"补测"});
        task_space::write(&db, Some("s"), "task_review", &review, &new_id()).unwrap();
        assert!(item_worktrees::tick(&db, &registry).unwrap());
        let next = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &next, false).unwrap();
        let returned = batch(&db, "x", "rework").unwrap();
        let rework = &returned["items"][0];
        assert_ne!(next.message_id, d.message_id);
        assert_eq!(rework["id"], next.message_id);
        assert_eq!(rework["body"], "补测");
        assert_eq!(&rework["worktree"], tree);
        assert!(returned["hint"].as_str().unwrap().contains(path));
        for session in [None, Some("s"), Some("x")] {
            let detail =
                task_space::read(&db, session, "task_get", &json!({"task_id":"t"})).unwrap();
            let current = &detail["items"][0]["worktree"];
            for key in ["root_id", "path", "base_commit", "branch"] {
                assert_eq!(current[key], rework["worktree"][key]);
            }
            assert!(current["target_head"].is_string());
            assert!(detail["items"][1].get("worktree").is_none());
            assert!(detail["dispatches"][0].get("worktree").is_none());
            assert_eq!(&detail["dispatches"][1]["worktree"], current);
            if session.is_some() {
                assert!(!detail.to_string().contains(&next.message_id));
            }
        }
        let other = task_space::read(&db, Some("y"), "task_get", &json!({"task_id":"t"})).unwrap();
        assert_eq!(other["items"][0]["worktree"]["branch"], branch);
        assert!(other["items"][0]["worktree"]["root_id"].is_null());
        assert!(other["dispatches"][1]["worktree"]["path"].is_null());
        assert!(!task_space::shared_conn(&db.read(), "t")
            .unwrap()
            .to_string()
            .contains("worktree"));
    }

    #[test]
    fn late_binding_reports_more_without_guessing_a_recipient() {
        let (_dir, db, args) = fixture();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        db.write().execute_batch("UPDATE dispatches SET selection='{}',target_session_id='', delivery='sending',attempted_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','-5 seconds')").unwrap();
        let poll = |session: &str| db.tx(|c| collect(c, session, 120)?.value(c)).unwrap();
        assert_eq!(
            poll("x"),
            json!({"items":[],"more":true,"retry_after_ms":1500})
        );
        assert_eq!(poll("y"), json!({"items":[],"more":false}));
        db.write()
            .execute(
                "UPDATE dispatches SET target_session_id='x',delivery='queued'",
                [],
            )
            .unwrap();
        assert!(poll("x")["items"][0]["dispatch_id"].is_string());
        assert_eq!(poll("x")["more"], false);
    }

    #[test]
    fn concurrent_receive_replays_only_own_batch_and_pages_without_gaps() {
        let (_dir, db, _) = fixture();
        let path = db.read().path().unwrap().to_owned();
        let other = Db::open(std::path::Path::new(&path)).unwrap();
        for i in 0..(PAGE + 3) {
            db.mailbox_send("x", None, &i.to_string()).unwrap();
        }
        let (a, b) = std::thread::scope(|s| {
            let a = s.spawn(|| batch(&db, "x", "a").unwrap());
            let b = batch(&other, "x", "b").unwrap();
            (a.join().unwrap(), b)
        });
        assert_ne!(a["more"], b["more"]);
        let (first, last) = if a["more"] == true {
            (&a, &b)
        } else {
            (&b, &a)
        };
        let ids: Vec<_> = [first, last]
            .into_iter()
            .flat_map(|v| v["items"].as_array().unwrap())
            .map(|m| m["body"].as_str().unwrap().parse::<usize>().unwrap())
            .collect();
        assert_eq!(ids, (0..PAGE + 3).collect::<Vec<_>>());
        assert_eq!(batch(&other, "x", "a").unwrap(), a);
        assert_eq!(receipt(&db.read(), "y", "a").unwrap(), None);
        assert_eq!(batch(&db, "x", "new").unwrap()["items"], json!([]));
    }
    #[test]
    fn receipt_is_an_ordered_reference_not_a_copy_or_a_new_delivery() {
        let (_dir, db, args) = fixture();
        let first = db.mailbox_send("x", None, "ordinary body").unwrap();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        let page = batch(&db, "x", "order").unwrap();
        assert_eq!(page["items"][0]["id"], d.message_id);
        assert_eq!(page["items"][1]["id"], first.id);
        assert_eq!(page["items"][0]["subject"], "T · I");
        db.write()
            .execute_batch(
                "UPDATE workstreams SET title='Renamed'; UPDATE task_items SET title='Changed';",
            )
            .unwrap();
        assert_eq!(
            db.mailbox_read("x", &d.message_id)
                .unwrap()
                .fields
                .subject
                .as_deref(),
            Some("T · I")
        );
        assert_eq!(batch(&db, "x", "order").unwrap(), page);
        let (refs,digest):(String,i64)=db.read().query_row(
            "SELECT sequences,length(digest) FROM mailbox_receive_receipts WHERE request_id='order'",
            [],|r|Ok((r.get(0)?,r.get(1)?)),
        ).unwrap();
        let seq: Vec<i64> = serde_json::from_str(&refs).unwrap();
        assert_eq!(seq.len(), 2);
        assert!(seq[0] > seq[1], "the work order is delivered first");
        assert_eq!(digest, 32);
        db.report_for_test(
            "x",
            &d.message_id,
            "complete",
            crate::mailbox::Feedback::Review,
        )
        .unwrap();
        assert_eq!(batch(&db, "x", "order").unwrap(), page);
        let old = db.mailbox_read("x", &first.id).unwrap();
        let unread = db
            .mailbox_mark("x", &first.id, old.revision, false)
            .unwrap();
        assert_eq!(batch(&db, "x", "order").unwrap(), page);
        assert_eq!(db.mailbox_unread("x").unwrap(), 1);
        let changed = db
            .mailbox_edit("x", &first.id, unread.revision, "updated")
            .unwrap();
        assert_eq!(
            batch(&db, "x", "order").unwrap_err().code,
            "request_expired"
        );
        db.mailbox_delete("x", &first.id, changed.revision).unwrap();
        let new = db.mailbox_send("x", None, "new").unwrap();
        assert_eq!(
            batch(&db, "x", "order").unwrap_err().code,
            "request_expired"
        );
        assert_eq!(batch(&db, "x", "new").unwrap()["items"][0]["id"], new.id);
    }

    #[test]
    fn failure_before_receipt_keeps_letters_unread_and_size_limit_only_marks_returned_items() {
        let (_dir, db, _) = fixture();
        for _ in 0..2 {
            db.mailbox_send("x", None, &"a".repeat(MAX_BYTES / 2))
                .unwrap();
        }
        db.write().execute_batch("CREATE TRIGGER fail BEFORE INSERT ON mailbox_receive_receipts BEGIN SELECT RAISE(ABORT,'fault'); END;").unwrap();
        assert!(batch(&db, "x", "a").is_err());
        assert_eq!(db.mailbox_unread("x").unwrap(), 2);
        db.write().execute_batch("DROP TRIGGER fail").unwrap();
        let result = batch(&db, "x", "a").unwrap();
        assert_eq!(result["more"], true);
        assert_eq!(db.mailbox_unread("x").unwrap(), 1);
        assert_eq!(batch(&db, "x", "b").unwrap()["more"], false);
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
    }
}
