//! Explicit remote business projection, not a desktop/CLI/MCP dispatch bridge.
use crate::{
    cli::{receipts, CliError, CliResult},
    commands::{self, AppState},
    domain::{SessionListItem, SessionListScope},
    storage::{Db, SessionFilter},
    terminal::{messaging::MessageDelivery, TerminalRegistry},
    workspace::home::NoEndingHome,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf};
use tauri::{AppHandle, Emitter, Manager};

use super::auth::digest;

fn err(code: &str, msg: &str) -> CliError {
    CliError::new(code, msg)
}
fn invalid() -> CliError {
    err("invalid_arguments", "请求参数无效。")
}
fn missing() -> CliError {
    err("not_found", "请求的记录不存在或不可用。")
}
fn rejected() -> CliError {
    err("operation_rejected", "当前状态不允许此操作，请在桌面检查。")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mail {
    request_id: String,
    body: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminalMessage {
    request_id: String,
    body: String,
    delivery: MessageDelivery,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    request_id: String,
}

fn decode<T: serde::de::DeserializeOwned>(body: &[u8]) -> CliResult<T> {
    serde_json::from_slice(body).map_err(|_| invalid())
}
fn request_path(home: &NoEndingHome, device: &str, request: &str) -> CliResult<PathBuf> {
    if [device, request]
        .iter()
        .any(|id| !uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == **id))
    {
        return Err(invalid());
    }
    Ok(home
        .runtime_dir
        .join("remote")
        .join("requests")
        .join(device)
        .join(format!("{}.json", digest(request))))
}
fn write_once(
    home: &NoEndingHome,
    device: &str,
    request: &str,
    command: &Value,
    execute: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    let path = request_path(home, device, request)?;
    receipts::execute_at(&path, &serde_json::to_vec(command)?, execute)
}

fn query_number(
    q: &HashMap<String, String>,
    name: &str,
    min: i64,
    max: i64,
) -> CliResult<Option<i64>> {
    match q.get(name) {
        None => Ok(None),
        Some(value) => value
            .parse::<i64>()
            .ok()
            .filter(|x| *x >= min && *x <= max)
            .map(Some)
            .ok_or_else(invalid),
    }
}
fn limit(q: &HashMap<String, String>, default: usize, max: i64) -> CliResult<usize> {
    Ok(query_number(q, "limit", 1, max)?
        .map(|x| x as usize)
        .unwrap_or(default))
}
fn query_allowed(q: &HashMap<String, String>, names: &[&str]) -> CliResult<()> {
    if q.keys().all(|key| names.contains(&key.as_str())) {
        Ok(())
    } else {
        Err(invalid())
    }
}
fn session_view(registry: &TerminalRegistry, row: &SessionListItem) -> Value {
    let terminal = registry.for_session(&row.id);
    json!({
        "id": row.id, "title": row.title, "agent": row.agent,
        "started_at":row.started_at,"last_conversation_at":row.last_conversation_at,
        "latest_message_seq":row.latest_message_seq,
        "project_id":row.project_id,"archived_at":row.archived_at,"last_activity_at":row.last_activity_at,
        "live":terminal.is_some(), "activity":terminal.map(|x|x.activity)
    })
}
fn session_page(
    db: &Db,
    registry: &TerminalRegistry,
    items: &[SessionListItem],
    check_resume: bool,
) -> CliResult<Value> {
    // Only the desktop's continuable filter asks for this costlier check.
    // Never send the raw error (which may include local paths).
    let states = if check_resume {
        let ids = items.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        crate::launcher::availability::terminal_resume_states(db, &ids).map_err(|_| rejected())?
    } else {
        HashMap::new()
    };
    Ok(json!(items
        .iter()
        .map(|row| {
            let mut view = session_view(registry, row);
            if let Some(state) = states.get(&row.id) {
                view["can_resume"] = json!(state.available || view["live"] == true);
            }
            view
        })
        .collect::<Vec<_>>()))
}
fn validate_mail(body: &str) -> CliResult<()> {
    if body.trim().is_empty() || body.len() > 16_384 {
        Err(err("invalid_arguments", "来信正文需非空且不超过 16 KiB。"))
    } else {
        Ok(())
    }
}
fn session_exists(db: &Db, id: &str) -> CliResult<crate::domain::Session> {
    db.get_session(id)
        .map_err(|_| rejected())?
        .ok_or_else(missing)
}
fn active_session(db: &Db, id: &str) -> CliResult<()> {
    if session_exists(db, id)?.is_archived() {
        return Err(rejected());
    }
    Ok(())
}
fn visible_project(db: &Db, id: &str) -> CliResult<crate::domain::Project> {
    db.get_project(id)
        .map_err(|_| rejected())?
        .filter(|p| p.visibility == "normal")
        .ok_or_else(missing)
}
fn mobile_event(device: &str, request: &str) -> String {
    format!("mobile:{device}:{request}")
}

// The delivery receipt commits with the letter, before the request file is
// completed. Only the originating device may recover this acknowledgement.
fn mail_receipt(db: &Db, device: &str, request: &str) -> CliResult<Option<Value>> {
    use rusqlite::OptionalExtension;
    db.read()
        .query_row(
            "SELECT message_id,created_at FROM mailbox_delivery_receipts WHERE k=?1",
            [mobile_event(device, request)],
            |r| Ok(json!({"message_id":r.get::<_,String>(0)?,"created_at":r.get::<_,String>(1)?})),
        )
        .optional()
        .map_err(|_| rejected())
}

fn safe_receipt(db: &Db, home: &NoEndingHome, device: &str, id: &str) -> CliResult<Value> {
    let path = request_path(home, device, id)?;
    if let Some(saved) = mail_receipt(db, device, id)? {
        return Ok(
            json!({"request_id":id,"status":"completed","response":{"ok":true,"data":saved}}),
        );
    }
    let mut receipt = match receipts::show_at(id, &path) {
        Ok(receipt) => receipt,
        Err(e) if e.code == "request_interrupted" => {
            return Ok(json!({"request_id":id,"status":"interrupted","response":null}))
        }
        Err(e) => return Err(e),
    };
    if receipt["response"]["error"]["code"] == "delivery_uncertain"
        || receipt["response"]["error"]["code"] == "internal_error"
    {
        receipt["status"] = json!("interrupted");
        receipt["response"] = Value::Null;
    } else if let Some(response) = receipt.get_mut("response").and_then(Value::as_object_mut) {
        response.remove("schema_version");
    }
    Ok(receipt)
}

fn read_history(
    db: &Db,
    id: &str,
    before: Option<i64>,
    after: Option<i64>,
    limit: i64,
) -> CliResult<Value> {
    let page = db
        .read_message_window(id, before, after, limit, false)
        .map_err(|_| rejected())?;
    let messages: Vec<_> = page
        .messages
        .into_iter()
        .map(|m| {
            json!({"id":m.message.id,"ordinal":m.ordinal,
    "role":m.message.role,"content":m.message.content,"ts":m.message.ts})
        })
        .collect();
    Ok(
        json!({"messages":messages,"generation":page.generation,"total":page.total,
    "tail_ordinal":page.tail_ordinal,"remaining":page.remaining,"next_before_ordinal":page.next_before_ordinal}),
    )
}

fn resume_prompt(db: &Db, id: &str) -> CliResult<Option<&'static str>> {
    Ok(db
        .has_unread_user_mail(id)
        .map_err(|_| rejected())?
        .then_some(crate::terminal::notifications::INCOMING_MAIL_REMINDER))
}
fn resume_existing(
    app: &AppHandle,
    db: &Db,
    registry: &TerminalRegistry,
    id: &str,
) -> CliResult<Value> {
    let session = session_exists(db, id)?;
    if session.is_archived() {
        return Err(rejected());
    }
    registry.bind_discovered(db);
    if registry.has_live(id) {
        return Ok(json!({"session_id":id,"already_live":true}));
    }
    let adapter = crate::adapters::adapter_for(session.agent);
    if !adapter.has_terminal_cli()
        || !matches!(
            adapter.continue_route(&session),
            crate::adapters::ResumeRoute::Terminal
        )
    {
        return Err(rejected());
    }
    let launcher = crate::launcher::SessionLauncher;
    let workspace = commands::launch_workspace(app);
    let mut prepared = launcher
        .prepare_resume_in(db, id, &workspace)
        .map_err(|_| rejected())?;
    // Revalidate the prepared route, never force a desktop-only format to PTY.
    if prepared.desktop_open.is_some() {
        return Err(rejected());
    }
    prepared.embedded = true;
    prepared.initial_message = resume_prompt(db, id)?.map(str::to_owned);
    let embedded = crate::launcher::EmbeddedSpawn {
        user_initiated: true,
        registry,
        reconnect: None,
        spawn: &crate::terminal::spawn_embedded,
    };
    // The shared reservation excludes concurrent desktop/remote Resume through
    // process spawn and registration. A live terminal is never restarted.
    launcher
        .launch_prepared_in(db, &prepared, &workspace, Some(&embedded))
        .map_err(|e| {
            if matches!(e, crate::error::AppError::AgentLaunchUncertain(_)) {
                err(
                    "delivery_uncertain",
                    "接续可能已启动，请核对原会话状态，不要重复接续。",
                )
            } else {
                rejected()
            }
        })?;
    crate::commands::ingestion::enqueue(
        app,
        crate::commands::ingestion::IngestScope::RefreshSession(id.to_string()),
    );
    Ok(json!({"session_id":id,"already_live":false}))
}

