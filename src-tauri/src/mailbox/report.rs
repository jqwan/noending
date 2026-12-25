//! A worker addresses a verified round, never a caller-supplied recipient.
//! Only help and submission use the durable, idempotent mail transport.
use super::*;
use crate::workspace::{dispatch, task_progress};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

pub(crate) fn report(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    args: &Value,
    request: &str,
) -> CliResult<Value> {
    let dispatch = args["dispatch_id"].as_str().unwrap_or_default();
    let body = args["message"].as_str().unwrap_or_default();
    if !dispatch::valid_body(body) {
        return Err(CliError::new(
            "invalid_arguments",
            "请填写有效的工作反馈，最多 64 KiB",
        ));
    }
    let feedback = match args["action"].as_str() {
        Some("progress") => None,
        Some("help") => Some(Feedback::Blocked),
        Some("submit") => Some(Feedback::Review),
        _ => {
            return Err(CliError::new(
                "invalid_arguments",
                "action 仅支持 progress、help 或 submit",
            ))
        }
    };
    let original: String = db
        .read()
        .query_row(
            "SELECT message_id FROM dispatches WHERE id=? AND target_session_id=?",
            params![dispatch, session],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(crate::cli::access::denied)?;
    let result = if let Some(kind) = feedback {
        // The receipt lookup must precede the state checks: an identical
        // submit retry can arrive after the lead has already accepted it.
        let reply = Reply {
            reply_to: original.clone(),
            message: body.into(),
            reply_required: kind == Feedback::Blocked,
        };
        deliver_reply(db, home, session, reply, Some(kind), Some(request), || {})
    } else {
        task_progress::update(db, session, dispatch, body, request)
            .map_err(crate::cli::task_space::error)
    };
    if result.is_ok() && feedback == Some(Feedback::Review) {
        task_progress::clear_conn(&db.read());
    }
    result.map_err(|error| {
        if !matches!(error.code.as_str(), "invalid_state" | "operation_rejected") {
            return error;
        }
        let Ok(status) = report_status(db, session, dispatch, &original) else {
            return error;
        };
        let Some((status, lead)) = status else {
            return error;
        };
        let mut err = CliError::new(
            "invalid_state",
            format!(
                "{}。本轮状态为 {status}。补充说明请用 mailbox_send 联系负责人。",
                error.message.trim_start_matches("invalid_state: ")
            ),
        );
        err.details = Some(json!({"status":status,"lead_session_id":lead,"next":"mailbox_send"}));
        err
    })
}

fn report_status(
    db: &Db,
    session: &str,
    id: &str,
    original: &str,
) -> crate::error::Result<Option<(String, String)>> {
    let c = db.read();
    let row = c.query_row(
        "SELECT d.sender_session_id, d.active, d.approved, i.status, k.accepted_at IS NOT NULL, d.closure
         FROM dispatches d JOIN dispatch_control k ON k.dispatch_id=d.id
         LEFT JOIN task_items i ON i.id=d.item_id WHERE d.id=? AND d.target_session_id=?",
         params![id,session],
         |r| Ok((
             r.get::<_,String>(0)?,
             r.get::<_,bool>(1)?,
             r.get::<_,Option<bool>>(2)?,
             r.get::<_,Option<String>>(3)?,
             r.get::<_,bool>(4)?,
             r.get::<_,Option<String>>(5)?,
         )),
    ).optional()?;
    let Some((lead, active, approved, item, accepted, closure)) = row else {
        return Ok(None);
    };
    let status = if !active {
        match (approved, item.as_deref()) {
            (Some(true), _) => "completed",
            (Some(false), _) => "returned",
            (_, Some("cancelled")) => "cancelled",
            _ => closure.as_deref().unwrap_or("stopped"),
        }
    } else if dispatch::submitted(&c, original)? {
        "review"
    } else if !accepted {
        "pending"
    } else {
        "active"
    };
    Ok(Some((status.to_owned(), lead)))
}
