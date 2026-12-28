//! Self-service prompts. Only dispatch_verified supplies the owning session.
//! The scheduler gate also protects a checked revision from a concurrent tick.
use super::*;
use crate::cli::{CliError, CliResult};
use rmcp::schemars::{self, JsonSchema};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::Emitter;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleCommand {
    List,
    Get { id: String },
    Create(PromptDefinition),
    Update(Update),
    Control(Control),
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub id: String,
    pub revision: String,
    pub definition: PromptDefinition,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub id: String,
    pub revision: String,
    pub action: Action,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Pause,
    Resume,
    Trigger,
    Delete,
}

impl ScheduleCommand {
    pub(crate) fn is_write(&self) -> bool {
        !matches!(self, Self::List | Self::Get { .. })
    }
    pub(crate) fn command(self) -> crate::cli::service::Command {
        crate::cli::service::Command::SessionControl {
            command: crate::session_control::ControlCommand::Schedule {
                operation: self,
                verified_session: None,
            },
        }
    }
}

// No appointment or project role is needed. Recheck the caller on the
// mutation's own SQLite snapshot, even after waiting on the scheduler gate.
pub(crate) fn require_active(conn: &Connection, session: &str) -> CliResult<()> {
    if active_session(conn, session)? {
        Ok(())
    } else {
        Err(crate::cli::access::denied())
    }
}

fn get(conn: &Connection, session: &str, id: &str) -> CliResult<Schedule> {
    let mut q = conn.prepare(
        "SELECT id,definition,next_at,last_at,last_result,finished
         FROM session_schedules WHERE session_id=? AND id=?",
    )?;
    let mut rows = q.query(params![session, id])?;
    let row = rows
        .next()?
        .ok_or_else(|| CliError::new("not_found", "当前会话没有这条普通指令"))?;
    Ok(read_schedule(row)?)
}

fn revision(row: &Schedule) -> CliResult<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(row)?)))
}

fn view(row: &Schedule, detail: bool) -> CliResult<Value> {
    let mut data = serde_json::to_value(row)?;
    data["revision"] = json!(revision(row)?);
    data["state"] = json!(if row.definition.frequency.is_none() {
        "manual"
    } else if row.finished {
        "finished"
    } else if row.next_at.is_some() {
        "enabled"
    } else {
        "paused"
    });
    if !detail {
        data["definition"]
            .as_object_mut()
            .unwrap()
            .remove("description");
    }
    Ok(data)
}

fn checked(conn: &Connection, session: &str, id: &str, expected: &str) -> CliResult<Schedule> {
    let row = get(conn, session, id)?;
    if revision(&row)? != expected {
        return Err(CliError::new(
            "revision_conflict",
            "指令已变化，请重新读取后再操作",
        ));
    }
    Ok(row)
}

pub(crate) fn dispatch(app: &AppHandle, session: &str, op: ScheduleCommand) -> CliResult<Value> {
    let scheduler = app.state::<Scheduler>();
    let _guard = scheduler.lock()?;
    let state = app.state::<AppState>();
    let db = &state.db;
    require_active(&db.read(), session)?;
    // Trigger emits its own notification when the worker records delivery.
    let write = op.is_write()
        && !matches!(
            &op,
            ScheduleCommand::Control(Control {
                action: Action::Trigger,
                ..
            })
        );
    let response = execute(
        db,
        session,
        op,
        || require_terminal(db, session),
        |id| worker::trigger_prompt(app, session, id),
    )?;
    if write {
        let _ = app.emit("session-schedules-changed", session);
    }
    Ok(response)
}