fn send_session_mail(
    db: &Db,
    home: &NoEndingHome,
    device: &str,
    id: &str,
    mail: &Mail,
    notify: impl FnOnce(),
) -> CliResult<Value> {
    let event = mobile_event(device, &mail.request_id);
    let persist = || {
        db.mailbox_send_remote_user(id, &mail.body, &event)
            .map_err(|e| {
                if matches!(&e, crate::error::AppError::Other(reason) if reason.starts_with("request_conflict:")) {
                    err("request_conflict", "此请求编号已用于其他信件")
                } else {
                    rejected()
                }
            })
    };
    let result = write_once(
        home,
        device,
        &mail.request_id,
        &json!(["session_mail", id, mail.body]),
        || {
            active_session(db, id)?;
            let (message_id, created_at, fresh) = persist()?;
            if fresh {
                notify();
            }
            Ok(json!({"message_id":message_id,"created_at":created_at}))
        },
    );
    if matches!(&result,Err(e) if matches!(e.code.as_str(),"request_interrupted"|"request_running"))
    {
        if let Some(saved) = mail_receipt(db, device, &mail.request_id)? {
            // The immutable delivery key exists. Reusing the mailbox operation
            // checks its original recipient and payload, even after edits.
            let (id, _, fresh) = persist()?;
            if !fresh && saved["message_id"] == id {
                return Ok(saved);
            }
        }
    }
    result
}

