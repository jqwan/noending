//! A desktop delegation is a user letter. Keep its immutable relationship
//! separate from the editable letter and its independent UUID.
use super::interactive::Mode;
use crate::{
    cli::{receipts, CliError, CliResult},
    error::{other, Result},
    storage::{mailbox::insert_event_with_id, new_id, Db},
    workspace::home::NoEndingHome,
};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Update => "update",
        Mode::Regenerate => "regenerate",
    }
}

pub(super) fn matches(db: &Db, mail: &str, kind: &str, target: &str, mode: Mode) -> Result<bool> {
    Ok(db.read().query_row(
        "SELECT EXISTS(SELECT 1 FROM summary_delegations d
        JOIN visible_mailbox_messages m ON m.id=d.message_id AND m.event_key=d.event_key
          AND m.recipient_session_id=d.recipient_session_id
        WHERE m.origin='user' AND d.message_id=?1 AND d.kind=?2 AND d.target_id=?3 AND d.mode=?4)",
        params![mail, kind, target, mode_name(mode)],
        |r| r.get(0),
    )?)
}

pub(crate) fn send(
    db: &Db,
    kind: &str,
    target: &str,
    mode: Mode,
    recipient: &str,
    request_id: &str,
) -> Result<bool> {
    if request_id.trim().is_empty() || request_id.len() > 128 {
        return Err(other("摘要委托请求编号无效"));
    }
    let (name, table) = match kind {
        "session" => ("会话摘要", "sessions"),
        "task" => ("任务摘要", "workstreams"),
        _ => return Err(other("未知摘要类型")),
    };
    let action = match mode {
        Mode::Update => "增量更新",
        Mode::Regenerate => "重新生成",
    };
    let mode = mode_name(mode);
    let event = format!("summary:{request_id}");
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let previous = tx
        .query_row(
            "SELECT kind=?2 AND target_id=?3 AND mode=?4 AND recipient_session_id=?5
        FROM summary_delegations WHERE event_key=?1",
            params![event, kind, target, mode, recipient],
            |r| r.get::<_, bool>(0),
        )
        .optional()?;
    match previous {
        Some(true) => return Ok(false),
        Some(false) => return Err(other("request_conflict: 摘要委托请求编号已用于其他操作")),
        None => {}
    }
    let mail = new_id();
    let body = format!(
        "请{action} NoEnding 中的{name}（目标类型 {kind}，目标 ID {target}，模式 {mode}）。\n\
         按 NoEnding Skill 读取材料，自行提取并核对保存回执。最终提交命令为\n\
         ne summary submit CONTEXT_ID --file FILE --delegation {mail} --from-session {recipient}\n\
         使用 MCP 时，在 summary_submit 中传入相同的 delegation 和 from_session。\
         无法完成时用同一委托提交 failed 和具体原因。"
    );
    if !tx.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id=?1)"),
        [target],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(other("摘要目标不存在"));
    }
    if kind == "task"
        && !crate::workspace::task_space::can_manage_task_conn(&tx, recipient, target)?
    {
        return Err(other("permission_denied: 任务摘要只能委托给当前负责会话"));
    }
    let (id, fresh) = insert_event_with_id(&tx, &mail, &event, recipient, None, &body)?;
    if !fresh || id != mail {
        return Err(other("request_conflict: 摘要委托与已有投递冲突"));
    }
    tx.execute("INSERT INTO summary_delegations(message_id,event_key,recipient_session_id,kind,target_id,mode)
        VALUES(?1,?2,?3,?4,?5,?6)",params![id,event,recipient,kind,target,mode])?;
    tx.commit()?;
    Ok(true)
}

#[derive(Serialize)]
pub(crate) struct Status {
    pub message_id: String,
    pub recipient: String,
    pub title: Option<String>,
    pub state: String,
    pub error: Option<String>,
}

pub(crate) fn latest(
    db: &Db,
    home: &NoEndingHome,
    kind: &str,
    target: &str,
) -> Result<Option<Status>> {
    if !matches!(kind, "session" | "task") {
        return Err(other("未知摘要类型"));
    }
    let mut status = db
        .read()
        .query_row(
            "SELECT m.id, m.recipient_session_id, s.title, m.read_at IS NOT NULL
         FROM visible_mailbox_messages m JOIN sessions s ON s.id = m.recipient_session_id
         JOIN summary_delegations d ON d.message_id=m.id AND d.event_key=m.event_key
            AND d.recipient_session_id=m.recipient_session_id
         WHERE d.kind=?1 AND d.target_id=?2 AND m.origin='user'
         ORDER BY m.seq DESC LIMIT 1",
            [kind, target],
            |row| {
                let read: bool = row.get(3)?;
                Ok(Status {
                    message_id: row.get(0)?,
                    recipient: row.get(1)?,
                    title: row.get(2)?,
                    state: if read { "read" } else { "delivered" }.into(),
                    error: None,
                })
            },
        )
        .optional()?;
    if let Some(s) = &mut status {
        let receipt = match receipts::show_at(&s.message_id, &receipt_path(home, &s.message_id)) {
            Ok(r) => r,
            Err(e) if e.code == "not_found" => return Ok(status),
            Err(e) if e.code == "request_interrupted" => {
                s.state = "interrupted".into();
                return Ok(status);
            }
            Err(e) => return Err(other(e)),
        };
        let response = &receipt["response"];
        s.state = match receipt["status"].as_str() {
            Some("running") => "submitting",
            Some("completed") if response["ok"] == true => {
                match response["data"]["status"].as_str() {
                    Some("updated") => "saved",
                    Some("no_change") => "no_change",
                    Some("skipped") => "skipped",
                    _ => return Err(other("摘要提交回执无效")),
                }
            }
            Some("completed")
                if matches!(
                    response["error"]["code"].as_str(),
                    Some("request_interrupted" | "internal_error")
                ) =>
            {
                "interrupted"
            }
            Some("completed") => {
                s.error = response["error"]["message"].as_str().map(str::to_owned);
                "failed"
            }
            _ => "interrupted",
        }
        .into();
    }
    Ok(status)
}

pub(crate) fn verify_recipient(db: &Db, mail: &str, actor: &str) -> CliResult<()> {
    let delivered: bool = db.read().query_row(
        "SELECT EXISTS(SELECT 1 FROM visible_mailbox_messages m
         JOIN summary_delegations d ON d.message_id=m.id AND d.event_key=m.event_key
            AND d.recipient_session_id=m.recipient_session_id
         WHERE m.id=?1 AND m.recipient_session_id=?2 AND m.origin='user')",
        params![mail, actor],
        |row| row.get(0),
    )?;
    if !delivered {
        return Err(CliError::new(
            "identity_mismatch",
            "这封摘要委托不属于当前会话或已被删除",
        ));
    }
    Ok(())
}

pub(super) fn receipt_path(home: &NoEndingHome, mail: &str) -> std::path::PathBuf {
    home.runtime_dir
        .join("summary-delegations")
        .join(format!("{:x}.json", Sha256::digest(mail)))
}