fn execute(
    db: &Db,
    session: &str,
    op: ScheduleCommand,
    terminal: impl FnOnce() -> Result<()>,
    trigger: impl FnOnce(&str) -> Result<String>,
) -> CliResult<Value> {
    use ScheduleCommand::*;
    match &op {
        List => {
            let items = session_schedules(db, session)?
                .iter()
                .map(|s| view(s, false))
                .collect::<CliResult<Vec<_>>>()?;
            return Ok(json!({"items":items}));
        }
        Get { id } => return view(&get(&db.read(), session, id)?, true),
        Control(self::Control {
            id,
            revision,
            action: Action::Trigger,
        }) => {
            checked(&db.read(), session, id, revision)?;
            terminal()?;
            require_active(&db.read(), session)?;
            let result = trigger(id)?;
            return Ok(json!({"id":id,"result":result}));
        }
        Update(p) => {
            // Match desktop editing: a paused prompt can be edited offline.
            let row = checked(&db.read(), session, &p.id, &p.revision)?;
            if row.next_at.is_some() || row.definition.frequency.is_none() {
                terminal()?;
            }
        }
        Control(c) if matches!(c.action, Action::Pause | Action::Delete) => {}
        _ => terminal()?,
    }
    let mut conn = db.write();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    require_active(&tx, session)?;
    let now = Utc::now().timestamp();
    let id = match op {
        Create(definition) => write_schedule(&tx, session, None, &definition, true, now)?,
        Update(p) => {
            let row = checked(&tx, session, &p.id, &p.revision)?;
            let enabled = row.next_at.is_some() || row.definition.frequency.is_none();
            write_schedule(&tx, session, Some(&p.id), &p.definition, enabled, now)?
        }
        Control(c) => {
            let row = checked(&tx, session, &c.id, &c.revision)?;
            match c.action {
                Action::Delete => {
                    delete_prompt_schedule(&tx, session, &c.id)?;
                    tx.commit()?;
                    return Ok(json!({"id":c.id,"deleted":true}));
                }
                Action::Pause | Action::Resume => {
                    if row.definition.frequency.is_none() {
                        return Err(CliError::new(
                            "invalid_arguments",
                            "手动指令没有定时触发设置",
                        ));
                    }
                    set_schedule_enabled(
                        &tx,
                        session,
                        &c.id,
                        matches!(c.action, Action::Resume),
                        now,
                    )?;
                }
                Action::Trigger => unreachable!(),
            }
            c.id
        }
        _ => unreachable!(),
    };
    let data = view(&get(&tx, session, &id)?, false)?;
    tx.commit()?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_up_survives_delivery_and_reopens_the_same_non_git_task() {
        use crate::workspace::{dispatch, task_space};
        let (_dir, db, _) = dispatch::tests::fixture();
        let write = |name, args| {
            task_space::write(&db, Some("s"), name, &args, &crate::storage::new_id()).unwrap()
        };
        let task =
            |actor| task_space::read(&db, actor, "task_get", &json!({"task_id":"t"})).unwrap();
        let schedule = |actor, def| {
            execute(
                &db,
                actor,
                ScheduleCommand::Create(def),
                || Ok(()),
                |_| unreachable!(),
            )
        };
        let mut def = PromptDefinition {
            task_id: Some("t".into()),
            name: "复查".into(),
            description: "实际跟进提示词".into(),
            frequency: None,
        };
        assert!(schedule("s", def.clone()).is_err());
        let deadline = Utc::now().timestamp() + 600;
        def.frequency = Some(Frequency::Once { at: deadline });
        assert!(schedule("x", def.clone()).is_err());
        let saved = schedule("s", def.clone()).unwrap();
        assert_eq!(saved["definition"]["task_id"], "t");
        for item in ["i", "j"] {
            write(
                "item_update",
                json!({"task_id":"t","item_id":item,"revision":1,"status":"completed"}),
            );
        }
        let result = write(
            "task_close",
            json!({"task_id":"t","version":1,"conclusion":"首次交付"}),
        );
        assert!(!result["hint"].as_str().unwrap().contains("schedule_create"));
        let list = task_space::read(
            &db,
            Some("s"),
            "task_list",
            &json!({"mine":true,"status":"completed","limit":1}),
        )
        .unwrap();
        assert_eq!(list["items"][0]["id"], "t");
        assert_eq!(task(None)["follow_ups"][0]["next_at"], deadline);
        assert_eq!(task(Some("s"))["follow_ups"][0]["id"], saved["id"]);
        assert!(task(Some("x")).get("follow_ups").is_none());
        assert!(!task(None).to_string().contains("实际跟进提示词"));
        assert_eq!(db.tx(|c| worker::deliver_due(c, "s", deadline)).unwrap(), 1);
        let receive = || crate::mailbox::receive::batch(&db, "s", "check-follow-up").unwrap();
        let batch = receive();
        assert_eq!(batch, receive());
        let letter = &batch["items"][0];
        assert_eq!(letter["type"], "task_notice");
        assert_eq!(letter["body"], "实际跟进提示词");
        assert_eq!(letter["refs"][0]["id"], "t");
        let closed = task(Some("s"));
        assert_eq!(closed["status"], "completed");
        assert!(closed.get("follow_ups").is_none());
        let args = json!({"task_id":"t","version":closed["version"],"status":"active"});
        assert!(task_space::write(&db, Some("x"), "task_update", &args, "foreign").is_err());
        let reopened = write("task_update", args);
        let current = task(Some("s"));
        assert_eq!(current["conclusion"], "首次交付");
        assert_eq!(current["status"], "active");
        assert_eq!(current["hint"], reopened["hint"]);
        assert!(current["hint"].as_str().unwrap().contains("item_update"));
        write(
            "item_update",
            json!({"task_id":"t","item_id":"i","revision":2,"status":"active"}),
        );
        assert_eq!(task(Some("s"))["counts"]["active"], 1);
        let future = schedule("s", def).unwrap();
        write(
            "task_transfer",
            json!({"task_id":"t","version":current["version"],"lead_session_id":"x","text":"交接"}),
        );
        let row = get(&db.read(), "s", future["id"].as_str().unwrap()).unwrap();
        assert_eq!(row.next_at, None);
        assert!(set_schedule_enabled(&db.write(), "s", &row.id, true, deadline - 100).is_err());
        assert_eq!(db.tx(|c| worker::deliver_due(c, "s", deadline)).unwrap(), 0);
    }

    #[test]
    fn prompts_are_private_and_versioned() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("test.sqlite")).unwrap();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES ('s','codex','root','test','source'),('other','codex','other','test','other')", []).unwrap();
        let delivered = std::cell::Cell::new(0);
        let run = |session, op| {
            execute(
                &db,
                session,
                op,
                || Ok(()),
                |_| {
                    delivered.set(delivered.get() + 1);
                    Ok("已投递".into())
                },
            )
        };
        let mut definition = PromptDefinition {
            task_id: None,
            name: "核对".into(),
            description: "只显示在详情".into(),
            frequency: None,
        };
        let mut invalid = json!(definition);
        invalid["kind"] = json!("heartbeat");
        assert!(serde_json::from_value::<PromptDefinition>(invalid).is_err());
        let manual = run("s", ScheduleCommand::Create(definition.clone())).unwrap();
        let id = manual["id"].as_str().unwrap().to_owned();
        let get = |id: &str| ScheduleCommand::Get { id: id.into() };
        let control = |id: &str, row: &Value, action| {
            ScheduleCommand::Control(Control {
                id: id.into(),
                revision: row["revision"].as_str().unwrap().into(),
                action,
            })
        };
        assert_eq!(manual["state"], "manual");
        assert_eq!(
            run("s", ScheduleCommand::List).unwrap()["items"],
            json!([manual])
        );
        assert!(manual["definition"].get("description").is_none());
        assert_eq!(
            run("s", get(&id)).unwrap()["definition"]["description"],
            definition.description
        );
        assert_eq!(
            run("other", ScheduleCommand::List).unwrap()["items"],
            json!([])
        );
        for (session, target) in [("s", "missing"), ("other", id.as_str())] {
            assert_eq!(run(session, get(target)).unwrap_err().code, "not_found");
            for action in [
                Action::Pause,
                Action::Resume,
                Action::Delete,
                Action::Trigger,
            ] {
                assert_eq!(
                    run(session, control(target, &manual, action))
                        .unwrap_err()
                        .code,
                    "not_found"
                );
            }
        }
        assert_eq!(delivered.get(), 0);
        assert_eq!(
            run("s", control(&id, &manual, Action::Pause))
                .unwrap_err()
                .code,
            "invalid_arguments"
        );
        definition.frequency = Some(Frequency::Interval { minutes: 30 });
        let timed = run(
            "s",
            ScheduleCommand::Update(Update {
                id: id.clone(),
                revision: manual["revision"].as_str().unwrap().into(),
                definition,
            }),
        )
        .unwrap();
        assert_eq!(timed["state"], "enabled");
        assert!(timed["next_at"].is_number());
        assert_eq!(
            run("s", control(&id, &manual, Action::Delete))
                .unwrap_err()
                .code,
            "revision_conflict"
        );
        // Archive after accepting the operation, before the write transaction.
        let revoked = execute(
            &db,
            "s",
            ScheduleCommand::Update(Update {
                id: id.clone(),
                revision: timed["revision"].as_str().unwrap().into(),
                definition: PromptDefinition {
                    task_id: None,
                    name: "过期请求".into(),
                    description: "不得保存".into(),
                    frequency: None,
                },
            }),
            || {
                db.write().execute(
                    "UPDATE sessions SET archived_at=? WHERE id='s'",
                    [crate::storage::now()],
                )?;
                Ok(())
            },
            |_| unreachable!(),
        );
        assert_eq!(revoked.unwrap_err().code, "permission_denied");
        assert_eq!(
            run("s", control(&id, &timed, Action::Delete))
                .unwrap_err()
                .code,
            "permission_denied"
        );
        db.write()
            .execute("UPDATE sessions SET archived_at=NULL WHERE id='s'", [])
            .unwrap();
        assert_eq!(run("s", get(&id)).unwrap()["revision"], timed["revision"]);
        let paused = run("s", control(&id, &timed, Action::Pause)).unwrap();
        assert_eq!(paused["state"], "paused");
        assert_eq!(
            run("s", control(&id, &timed, Action::Trigger))
                .unwrap_err()
                .code,
            "revision_conflict"
        );
        run("s", control(&id, &paused, Action::Trigger)).unwrap();
        assert_eq!(delivered.get(), 1);
        let enabled = run("s", control(&id, &paused, Action::Resume)).unwrap();
        assert_eq!(enabled["state"], "enabled");
        run("s", control(&id, &enabled, Action::Delete)).unwrap();
        assert_eq!(run("s", get(&id)).unwrap_err().code, "not_found");
    }
}