fn send_terminal_message(
    db: &Db,
    registry: &TerminalRegistry,
    home: &NoEndingHome,
    device: &str,
    id: &str,
    message: &TerminalMessage,
) -> CliResult<Value> {
    write_once(
        home,
        device,
        &message.request_id,
        &json!(["terminal_message", id, message.body, message.delivery]),
        || {
            active_session(db, id)?;
            let terminal = registry
                .for_session(id)
                .ok_or_else(|| err("operation_rejected", "终端未运行，请先接续原会话。"))?;
            registry
                .send_terminal_message(
                    db,
                    &terminal.terminal_id,
                    terminal.identity_revision,
                    &message.body,
                    message.delivery,
                )
                .map_err(|e| {
                    if matches!(e, crate::error::AppError::TerminalAwaitingIdentity) {
                        err("operation_rejected", &e.to_string())
                    } else if matches!(e, crate::error::AppError::Io(_)) {
                        err(
                            "delivery_uncertain",
                            "消息提交结果不确定，请核对终端输入和会话历史。",
                        )
                    } else {
                        err(
                            "operation_rejected",
                            "当前终端不能接收消息，请检查桌面终端。",
                        )
                    }
                })?;
            Ok(json!({"session_id": id}))
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch(
    app: &AppHandle,
    home: &NoEndingHome,
    device: &str,
    method: &str,
    path: &[&str],
    q: &HashMap<String, String>,
    body: &[u8],
    personal_contacts: Option<(&str, bool, &str)>,
) -> CliResult<Value> {
    let state = app.state::<AppState>();
    let db = &state.db;
    let registry = app.state::<TerminalRegistry>();
    match (method, path) {
        ("GET", ["personal-mail"]) => {
            query_allowed(q, &["target", "known"])?;
            super::peers::personal::outbox(
                db,
                home,
                device,
                q.get("target").map(String::as_str),
                q.get("known").map(String::as_str),
                personal_contacts.map(|(known, exclusions, checks)| {
                    (known, registry.list(), exclusions, checks)
                }),
            )
        }
        ("GET", ["directory-version"]) => {
            query_allowed(q, &[])?;
            super::history_search::directory_version(db, &registry)
        }
        ("GET", ["history-search"]) => {
            query_allowed(q, &["q", "session_id"])?;
            super::history_search::search(db, q)
        }
        ("GET", ["agents"]) => {
            query_allowed(q, &[])?;
            let profiles = crate::agent::board_profiles(db, home).map_err(|_| rejected())?;
            let conn = db.read();
            let tx = conn.unchecked_transaction().map_err(|_| rejected())?;
            let mut owned = tx.prepare(
                "SELECT id FROM workstreams WHERE owner_agent_id=?1 AND visibility='normal' ORDER BY updated_at DESC,id",
            ).map_err(|_|rejected())?;
            let mut rows = Vec::new();
            for profile in profiles {
                let Some(project) =
                    crate::storage::workspace::get_project_conn(&tx, &profile.project_id)
                        .map_err(|_| rejected())?
                else {
                    continue;
                };
                if project.visibility == "normal" {
                    let task_ids = owned
                        .query_map([profile.id.to_string()], |r| r.get::<_, String>(0))
                        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
                        .map_err(|_| rejected())?;
                    rows.push(json!({"id":profile.id,"name":project.name,
                        "project_id":project.id,"task_ids":task_ids}));
                }
            }
            Ok(json!(rows))
        }
        ("GET", ["running"]) => {
            query_allowed(q, &[])?;
            let mut live = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for terminal in registry.list().into_iter().filter(|t| t.live) {
                let Some(id) = terminal.session_id else {
                    continue;
                };
                if !seen.insert(id.clone()) {
                    continue;
                }
                let Some(row) = db.get_session(&id).map_err(|_| rejected())? else {
                    continue;
                };
                if row.is_archived() {
                    continue;
                }
                live.push(json!({"id":row.id,"title":row.title,"agent":row.agent,
                    "project_id":row.project_id,"archived_at":row.archived_at,
                    "last_activity_at":row.last_activity_at,"live":true,"activity":terminal.activity}));
            }
            Ok(json!(live))
        }
        ("GET", ["sessions"]) => {
            query_allowed(q, &["project_id", "limit", "offset", "resume"])?;
            let check_resume = match q.get("resume").map(String::as_str) {
                None => false,
                Some("1") => true,
                _ => return Err(invalid()),
            };
            let items = db
                .session_items_page(
                    SessionFilter {
                        project_id: q.get("project_id").cloned(),
                        agent: None,
                        scope: SessionListScope::default(),
                    },
                    Some(limit(q, 100, 200)?),
                    query_number(q, "offset", 0, i32::MAX as i64)?.unwrap_or_default() as usize,
                )
                .map_err(|_| rejected())?;
            session_page(db, &registry, &items, check_resume)
        }
        ("GET", ["sessions", id]) => {
            query_allowed(q, &[])?;
            let row = session_exists(db, id)?;
            let terminal = registry.for_session(id);
            let available = if terminal.is_some() {
                !row.is_archived()
            } else {
                crate::launcher::availability::terminal_resume_states(db, &[id.to_string()])
                    .map_err(|_| rejected())?
                    .get(*id)
                    .is_some_and(|state| state.available)
            };
            // The raw availability reason can contain workstation paths.
            let reason = (!available).then_some("当前会话不可在远程接续，请在桌面检查。");
            Ok(
                json!({"id":row.id,"title":row.title,"agent":row.agent,"project_id":row.project_id,
                "started_at":row.started_at,"last_conversation_at":row.last_conversation_at,
                "archived_at":row.archived_at,"last_activity_at":row.last_activity_at,"live":terminal.is_some(),
                "activity":terminal.map(|x|x.activity),"can_resume":available,"resume_reason":reason}),
            )
        }
        ("GET", ["sessions", id, "messages"]) => {
            query_allowed(q, &["before_ordinal", "after_ordinal", "limit"])?;
            session_exists(db, id)?;
            let before = query_number(q, "before_ordinal", 1, i64::MAX)?;
            let after = query_number(q, "after_ordinal", 0, i64::MAX)?;
            if before.is_some() && after.is_some() {
                return Err(invalid());
            }
            read_history(db, id, before, after, limit(q, 60, 200)? as i64)
        }
        ("GET", ["sessions", id, "mailbox"]) => {
            query_allowed(q, &["cursor", "limit"])?;
            session_exists(db, id)?;
            let page = db
                .mailbox_list_latest(
                    id,
                    "all",
                    query_number(q, "cursor", 1, i64::MAX)?,
                    limit(q, 50, 100)?,
                )
                .map_err(|_| rejected())?;
            let mut value = json!(page);
            super::peers::personal::label_inbox(home, &mut value);
            Ok(value)
        }
        ("POST", ["sessions", id, "mailbox"]) => {
            query_allowed(q, &[])?;
            let mail: Mail = decode(body)?;
            validate_mail(&mail.body)?;
            send_session_mail(db, home, device, id, &mail, || {
                let _ = app.emit("mailbox-changed", ());
                registry.kick_notifications("");
            })
        }
        ("POST", ["sessions", id, "terminal-message"]) => {
            query_allowed(q, &[])?;
            let message: TerminalMessage = decode(body)?;
            validate_mail(&message.body)?;
            send_terminal_message(db, &registry, home, device, id, &message)
        }
        ("POST", ["sessions", id, "resume"]) => {
            query_allowed(q, &[])?;
            let req: Resume = decode(body)?;
            write_once(
                home,
                device,
                &req.request_id,
                &json!(["resume", id]),
                || resume_existing(app, db, &registry, id),
            )
        }
        ("GET", ["projects"]) => {
            query_allowed(q, &[])?;
            let layer = app.state::<std::sync::Arc<crate::workspace::wiring::WorkspaceLayer>>();
            let cards =
                crate::commands::project::project_cards(db, layer.projection().policy(), home)
                    .map_err(|_| rejected())?;
            // Board filters need counts, never source paths or launch directories.
            Ok(json!(cards
                .into_iter()
                .filter(|p| p.visibility == "normal")
                .map(|p| json!({"id":p.id,"name":p.name,"kind":p.kind,
                    "path_count":p.path_count,"missing_path_count":p.missing_path_count,
                    "last_activity_at":p.last_activity_at.unwrap_or(p.updated_at)}))
                .collect::<Vec<_>>()))
        }
        ("GET", ["projects", id]) => {
            query_allowed(q, &[])?;
            let p = visible_project(db, id)?;
            Ok(json!({"id":p.id,"name":p.name}))
        }
        ("GET", ["tasks"]) => {
            query_allowed(q, &["project_id"])?;
            tasks(db, q.get("project_id").map(String::as_str))
        }
        ("GET", ["tasks", id]) => {
            query_allowed(q, &[])?;
            task_detail(db, id, None)
        }
        ("GET", ["tasks", id, "documents", doc]) => {
            query_allowed(q, &["version"])?;
            let version = q
                .get("version")
                .map(|v| v.parse::<u32>())
                .transpose()
                .map_err(|_| invalid())?;
            task_detail(db, id, Some((doc, version)))
        }
        ("GET", ["requests", id]) => {
            query_allowed(q, &[])?;
            safe_receipt(db, home, device, id)
        }
        _ => Err(missing()),
    }
}

fn tasks(db: &Db, project: Option<&str>) -> CliResult<Value> {
    let conn = db.read();
    let tx = conn.unchecked_transaction().map_err(|_| rejected())?;
    let mut ids = tx
        .prepare(
            "SELECT w.id FROM workstreams w
        WHERE w.visibility='normal' AND (?1 IS NULL OR EXISTS (
            SELECT 1 FROM workstream_projects wp JOIN projects p ON p.id=wp.project_id
            WHERE wp.workstream_id=w.id AND p.id=?1 AND p.visibility='normal'))
        ORDER BY w.updated_at DESC,w.id",
        )
        .map_err(|_| rejected())?;
    let mut tasks = Vec::new();
    for id in ids
        .query_map([project], |r| r.get::<_, String>(0))
        .map_err(|_| rejected())?
    {
        tasks.push(task_projection(&tx, &id.map_err(|_| rejected())?, false)?);
    }
    Ok(Value::Array(tasks))
}

fn select_fields(value: &Value, keys: &[&str]) -> Value {
    let mut row = json!({});
    for &key in keys {
        row[key] = value[key].clone();
    }
    row
}

fn task_projection(conn: &rusqlite::Connection, id: &str, detail: bool) -> CliResult<Value> {
    use crate::workspace::task_space;
    let task = if detail {
        task_space::shared_conn(conn, id)
    } else {
        task_space::overview(conn, id)
    }
    .map_err(|_| rejected())?;
    if task["visibility"] != "normal" {
        return Err(missing());
    }
    let mut result = select_fields(
        &task,
        &[
            "id",
            "title",
            "description",
            "conclusion",
            "status",
            "priority",
            "due_at",
            "created_at",
            "updated_at",
            "counts",
            "owner_agent_id",
            "owner_name",
            "lead_session_id",
        ],
    );
    let mut projects = conn
        .prepare(
            "SELECT p.id FROM workstream_projects wp
        JOIN projects p ON p.id=wp.project_id WHERE wp.workstream_id=?1 AND p.visibility='normal'
        ORDER BY p.id",
        )
        .map_err(|_| rejected())?;
    result["project_ids"] = json!(projects
        .query_map([id], |r| r.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|_| rejected())?);
    if !detail {
        return Ok(result);
    }
    result["items"] = Value::Array(
        task["items"]
            .as_array()
            .ok_or_else(rejected)?
            .iter()
            .map(|item| {
                select_fields(
                    item,
                    &[
                        "id",
                        "title",
                        "description",
                        "revision",
                        "status",
                        "blocked",
                        "conclusion",
                    ],
                )
            })
            .collect(),
    );
    result["dispatches"] = Value::Array(
        task["dispatches"]
            .as_array()
            .ok_or_else(rejected)?
            .iter()
            .map(|d| {
                select_fields(
                    d,
                    &[
                        "id",
                        "item_id",
                        "round",
                        "target_session_id",
                        "automatic",
                        "attempt",
                        "accepted_at",
                        "issue",
                        "delivery",
                        "feedback",
                        "conclusion",
                        "approved",
                        "active",
                        "stop_verified",
                        "created_at",
                        "updated_at",
                    ],
                )
            })
            .collect(),
    );
    Ok(result)
}

// Check the task and read its children in the same snapshot. Remote clients
// cannot pass arbitrary task commands, authors, file paths or access flags.
fn task_detail(db: &Db, id: &str, document: Option<(&str, Option<u32>)>) -> CliResult<Value> {
    let conn = db.read();
    let tx = conn.unchecked_transaction().map_err(|_| rejected())?;
    crate::storage::get_workstream_conn(&tx, id)
        .map_err(|_| rejected())?
        .filter(|t| t.visibility == "normal")
        .ok_or_else(missing)?;
    let docs = |query: Value| {
        crate::workspace::task_space::documents::read(&tx, id, &query, None, false)
            .map_err(|_| missing())
    };
    if let Some((doc, version)) = document {
        let value = docs(json!({"kind":"document","id":doc,"version":version}))?;
        return Ok(json!({"title":value["title"],"version":value["version"],"body":value["body"]}));
    }
    let mut documents = Vec::new();
    loop {
        let page = docs(json!({"kind":"documents","offset":documents.len(),"limit":100}))?;
        for d in page["items"].as_array().ok_or_else(rejected)? {
            documents.push(json!({"id":d["id"],"title":d["title"],"version":d["version"]}));
        }
        if page["more"] != true {
            break;
        }
    }
    let mut summary = task_projection(&tx, id, true)?;
    summary["documents"] = Value::Array(documents);
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn task_dispatch_status_preserves_unassigned_rounds_and_excludes_private_data() {
        use crate::workspace::{task_space, workstream::create_workstream};
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("noending.db")).unwrap();
        let task = create_workstream(&db, "派工", "", &[]).unwrap().id;
        let at = "2026-12-22T06:00:00Z";
        db.write()
            .execute(
                "INSERT INTO task_items(id,task_id,title,created_at,updated_at)
                 VALUES('item',?1,'检查',?2,?2)",
                rusqlite::params![task, at],
            )
            .unwrap();
        db.write()
            .execute(
                "INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,
                    target_session_id,project_id,task_version,native_id,tool,path_id,instruction,
                    message_id,proof,reason,active,created_at,updated_at)
                 VALUES('old',?1,'item',1,'local','lead','target','p',1,'','','','','old-mail','','',0,?2,?2),
                       ('auto',?1,'item',2,'local','lead','','p',1,'','','','私密原信','private-mail',
                        '私密证明','私密原因',1,?2,?2)",
                rusqlite::params![task, at],
            )
            .unwrap();
        db.write()
            .execute_batch(
                "DELETE FROM dispatch_control WHERE dispatch_id='old';
                 UPDATE dispatch_control SET automatic=1,attempt=2,issue='暂无可用会话'
                 WHERE dispatch_id='auto';",
            )
            .unwrap();
        let pending = task_detail(&db, &task, None).unwrap();
        let rounds = pending["dispatches"].as_array().unwrap();
        assert_eq!(rounds.len(), 2);
        assert_eq!(rounds[0]["id"], "old");
        assert_eq!(rounds[0]["automatic"], false);
        assert_eq!(rounds[0]["attempt"], 1);
        assert_eq!(rounds[0].get("accepted_at"), Some(&Value::Null));
        assert_eq!(rounds[0]["issue"], "");
        assert_eq!(
            rounds[1],
            json!({
                "id":"auto", "item_id":"item", "round":2, "target_session_id":"",
                "delivery":"queued", "feedback":"none", "active":true, "stop_verified":false,
                "created_at":at, "updated_at":at, "automatic":true, "attempt":2,
                "accepted_at":null, "issue":"暂无可用会话", "conclusion":"", "approved":null
            })
        );

        let accepted = "2026-12-22T06:02:00Z";
        db.write()
            .execute(
                "UPDATE dispatches SET target_session_id='worker',delivery='delivered' WHERE id='auto'",
                [],
            )
            .unwrap();
        db.write()
            .execute(
                "UPDATE dispatch_control SET accepted_at=?,issue='私密原信' WHERE dispatch_id='auto'",
                [accepted],
            )
            .unwrap();
        let local = task_space::read(
            &db,
            None,
            "dispatch_get",
            &json!({"task_id":task,"dispatch_id":"auto"}),
        )
        .unwrap();
        assert_eq!(local["instruction"], "私密原信");
        assert_eq!(local["message_id"], "private-mail");
        assert_eq!(local["accepted_at"], accepted);
        assert_eq!(local["automatic"], true);
        assert_eq!(local["issue"], "派工异常");
        let updated = task_detail(&db, &task, None).unwrap();
        let round = &updated["dispatches"][1];
        assert_eq!(round["accepted_at"], accepted);
        assert_eq!(round["target_session_id"], "worker");
        assert_eq!(round["issue"], "派工异常");
        assert!(!updated.to_string().contains("私密"));
    }

    #[test]
    fn task_documents_respect_the_visible_task_and_requested_version() {
        use crate::workspace::{task_space::write, workstream::create_workstream};
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        db.write()
            .execute(
                "INSERT INTO projects(id,name,created_at,updated_at)
            VALUES('p','Visible',?1,?1),('q','Hidden',?1,?1)",
                [crate::storage::now()],
            )
            .unwrap();
        let task = create_workstream(&db, "设计", "", &["p".into(), "q".into()])
            .unwrap()
            .id;
        db.write()
            .execute("UPDATE projects SET visibility='archived' WHERE id='q'", [])
            .unwrap();
        let other = create_workstream(&db, "审核", "", &[]).unwrap().id;
        let save = |action: Value| {
            write(
                &db,
                None,
                "document_save",
                &action,
                &crate::storage::new_id(),
            )
            .unwrap()
        };
        let result = save(json!({"task_id":task,"title":"说明","body":"初稿"}));
        let id = result["id"].as_str().unwrap();
        save(json!({"task_id":task,"id":id,"base_version":1,"title":"说明","body":"定稿"}));
        db.write()
            .execute(
                "INSERT INTO task_items(id,task_id,title,status,description,created_at,updated_at)
            VALUES('blocked',?1,'验证','active','远程测试',?2,?2)",
                rusqlite::params![task, crate::storage::now()],
            )
            .unwrap();
        db.write().execute("INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,target_session_id,
            project_id,task_version,native_id,tool,path_id,instruction,message_id,proof,created_at,updated_at)
            VALUES('dispatch',?1,'blocked',1,'local','sender','target','p',1,'native','codex','path','私密工作指令','private-mail','内部投递证明',?2,?2)",
            rusqlite::params![task,crate::storage::now()]).unwrap();
        db.write().execute_batch(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
             VALUES('sender','codex','native','test','test');
             INSERT INTO mailbox_messages(id,recipient_session_id,body,created_at)
             VALUES('00000000-0000-4000-8000-000000000001','sender','【受阻】硬件缺失','now');
             INSERT INTO dispatch_replies SELECT id,'dispatch',created_at,0 FROM mailbox_messages WHERE recipient_session_id='sender';
             UPDATE dispatches SET delivery='delivered',feedback='replied' WHERE id='dispatch';"
        ).unwrap();
        let summary = task_detail(&db, &task, None).unwrap();
        assert_eq!(summary["project_ids"], json!(["p"]));
        assert_eq!(tasks(&db, Some("p")).unwrap()[0]["id"], task);
        assert_eq!(tasks(&db, Some("q")).unwrap(), json!([]));
        assert_eq!(summary["counts"]["blocked"], 1);
        assert_eq!(summary["items"][0]["description"], "远程测试");
        assert_eq!(summary["items"][0]["blocked"], true);
        assert_eq!(summary["items"][0]["status"], "active");
        assert!(!summary.to_string().contains("硬件缺失"));
        assert_eq!(summary["dispatches"][0]["delivery"], "delivered");
        assert_eq!(summary["dispatches"][0]["stop_verified"], false);
        assert!(summary["dispatches"][0].get("verified_stop").is_none());
        let list = tasks(&db, None).unwrap();
        let listed = list
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == task)
            .unwrap();
        assert!(listed.get("items").is_none());
        assert_eq!(listed["counts"], summary["counts"]);
        assert!(listed.get("dispatches").is_none());
        for text in ["私密工作指令", "内部投递证明", "private-mail", "定稿"] {
            assert!(!list.to_string().contains(text));
            assert!(!summary.to_string().contains(text));
        }
        assert_eq!(
            summary["documents"][0],
            json!({"id":id,"title":"说明","version":2})
        );
        let version = Some((id, Some(1)));
        assert_eq!(
            task_detail(&db, &task, version).unwrap(),
            json!({"title":"说明","version":1,"body":"初稿"})
        );
        assert!(task_detail(&db, &other, version).is_err());
        db.write()
            .execute(
                "UPDATE workstreams SET visibility='archived' WHERE id=?1",
                [&task],
            )
            .unwrap();
        assert!(task_detail(&db, &task, version).is_err());
        assert!(task_detail(&db, &task, None).is_err());
        let visible = tasks(&db, None).unwrap();
        assert_eq!(visible.as_array().unwrap().len(), 1);
        assert_eq!(visible[0]["id"], other);
    }
    #[test]
    fn session_pages_follow_the_same_order_as_the_full_directory() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("noending.db")).unwrap();
        for name in ["a", "b", "c"] {
            db.upsert_logical_session_unchecked(
                crate::domain::AgentTool::Codex,
                name,
                Some(name),
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        }
        let all = db.list_session_items(Default::default(), None).unwrap();
        assert_eq!(all.len(), 3);
        let page = db
            .session_items_page(Default::default(), Some(2), 2)
            .unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].id, all[2].id);
        let registry = TerminalRegistry::new(None);
        let ordinary = session_page(&db, &registry, &page, false).unwrap();
        assert!(ordinary[0].get("can_resume").is_none());
        let filtered = session_page(&db, &registry, &page, true).unwrap();
        assert_eq!(filtered[0]["can_resume"], false);
        assert!(filtered[0].get("resume_reason").is_none());
        assert!(db
            .session_items_page(Default::default(), Some(2), 3)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn history_preserves_all_ingested_prose_and_generation_on_rewrite() {
        use crate::domain::{
            AgentTool, ParsedSessionMessage, SessionMessageRole, SourceCursorUpdate,
        };
        let root =
            std::env::temp_dir().join(format!("noending-remote-history-{}", uuid::Uuid::new_v4()));
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let (id, _) = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "synthetic-history",
                Some("合成历史"),
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let message = |id: &str, role: SessionMessageRole, text: &str| ParsedSessionMessage {
            source_message_id: Some(id.into()),
            role,
            ts: None,
            content: text.into(),
        };
        let cursor = |generation, start, end| SourceCursorUpdate {
            file_identity: "synthetic-source".into(),
            generation,
            byte_offset: end,
            last_seen_size: end,
            mtime: None,
            start_byte_offset: start,
            prefix_hash: String::new(),
        };
        db.commit_ingest(
            &id,
            &[
                message("u1", SessionMessageRole::User, "测试问题"),
                message("a1", SessionMessageRole::Assistant, "中间回复"),
                message("a2", SessionMessageRole::Assistant, "最终回复"),
            ],
            &cursor(0, 0, 100),
        )
        .unwrap();
        let latest = read_history(&db, &id, None, None, 2).unwrap();
        assert_eq!(latest["messages"][0]["content"], "中间回复");
        assert_eq!(latest["messages"][1]["content"], "最终回复");
        assert_eq!(latest["tail_ordinal"], 3);
        let older =
            read_history(&db, &id, latest["next_before_ordinal"].as_i64(), None, 2).unwrap();
        assert_eq!(older["messages"][0]["content"], "测试问题");
        db.commit_ingest(
            &id,
            &[message("u2", SessionMessageRole::User, "追加问题")],
            &cursor(0, 100, 200),
        )
        .unwrap();
        let delta = read_history(&db, &id, None, Some(3), 2).unwrap();
        assert_eq!(delta["generation"], latest["generation"]);
        assert_eq!(delta["messages"][0]["content"], "追加问题");
        db.commit_ingest(
            &id,
            &[message("u3", SessionMessageRole::User, "替换历史")],
            &cursor(1, 0, 100),
        )
        .unwrap();
        let changed = read_history(&db, &id, None, None, 2).unwrap();
        assert_ne!(changed["generation"], latest["generation"]);
        assert_eq!(changed["messages"][0]["content"], "替换历史");
        drop(db);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn session_mail_retry_persists_once_and_receipt_is_device_scoped() {
        use crate::domain::AgentTool;
        let root =
            std::env::temp_dir().join(format!("noending-remote-mail-{}", uuid::Uuid::new_v4()));
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let (id, _) = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "synthetic-native",
                Some("合成会话"),
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let device = uuid::Uuid::new_v4().to_string();
        let other_device = uuid::Uuid::new_v4().to_string();
        let request = uuid::Uuid::new_v4().to_string();
        let mail = Mail {
            request_id: request.clone(),
            body: "合成来信".into(),
        };
        assert_eq!(resume_prompt(&db, &id).unwrap(), None);
        let (sender, _) = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "synthetic-sender",
                Some("另一会话"),
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let session_mail = db.mailbox_send(&id, Some(&sender), "会话来信").unwrap();
        assert_eq!(resume_prompt(&db, &id).unwrap(), None);
        db.mailbox_delete(&id, &session_mail.id, session_mail.revision)
            .unwrap();

        let sent = send_session_mail(&db, &home, &device, &id, &mail, || {}).unwrap();
        assert_eq!(
            resume_prompt(&db, &id).unwrap(),
            Some(crate::terminal::notifications::INCOMING_MAIL_REMINDER)
        );
        let stored = db
            .mailbox_read(&id, sent["message_id"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            uuid::Uuid::parse_str(&stored.id).unwrap().to_string(),
            stored.id
        );
        assert_ne!(stored.id, request);
        assert_eq!(json!(stored)["origin"], "remote_user");
        db.mailbox_mark(&id, &stored.id, stored.revision, true)
            .unwrap();
        assert_eq!(resume_prompt(&db, &id).unwrap(), None);

        let replay = send_session_mail(&db, &home, &device, &id, &mail, || {
            panic!("a repeated send must not notify again")
        })
        .unwrap();
        assert_eq!(sent, replay);
        assert_eq!(
            db.mailbox_list_latest(&id, "all", None, 50).unwrap().total,
            1
        );
        assert!(db
            .mailbox_read(&id, sent["message_id"].as_str().unwrap())
            .unwrap()
            .sender_session_id
            .is_none());
        let different = Mail {
            request_id: request.clone(),
            body: "不同正文".into(),
        };
        assert_eq!(
            send_session_mail(&db, &home, &device, &id, &different, || {})
                .unwrap_err()
                .code,
            "request_conflict"
        );
        assert_eq!(
            safe_receipt(&db, &home, &other_device, &request)
                .unwrap_err()
                .code,
            "not_found"
        );
        drop(db);
        let db = Db::open(&home.db_path).unwrap();
        let receipt = safe_receipt(&db, &home, &device, &request).unwrap();
        assert_eq!(receipt["status"], "completed");
        assert_eq!(receipt["response"]["data"], sent);
        let path = request_path(&home, &device, &request).unwrap();
        std::fs::write(&path, b"{").unwrap();
        assert_eq!(
            safe_receipt(&db, &home, &device, &request).unwrap()["response"]["data"],
            sent
        );
        assert_eq!(
            send_session_mail(&db, &home, &device, &id, &different, || panic!(
                "no duplicate"
            ))
            .unwrap_err()
            .code,
            "request_conflict"
        );
        assert_eq!(
            send_session_mail(&db, &home, &device, &id, &mail, || panic!(
                "persisted replay must not notify"
            ))
            .unwrap(),
            sent
        );
        assert_eq!(
            db.mailbox_list_latest(&id, "all", None, 50).unwrap().total,
            1
        );
        let other = send_session_mail(&db, &home, &other_device, &id, &mail, || {}).unwrap();
        assert_ne!(other["message_id"], sent["message_id"]);
        assert_eq!(
            db.mailbox_list_latest(&id, "all", None, 50).unwrap().total,
            2
        );
        drop(db);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn remote_direct_message_does_not_create_mail_when_terminal_is_not_live() {
        use crate::domain::AgentTool;
        let root =
            std::env::temp_dir().join(format!("noending-remote-direct-{}", uuid::Uuid::new_v4()));
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let (id, _) = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "synthetic-direct",
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let registry = TerminalRegistry::new(None);
        let device = uuid::Uuid::new_v4().to_string();
        let message = TerminalMessage {
            request_id: uuid::Uuid::new_v4().to_string(),
            body: "直接消息".into(),
            delivery: MessageDelivery::Queue,
        };
        let result = send_terminal_message(&db, &registry, &home, &device, &id, &message);
        assert_eq!(result.unwrap_err().code, "operation_rejected");
        assert_eq!(db.mailbox_unread(&id).unwrap(), 0);
        let receipt = safe_receipt(&db, &home, &device, &message.request_id).unwrap();
        assert_eq!(receipt["status"], "completed");
        assert_eq!(receipt["response"]["ok"], false);
        assert_eq!(
            send_session_mail(
                &db,
                &home,
                &device,
                &id,
                &Mail {
                    request_id: message.request_id.clone(),
                    body: message.body.clone()
                },
                || {}
            )
            .unwrap_err()
            .code,
            "request_conflict"
        );
        assert_eq!(db.mailbox_unread(&id).unwrap(), 0);
        let changed = TerminalMessage {
            delivery: MessageDelivery::Steer,
            ..message
        };
        assert_eq!(
            send_terminal_message(&db, &registry, &home, &device, &id, &changed)
                .unwrap_err()
                .code,
            "request_conflict"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn uncertain_or_interrupted_receipts_never_replay_an_effect() {
        let root = std::env::temp_dir().join(format!(
            "noending-remote-uncertain-{}",
            uuid::Uuid::new_v4()
        ));
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        let device = uuid::Uuid::new_v4().to_string();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let first = uuid::Uuid::new_v4().to_string();
        let command = json!(["synthetic"]);
        let failure = write_once(&home, &device, &first, &command, || {
            Err(err("delivery_uncertain", "需核对"))
        })
        .unwrap_err();
        assert_eq!(failure.code, "delivery_uncertain");
        assert_eq!(
            safe_receipt(&db, &home, &device, &first).unwrap()["status"],
            "interrupted"
        );
        assert_eq!(
            write_once(&home, &device, &first, &command, || panic!(
                "uncertain must not replay"
            ))
            .unwrap_err()
            .code,
            "delivery_uncertain"
        );

        let second = uuid::Uuid::new_v4().to_string();
        let path = request_path(&home, &device, &second).unwrap();
        std::fs::write(path, b"{").unwrap(); // synthetic interrupted receipt
        assert_eq!(
            safe_receipt(&db, &home, &device, &second).unwrap()["status"],
            "interrupted"
        );
        assert_eq!(
            write_once(&home, &device, &second, &command, || panic!(
                "interrupted must not replay"
            ))
            .unwrap_err()
            .code,
            "request_interrupted"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn validated_request_ids_and_body() {
        assert!(validate_mail(" ").is_err());
        assert!(validate_mail("a").is_ok());
        assert!(validate_mail(&"a".repeat(16385)).is_err());
        assert!(query_number(
            &HashMap::from([("limit".into(), "1000".into())]),
            "limit",
            1,
            200
        )
        .is_err());
    }
}
