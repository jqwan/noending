//! Request receipts survive individual CLI invocations. A crash after a write
//! but before its receipt is complete is ambiguous, never permission to replay.
use super::{transport, CliError, CliResult};
use crate::{platform::file_lock, workspace::home::NoEndingHome};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    command_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    member_launch: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task_digest: Option<String>,
    result: Option<CliResult<Value>>,
}
fn path(home: &NoEndingHome, id: &str, session: Option<&str>) -> CliResult<PathBuf> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(CliError::new(
            "invalid_arguments",
            "请求编号需为 1～128 个字母、数字、短横线或下划线",
        ));
    }
    let mut directory = home.runtime_dir.join("cli-requests");
    if let Some(session) = session {
        directory = directory
            .join("sessions")
            .join(format!("{:x}", Sha256::digest(session.as_bytes())));
    }
    Ok(directory.join(format!("{:x}.json", Sha256::digest(id.as_bytes()))))
}
fn read(file: &mut File) -> CliResult<Receipt> {
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    serde_json::from_str(&text).map_err(|_| {
        CliError::new(
            "request_interrupted",
            "请求记录不完整，请核对业务状态，不要直接重复写入",
        )
    })
}
fn save(file: &mut File, receipt: &Receipt) -> CliResult<()> {
    file.seek(SeekFrom::Start(0))?;
    let bytes = serde_json::to_vec(receipt)?;
    file.write_all(&bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()?;
    Ok(())
}
pub(crate) fn show_for(
    db: &crate::storage::Db,
    home: &NoEndingHome,
    id: &str,
    session: &str,
) -> CliResult<Value> {
    let mut receipt = show_inner(id, &path(home, id, Some(session))?, Some((db, session)))?;
    // A completed item write carries a snapshot of *all* prior progress.
    // Require execution or full task details to read this snapshot. Leave the
    // stored result untouched for exact replay after restoration.
    let data = &receipt["response"]["data"];
    if let Some(task) = data["task_id"]
        .as_str()
        .filter(|_| data["details"].is_array())
    {
        let active = crate::workspace::task_items::can_execute(&db.read(), task, session)?;
        if !active && !super::access::Access::load(db, home, session)?.task_details(task) {
            receipt["response"]["data"] = Value::Null;
            receipt["response"]["data_withheld"] = json!(true);
        }
    }
    Ok(receipt)
}
pub(crate) fn show_at(id: &str, path: &std::path::Path) -> CliResult<Value> {
    show_inner(id, path, None)
}

// If the process died between SQLite commit and receipt sync, only accept an
// exact match for this session, request and task payload. Never rerun a write.
fn recover_task(
    db: &crate::storage::Db,
    session: &str,
    id: &str,
    digest: &str,
) -> CliResult<Option<Value>> {
    let body: Option<String> = db
        .read()
        .query_row(
            "SELECT result FROM task_space_requests WHERE actor=?1 AND request_id=?2 AND digest=?3",
            rusqlite::params![session, id, digest],
            |row| row.get(0),
        )
        .optional()?;
    Ok(body.map(|s| serde_json::from_str(&s)).transpose()?)
}

fn show_inner(
    id: &str,
    path: &std::path::Path,
    actor: Option<(&crate::storage::Db, &str)>,
) -> CliResult<Value> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                CliError::new("not_found", "请求记录不存在")
            } else {
                error.into()
            }
        })?;
    match file_lock::try_lock(&file) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            return Ok(json!({"request_id":id,"status":"running"}))
        }
        Err(error) => return Err(error.into()),
    }
    let mut receipt = read(&mut file)?;
    if let (None, Some(digest), Some((db, session))) =
        (&receipt.result, &receipt.task_digest, actor)
    {
        receipt.result = recover_task(db, session, id, digest)?.map(Ok);
    }
    Ok(
        json!({"request_id":id,"status":if receipt.result.is_some(){"completed"}else{"interrupted"},"response":receipt.result.map(super::envelope)}),
    )
}
pub(crate) fn execute_for(
    home: &NoEndingHome,
    id: &str,
    session: Option<&str>,
    command: &[u8],
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    execute_at(&path(home, id, session)?, command, run)
}
pub(crate) fn execute_at(
    path: &std::path::Path,
    command: &[u8],
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    execute_record(path, command, None, None, run)
}
pub(crate) fn execute_launch(
    home: &NoEndingHome,
    id: &str,
    session: &str,
    command: &[u8],
    member: Option<uuid::Uuid>,
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    execute_record(&path(home, id, Some(session))?, command, member, None, run)
}

pub(crate) fn member_launch(
    home: &NoEndingHome,
    id: &str,
    session: &str,
) -> CliResult<(uuid::Uuid, Option<CliResult<Value>>)> {
    let missing = || CliError::new("not_found", "没有匹配的成员启动记录");
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path(home, id, Some(session))?)
        .map_err(|_| missing())?;
    file_lock::try_lock(&file).map_err(|_| CliError::new("request_running", "启动请求仍在处理"))?;
    let receipt = read(&mut file)?;
    Ok((receipt.member_launch.ok_or_else(missing)?, receipt.result))
}

pub(super) fn execute_task(
    home: &NoEndingHome,
    db: &crate::storage::Db,
    session: &str,
    id: &str,
    command: &[u8],
    digest: String,
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    execute_record(
        &path(home, id, Some(session))?,
        command,
        None,
        Some((db, session, id, digest)),
        run,
    )
}

fn execute_record(
    path: &std::path::Path,
    command: &[u8],
    member_launch: Option<uuid::Uuid>,
    task: Option<(&crate::storage::Db, &str, &str, String)>,
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    transport::private_dir(path.parent().unwrap())?;
    let mut file = file_lock::exclusive(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::WouldBlock {
            CliError::new("request_running", "请求正在执行，请查询 request show")
        } else {
            error.into()
        }
    })?;
    let command_hash = format!("{:x}", Sha256::digest(command));
    if file.metadata()?.len() > 0 {
        let receipt = read(&mut file)?;
        if receipt.command_hash != command_hash {
            return Err(CliError::new(
                "request_conflict",
                "此请求编号已用于其他操作",
            ));
        }
        if let (None, Some(saved), Some((db, session, id, digest))) =
            (&receipt.result, &receipt.task_digest, task)
        {
            if saved == &digest {
                if let Some(value) = recover_task(db, session, id, &digest)? {
                    return Ok(value);
                }
            }
        }
        return receipt.result.unwrap_or_else(|| {
            Err(CliError::new(
                "request_interrupted",
                "上次请求未确认完成，请核对业务状态，不要直接重复写入",
            ))
        });
    }
    let mut receipt = Receipt {
        member_launch,
        task_digest: task.map(|(_, _, _, digest)| digest),
        command_hash,
        result: None,
    };
    save(&mut file, &receipt)?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| {
        Err(CliError::new(
            "internal_error",
            "操作异常终止，请查询业务状态",
        ))
    });
    receipt.result = Some(result.clone());
    save(&mut file, &receipt)?;
    result
}
