//! The actor and request ID reserve one operation across all CLI/MCP writers.
//! Recover committed domain results by reference. An intent without evidence
//! is never permission to repeat a write, even after a process crash.
use super::{access::Access, transport, CliError, CliResult};
use crate::{platform::file_lock, storage::Db, workspace::home::NoEndingHome};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::ErrorKind,
    path::PathBuf,
};

mod file;
pub(crate) use file::{execute_at, show_at};

fn interrupted() -> CliError {
    CliError::new(
        "request_interrupted",
        "上次请求未确认完成，请核对业务状态，不要直接重复写入",
    )
}

fn invoke(run: impl FnOnce() -> CliResult<Value>) -> CliResult<CliResult<Value>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).map_err(|_| interrupted())
}

fn status(id: &str, result: Option<CliResult<Value>>) -> Value {
    json!({"request_id":id,"status":if result.is_some(){"completed"}else{"interrupted"},
        "response":result.map(super::envelope)})
}

pub(crate) fn mail_event(session: &str, id: &str) -> CliResult<String> {
    Ok(format!(
        "cli:{:x}",
        Sha256::digest(serde_json::to_vec(&(session, id))?)
    ))
}

pub(super) struct Request<'a> {
    pub db: &'a Db,
    pub home: &'a NoEndingHome,
    pub session: &'a str,
    pub id: &'a str,
}

struct Record {
    operation: String,
    digest: Vec<u8>,
    subject: Option<String>,
    result: Option<String>,
}

