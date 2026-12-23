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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mail_event: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    receive: bool,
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
    show_inner(
        id,
        &path(home, id, Some(session))?,
        Some((db, home, session)),
    )
}
pub(crate) fn show_at(id: &str, path: &std::path::Path) -> CliResult<Value> {
    show_inner(id, path, None)
}

fn mail_event(session: &str, id: &str) -> CliResult<String> {
    // The delivery key stays stable if someone reuses a request ID with
    // different arguments. The command and delivery digests detect conflicts.
    Ok(format!(
        "cli:{:x}",
        Sha256::digest(serde_json::to_vec(&(session, id))?)
    ))
}

// Only recover committed writes for the verified session and request.
fn recover(
    db: &crate::storage::Db,
    home: &NoEndingHome,
    session: &str,
    id: &str,
    receipt: &Receipt,
) -> CliResult<Option<Value>> {
    if receipt.receive {
        return Ok(crate::mailbox::receive::receipt(&db.read(), session, id)?);
    }
    if let Some(event) = &receipt.mail_event {
        if event != &mail_event(session, id)? {
            return Err(super::access::denied());
        }
        // Normal successes and rejected writes remain valid historical
        // receipts. An interrupted send must never trigger a second wake.
        return if receipt.result.is_some() {
            Ok(None)
        } else {
            Ok(db.mailbox_request_receipt(session, event)?)
        };
    }
    let Some(digest) = &receipt.task_digest else {
        return Ok(None);
    };
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    let row: Option<(String, String)> = tx
        .query_row(
            "SELECT task_id,result FROM task_space_requests
             WHERE actor=?1 AND request_id=?2 AND digest=?3",
            rusqlite::params![session, id, digest],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    // A successful transfer can revoke its own caller's task access. Return
    // only that caller's immutable delivery confirmation, never task content.
    if let Some((task, body)) = &row {
        let value: Value = serde_json::from_str(body)?;
        if value["handoff_sent"] == true
            && super::access::Access::from_conn(&tx, home, session)?.can_lead()
        {
            return Ok(Some(
                serde_json::json!({"task_id":task,"version":value["version"],
                "handoff_sent":true,"lead_session_id":value["lead_session_id"]}),
            ));
        }
    }
    // The on-disk envelope only gates retries. A successful task result
    // always comes from the same DB snapshot as the current authorization.
    if let Some(task) = row
        .as_ref()
        .map(|r| r.0.as_str())
        .or(receipt.task_id.as_deref())
    {
        if !super::access::Access::from_conn(&tx, home, session)?.task_details(task)
            || !crate::workspace::task_space::can_read_task_conn(&tx, session, task)?
        {
            return Err(super::access::denied());
        }
    }
    if row.is_none() && matches!(receipt.result, Some(Ok(_))) {
        return Err(super::access::denied());
    }
    Ok(row.map(|(_, s)| serde_json::from_str(&s)).transpose()?)
}

fn show_inner(
    id: &str,
    path: &std::path::Path,
    actor: Option<(&crate::storage::Db, &NoEndingHome, &str)>,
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
    if let Some((db, home, session)) = actor {
        if let Some(result) = recover(db, home, session, id, &receipt)? {
            receipt.result = Some(Ok(result));
        }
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
    let missing = || CliError::new("not_found", "没有匹配的分身启动记录");
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path(home, id, Some(session))?)
        .map_err(|_| missing())?;
    file_lock::try_lock(&file).map_err(|_| CliError::new("request_running", "启动请求仍在处理"))?;
    let receipt = read(&mut file)?;
    Ok((receipt.member_launch.ok_or_else(missing)?, receipt.result))
}

pub(super) struct Request<'a> {
    pub db: &'a crate::storage::Db,
    pub home: &'a NoEndingHome,
    pub session: &'a str,
    pub id: &'a str,
}

enum Recovery<'a> {
    Receive,
    Task {
        digest: String,
        task_id: Option<&'a str>,
    },
    Mail(&'a str),
}

pub(super) fn execute_receive(request: Request<'_>, command: &[u8]) -> CliResult<Value> {
    let Request {
        db,
        home,
        session,
        id,
    } = request;
    let batch = execute_record(
        &path(home, id, Some(session))?,
        command,
        None,
        Some((request, Recovery::Receive)),
        || crate::mailbox::receive::batch(db, session, id),
    )?;
    crate::background::recovery::delivered(db, home, session);
    Ok(batch)
}

pub(super) fn execute_task(
    request: Request<'_>,
    command: &[u8],
    digest: String,
    task_id: Option<&str>,
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    execute_record(
        &path(request.home, request.id, Some(request.session))?,
        command,
        None,
        Some((request, Recovery::Task { digest, task_id })),
        run,
    )
}

pub(crate) fn execute_mail(
    db: &crate::storage::Db,
    home: &NoEndingHome,
    id: &str,
    session: &str,
    command: &[u8],
    run: impl FnOnce(&str) -> CliResult<Value>,
) -> CliResult<Value> {
    let event = mail_event(session, id)?;
    execute_record(
        &path(home, id, Some(session))?,
        command,
        None,
        Some((
            Request {
                db,
                home,
                id,
                session,
            },
            Recovery::Mail(&event),
        )),
        || run(&event),
    )
}

fn execute_record(
    path: &std::path::Path,
    command: &[u8],
    member_launch: Option<uuid::Uuid>,
    recovery: Option<(Request<'_>, Recovery<'_>)>,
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
        if let Some((request, _)) = recovery {
            if let Some(value) = recover(
                request.db,
                request.home,
                request.session,
                request.id,
                &receipt,
            )? {
                return Ok(value);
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
        command_hash,
        result: None,
        task_id: None,
        task_digest: None,
        mail_event: None,
        receive: false,
    };
    match recovery {
        Some((_, Recovery::Task { digest, task_id })) => {
            receipt.task_digest = Some(digest);
            receipt.task_id = task_id.map(str::to_owned);
        }
        Some((_, Recovery::Receive)) => receipt.receive = true,
        Some((_, Recovery::Mail(event))) => receipt.mail_event = Some(event.to_owned()),
        None => {}
    }
    save(&mut file, &receipt)?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| {
        Err(CliError::new(
            "internal_error",
            "操作异常终止，请查询业务状态",
        ))
    });
    // The receipt was committed atomically with the read marks. Keep only
    // the request identity in the file, including across a post-commit crash.
    if receipt.receive && result.is_ok() {
        return result;
    }
    receipt.result = Some(result.clone());
    save(&mut file, &receipt)?;
    result
}
