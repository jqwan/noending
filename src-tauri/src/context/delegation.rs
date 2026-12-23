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

pub(super) fn matches(db: &Db, mail: &str, target: &str, mode: Mode) -> Result<bool> {
    Ok(db.read().query_row(
        "SELECT EXISTS(SELECT 1 FROM summary_delegations d
        JOIN visible_mailbox_messages m ON m.id=d.message_id AND m.event_key=d.event_key
          AND m.recipient_session_id=d.recipient_session_id
        WHERE m.sender_session_id='system' AND m.peer_id IS NULL AND d.message_id=?1 AND d.target_id=?2 AND d.mode=?3)",
        params![mail, target, mode_name(mode)],
        |r| r.get(0),
    )?)
}

pub(crate) fn send(
    db: &Db,
    home: &NoEndingHome,
    target: &str,
    mode: Mode,
    recipient: &str,
    request_id: &str,
) -> Result<bool> {
    if request_id.trim().is_empty() || request_id.len() > 128 {
        return Err(other("摘要委托请求编号无效"));
    }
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
            "SELECT target_id=?2 AND mode=?3 AND recipient_session_id=?4
        FROM summary_delegations WHERE event_key=?1",
            params![event, target, mode, recipient],
            |r| r.get::<_, bool>(0),
        )
        .optional()?;
    match previous {
        Some(true) => return Ok(false),
        Some(false) => return Err(other("request_conflict: 摘要委托请求编号已用于其他操作")),
        None => {}
    }
    // A delegation delivers a letter, never additional summary permissions.
    let access = crate::cli::access::Access::from_conn(&tx, home, recipient).map_err(other)?;
    if !access.can_extract(crate::cli::service::Kind::Session, target) {
        return Err(other(
            "收件会话没有更新该摘要的权限，请选择本会话或有权访问的智能体会话",
        ));
    }
    if !crate::workspace::task_space::session_enabled(&tx, recipient)? {
        return Err(other("收件会话的运行工具未启用 NoEnding 官方插件"));
    }
    let mail = new_id();
    let body = format!(
        "请{action} NoEnding 中的会话摘要（会话 ID {target}，模式 {mode}）。\n\
         调用 workspace_tools guide=extraction 读取指南，提取摘要并核对保存回执。\n\
         用 workspace_write 调用 summary_submit，参数中指定 delegation={mail} 和 from_session={recipient}，外层传 request_id。\
         无法完成时用同一委托提交 failed 和具体原因。"
    );
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
        [target],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(other("摘要目标不存在"));
    }
    let (id, fresh) = insert_event_with_id(&tx, &mail, &event, recipient, None, &body)?;
    if !fresh || id != mail {
        return Err(other("request_conflict: 摘要委托与已有投递冲突"));
    }
    tx.execute(
        "INSERT INTO summary_delegations(message_id,event_key,recipient_session_id,target_id,mode)
        VALUES(?1,?2,?3,?4,?5)",
        params![id, event, recipient, target, mode],
    )?;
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

pub(crate) fn latest(db: &Db, home: &NoEndingHome, target: &str) -> Result<Option<Status>> {
    let mut status = db
        .read()
        .query_row(
            "SELECT m.id, m.recipient_session_id, s.title, m.read_at IS NOT NULL
         FROM visible_mailbox_messages m JOIN sessions s ON s.id = m.recipient_session_id
         JOIN summary_delegations d ON d.message_id=m.id AND d.event_key=m.event_key
            AND d.recipient_session_id=m.recipient_session_id
         WHERE d.target_id=?1 AND m.sender_session_id='system' AND m.peer_id IS NULL
         ORDER BY m.seq DESC LIMIT 1",
            [target],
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
         WHERE m.id=?1 AND m.recipient_session_id=?2 AND m.sender_session_id='system' AND m.peer_id IS NULL)",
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
