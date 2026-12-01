//! A desktop delegation is a user letter. Its immutable ID binds the target,
//! mode and a unique delivery; the body remains editable like other mail.
use super::interactive::Mode;
use crate::{
    cli::{receipts, CliError, CliResult},
    error::{other, Result},
    storage::{mailbox::insert_message, new_id, Db},
    workspace::home::NoEndingHome,
};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

fn prefix(kind: &str, target: &str) -> String {
    format!(
        "summary-mail-{:x}-",
        Sha256::digest(format!("{kind}/{target}"))
    )
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Update => "update",
        Mode::Regenerate => "regenerate",
    }
}

pub(super) fn matches(mail: &str, kind: &str, target: &str, mode: Mode) -> bool {
    mail.strip_prefix(&format!("{}{}-", prefix(kind, target), mode_name(mode)))
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

pub(crate) fn send(db: &Db, kind: &str, target: &str, mode: Mode, recipient: &str) -> Result<()> {
    let (name, table) = match kind {
        "project" => ("项目摘要", "projects"),
        "session" => ("会话摘要", "sessions"),
        "task" => ("协作摘要", "workstreams"),
        _ => return Err(other("未知摘要类型")),
    };
    let action = match mode {
        Mode::Update => "增量更新",
        Mode::Regenerate => "重新生成",
    };
    let mode = mode_name(mode);
    let mail = format!("{}{mode}-{}", prefix(kind, target), new_id());
    let body = format!(
        "请{action} NoEnding 中的{name}（目标类型 {kind}，目标 ID {target}，模式 {mode}）。\n\
         按 NoEnding Skill 读取材料，自行提取并核对保存回执。最终提交命令为\n\
         ne summary submit CONTEXT_ID --file FILE --delegation {mail} --from-session {recipient}\n\
         使用 MCP 时，在 summary_submit 中传入相同的 delegation 和 from_session。\
         项目的子会话分批提交时省略这两个字段。无法完成时用同一委托提交 failed 和具体原因。"
    );
    db.tx(|tx| {
        if !tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id=?1)"),
            [target],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(other("摘要目标不存在"));
        }
        insert_message(tx, &mail, recipient, None, &body, false)
    })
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
    let mut status = db
        .read()
        .query_row(
            "SELECT m.id, m.recipient_session_id, s.title, m.read_at IS NOT NULL
         FROM mailbox_messages m JOIN sessions s ON s.id = m.recipient_session_id
         WHERE m.id GLOB ?1 AND m.sender_session_id IS NULL
         ORDER BY m.seq DESC LIMIT 1",
            [format!("{}*", prefix(kind, target))],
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
        "SELECT EXISTS(SELECT 1 FROM mailbox_messages
         WHERE id = ?1 AND recipient_session_id = ?2 AND sender_session_id IS NULL)",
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
