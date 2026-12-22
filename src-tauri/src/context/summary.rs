//! Validate session summary submissions and serialize writes to the same target.
use super::{invalid, query};
use crate::domain::SessionContextFields;
use crate::error::{other, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submission {
    pub reply: Value,
    pub results: HashMap<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionReply {
    Completed {},
    Skipped { reason: String },
    Failed { error: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryResult {
    summary: crate::domain::Summary,
}

pub fn parse_session_reply(raw: &str) -> Result<SessionReply> {
    let reply: SessionReply = serde_json::from_str(raw.trim())?;
    match &reply {
        SessionReply::Skipped { reason } if reason != "no_summary_content" => {
            return Err(other("未知跳过原因"))
        }
        SessionReply::Failed { error } if error.trim().is_empty() => {
            return Err(other("失败原因不能为空"))
        }
        _ => {}
    }
    Ok(reply)
}

pub(super) fn fields(
    conn: &Connection,
    id: &str,
    revision: i64,
    reply: &SessionReply,
    mut results: HashMap<String, Value>,
) -> Result<SessionContextFields> {
    let previous = query::session_summary(conn, id, revision)?.unwrap_or_default();
    let summary = match reply {
        SessionReply::Completed {} => {
            let value = results
                .remove(&format!("session-{id}"))
                .ok_or_else(|| invalid("缺少目标摘要"))?;
            let result: SummaryResult = serde_json::from_value(value).map_err(invalid)?;
            result
                .summary
                .validated_content()
                .map_err(invalid)?
                .resolve_extracted_ids(&previous)
                .map_err(invalid)?
        }
        SessionReply::Skipped { .. } => previous,
        SessionReply::Failed { .. } => return Err(invalid("失败的提取不能保存摘要")),
    };
    if !results.is_empty() {
        return Err(invalid("提交只能包含当前目标的结果"));
    }
    Ok(SessionContextFields { summary })
}

/// Different sessions may submit to the same target from separate processes.
pub(super) fn lock_target(root: &Path, target: &str) -> Result<std::fs::File> {
    use sha2::{Digest, Sha256};
    let directory = root.join(".locks");
    std::fs::create_dir_all(&directory)?;
    let name = format!("{:x}.lock", Sha256::digest(target.as_bytes()));
    Ok(crate::platform::file_lock::exclusive(
        &directory.join(name),
    )?)
}