impl Request<'_> {
    fn validate(&self) -> CliResult<()> {
        if self.id.is_empty()
            || self.id.len() > 128
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(CliError::new(
                "invalid_arguments",
                "请求编号需为 1～128 个字母、数字、短横线或下划线",
            ));
        }
        Ok(())
    }

    // Only the winner of the database insert can create this short-lived
    // marker. The OS lock denotes liveness, never ownership of the key.
    fn marker(&self) -> PathBuf {
        let mut hash = Sha256::new();
        hash.update(self.session);
        hash.update([0]);
        hash.update(self.id);
        self.home
            .runtime_dir
            .join("cli-inflight")
            .join(format!("{:x}", hash.finalize()))
    }

    fn running(&self) -> CliResult<bool> {
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.marker())
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        match file_lock::try_lock(&file) {
            Ok(()) => Ok(false),
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(true),
            Err(e) => Err(e.into()),
        }
    }

    fn claim(
        &self,
        operation: &str,
        digest: &[u8],
        subject: Option<&str>,
    ) -> CliResult<Option<(File, tempfile::TempPath)>> {
        self.validate()?;
        let mut writer = self.db.write();
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let inserted = tx.execute(
            "INSERT INTO cli_requests(actor,request_id,operation,digest,subject)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(actor,request_id) DO NOTHING",
            params![self.session, self.id, operation, digest, subject],
        )?;
        if inserted == 0 {
            return Ok(None);
        }
        let path = self.marker();
        transport::private_dir(path.parent().unwrap())?;
        let lock = file_lock::exclusive(&path)?;
        let cleanup = tempfile::TempPath::try_from_path(path)?;
        tx.commit()?;
        Ok(Some((lock, cleanup)))
    }

    fn record(&self) -> CliResult<Record> {
        self.validate()?;
        self.db
            .read()
            .query_row(
                "SELECT operation,digest,subject,result FROM cli_requests
             WHERE actor=?1 AND request_id=?2",
                [self.session, self.id],
                |row| {
                    Ok(Record {
                        operation: row.get(0)?,
                        digest: row.get(1)?,
                        subject: row.get(2)?,
                        result: row.get(3)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| CliError::new("not_found", "请求记录不存在"))
    }

    fn execute(
        &self,
        operation: &str,
        digest: &[u8],
        subject: Option<&str>,
        run: impl FnOnce() -> CliResult<Value>,
    ) -> CliResult<Value> {
        let Some(_guard) = self.claim(operation, digest, subject)? else {
            let record = self.record()?;
            if record.operation != operation || record.digest != digest {
                return Err(CliError::new(
                    "request_conflict",
                    "此请求编号已用于其他操作",
                ));
            }
            return self.replay(record)?.ok_or_else(interrupted)?;
        };
        let result = invoke(run)?;
        // A successful domain transaction already contains all replay evidence.
        // Never copy mail text, task results or a batch into the request index.
        if result
            .as_ref()
            .is_err_and(|e| e.code == "request_interrupted")
        {
            return result;
        }
        if result.is_err() || !by_reference(operation) {
            let saved = self.db.write().execute(
                "UPDATE cli_requests SET result=?3 WHERE actor=?1 AND request_id=?2",
                params![self.session, self.id, serde_json::to_string(&result)?],
            );
            if !matches!(saved, Ok(1)) {
                return Err(interrupted());
            }
        }
        result
    }

    fn replay(&self, mut record: Record) -> CliResult<Option<CliResult<Value>>> {
        if record.result.is_none() {
            if self.running()? {
                return Err(CliError::new(
                    "request_running",
                    "请求正在执行，请查询 request_get",
                ));
            }
            // A failure or external result may have committed during the probe.
            record = self.record()?;
        }
        let operation = record.operation.as_str();
        let subject = record.subject.as_deref();
        let stored = record
            .result
            .as_deref()
            .map(serde_json::from_str::<CliResult<Value>>)
            .transpose()?;
        if operation.starts_with("task:") {
            return self.task(subject, stored);
        }
        if operation == "mailbox_receive" {
            let conn = self.db.read();
            let tx = conn.unchecked_transaction()?;
            let access = Access::from_conn(&tx, self.home, self.session)?;
            access.require(access.active_session)?;
            let batch = crate::mailbox::receive::receipt(&tx, self.session, self.id)?;
            return Ok(batch.map(Ok).or(stored));
        }
        let access = Access::load(self.db, self.home, self.session)?;
        access.require(access.active_session)?;
        match operation {
            "mailbox_send" | "mailbox_reply" => {
                let event = mail_event(self.session, self.id)?;
                let sent = self.db.mailbox_request_receipt(self.session, &event)?;
                return Ok(sent.map(Ok).or(stored));
            }
            "resume" => super::authority::check_resume(
                self.db,
                self.home,
                &access,
                subject.ok_or_else(interrupted)?,
            )?,
            "start" => {
                super::authority::authorized_launch_directory(
                    self.db,
                    self.home,
                    &access,
                    subject.ok_or_else(interrupted)?,
                )?;
            }
            "start_agent" => {
                let target = member_id(subject)?;
                access.require(
                    access.active_agent
                        && crate::agent::own_launch_target(
                            self.db,
                            self.home,
                            self.session,
                            target,
                        )?
                        .is_some(),
                )?;
            }
            "peer_send" | "peer_reply" => {
                if matches!(stored, Some(Err(_))) {
                    return Ok(stored);
                }
                let event = mail_event(self.session, self.id)?;
                let Some(sent) = self.db.mailbox_request_receipt(self.session, &event)? else {
                    return Ok(None);
                };
                access.require(crate::remote::peers::can_replay_mail(
                    self.db,
                    self.home,
                    self.session,
                    sent["message_id"].as_str().ok_or_else(interrupted)?,
                    sent["session"].as_str().ok_or_else(interrupted)?,
                )?)?;
                return Ok(Some(Ok(sent)));
            }
            "idea_create" | "idea_update" | "schedule" | "upgrade_install" => {}
            _ => return Err(interrupted()),
        }
        Ok(stored)
    }

    fn task(
        &self,
        target: Option<&str>,
        stored: Option<CliResult<Value>>,
    ) -> CliResult<Option<CliResult<Value>>> {
        let conn = self.db.read();
        let tx = conn.unchecked_transaction()?;
        let access = Access::from_conn(&tx, self.home, self.session)?;
        access.require(access.can_lead())?;
        let Some(Ok(value)) = stored else {
            if let Some(task) = target {
                access.require(
                    access.task_details(task)
                        && crate::workspace::task_space::can_read_task_conn(
                            &tx,
                            self.session,
                            task,
                        )?,
                )?;
            }
            return Ok(stored);
        };
        let task = target.ok_or_else(interrupted)?;
        // Handoff revokes the sender's access to the task itself.
        if value["handoff_sent"] == true {
            return Ok(Some(Ok(json!({"task_id":task,"version":value["version"],
                "handoff_sent":true,"lead_session_id":value["lead_session_id"]}))));
        }
        access.require(
            access.task_details(task)
                && crate::workspace::task_space::can_read_task_conn(&tx, self.session, task)?,
        )?;
        Ok(Some(Ok(value)))
    }
}

fn by_reference(operation: &str) -> bool {
    operation.starts_with("task:")
        || matches!(
            operation,
            "idea_create"
                | "idea_update"
                | "mailbox_send"
                | "mailbox_reply"
                | "mailbox_receive"
                | "peer_send"
                | "peer_reply"
        )
}

pub(crate) fn show_for(db: &Db, home: &NoEndingHome, id: &str, session: &str) -> CliResult<Value> {
    let request = Request {
        db,
        home,
        session,
        id,
    };
    match request.replay(request.record()?) {
        Err(e) if e.code == "request_running" => Ok(json!({"request_id":id,"status":"running"})),
        result => Ok(status(id, result?)),
    }
}

pub(super) fn execute_idea(
    request: Request<'_>,
    command: &[u8],
    change: crate::workspace::ideas::Change,
) -> CliResult<Value> {
    use crate::workspace::ideas;
    let name = match change {
        ideas::Change::Create(_) => "idea_create",
        ideas::Change::Update(_) => "idea_update",
    };
    request.execute(name, &Sha256::digest(command), None, || {
        ideas::write(
            request.db,
            request.home,
            request.session,
            request.id,
            change,
        )
    })
}

// The RPC action and receipt key stay stable for connectors already running at upgrade.
// The public MCP entry is inbox_receive.
pub(super) fn execute_receive(request: Request<'_>, command: &[u8]) -> CliResult<Value> {
    request.execute("mailbox_receive", &Sha256::digest(command), None, || {
        crate::mailbox::receive::batch(request.db, request.session, request.id)
    })
}

pub(super) fn execute_task(
    request: Request<'_>,
    name: &str,
    digest: &[u8],
    task_id: Option<&str>,
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    request.execute(&format!("task:{name}"), digest, task_id, run)
}

pub(crate) fn execute_mail(
    db: &Db,
    home: &NoEndingHome,
    id: &str,
    session: &str,
    command: &[u8],
    run: impl FnOnce(&str) -> CliResult<Value>,
) -> CliResult<Value> {
    let event = mail_event(session, id)?;
    let payload: Value = serde_json::from_slice(command)?;
    let operation = match payload["action"].as_str() {
        Some("mailbox_send") => "mailbox_send",
        Some("mailbox_reply") => "mailbox_reply",
        _ => return Err(interrupted()),
    };
    Request {
        db,
        home,
        id,
        session,
    }
    .execute(operation, &Sha256::digest(command), None, || run(&event))
}

pub(crate) fn execute_for(
    db: &Db,
    home: &NoEndingHome,
    id: &str,
    session: Option<&str>,
    command: &[u8],
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    let session = session.ok_or_else(super::access::denied)?;
    let payload: Value = serde_json::from_slice(command)?;
    let operation = match payload["action"].as_str() {
        Some("mailbox_send") => "peer_send",
        Some("mailbox_reply") => "peer_reply",
        Some("session_control") => match payload["command"]["action"].as_str() {
            Some("schedule") => "schedule",
            Some("upgrade_install") => "upgrade_install",
            _ => return Err(interrupted()),
        },
        _ => return Err(interrupted()),
    };
    Request {
        db,
        home,
        id,
        session,
    }
    .execute(operation, &Sha256::digest(command), None, run)
}

pub(crate) fn execute_launch(
    db: &Db,
    home: &NoEndingHome,
    id: &str,
    session: &str,
    command: &[u8],
    member: Option<uuid::Uuid>,
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    let payload: Value = serde_json::from_slice(command)?;
    let control = &payload["command"];
    let member = member.map(|m| m.to_string());
    let (operation, subject) = match control["action"].as_str() {
        Some("start_agent") => ("start_agent", member.as_deref()),
        Some("start") => ("start", control["cwd"].as_str()),
        Some("resume") => ("resume", control["session"].as_str()),
        _ => return Err(interrupted()),
    };
    Request {
        db,
        home,
        id,
        session,
    }
    .execute(operation, &Sha256::digest(command), subject, run)
}

fn member_id(subject: Option<&str>) -> CliResult<uuid::Uuid> {
    subject
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CliError::new("not_found", "没有匹配的分身启动记录"))
}

pub(crate) fn member_launch(
    db: &Db,
    home: &NoEndingHome,
    id: &str,
    session: &str,
) -> CliResult<(uuid::Uuid, Option<CliResult<Value>>)> {
    let request = Request {
        db,
        home,
        id,
        session,
    };
    let record = request.record()?;
    let member = member_id(if record.operation == "start_agent" {
        record.subject.as_deref()
    } else {
        None
    })?;
    Ok((member, request.replay(record)?))
}
