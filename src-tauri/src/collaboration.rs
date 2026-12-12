//! Collaboration room operations shared by the desktop, CLI and MCP: room
//! views, candidates with real wake capability, start/stop/coordinator, the
//! shared message sequence and read acknowledgement. The plan's authority
//! rules live here so every entry point enforces the same contracts.
use crate::cli::{CliError, CliResult};
use crate::storage::collaboration as store;
use crate::storage::Db;
use crate::workspace::home::NoEndingHome;
use rmcp::schemars;
use serde_json::{json, Value};

/// Connection freshness: a lease renewed within this window is connected.
const CONNECTED_WINDOW_SECS: i64 = 30;

fn parse_timestamp(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|t| t.with_timezone(&chrono::Utc))
}

fn connection_state(
    participation: Option<&store::CollaborationParticipation>,
    now: chrono::DateTime<chrono::Utc>,
) -> &'static str {
    match participation {
        None => "pending",
        Some(p) if p.left_at.is_some() => "left",
        Some(p) => match parse_timestamp(&p.last_heartbeat_at) {
            Some(beat) if (now - beat).num_seconds() <= CONNECTED_WINDOW_SECS => "connected",
            _ => "disconnected",
        },
    }
}

/// The full room view for one task: configuration, current run and one member
/// entry per selected session, composed from four storage projections.
pub(crate) fn room_view(db: &Db, task_id: &str) -> CliResult<Value> {
    let title = db
        .get_workstream(task_id)?
        .ok_or_else(|| CliError::new("not_found", "任务不存在"))?
        .title;
    let Some((room, run)) = db.collaboration_room_by_task(task_id)? else {
        return Ok(
            json!({"task_id":task_id,"title":title,"room":Value::Null,"run":Value::Null,"members":[]}),
        );
    };
    let now = chrono::Utc::now();
    let participations: Vec<store::CollaborationParticipation> = match &run {
        Some(run) => db.collaboration_participations_for_run(&run.id)?,
        None => vec![],
    };
    let run_id = run.as_ref().map(|r| r.id.clone());
    let run_members = match &run_id {
        Some(id) => db.collaboration_run_members(id)?,
        None => vec![],
    };
    let members = room
        .selected_members
        .iter()
        .map(|selected| {
            let participation = participations
                .iter()
                .find(|p| p.session_id == selected.session_id);
            let (wake_status, wake_error) = match (&run, &run_id) {
                (Some(_), Some(_)) => {
                    let member = run_members
                        .iter()
                        .find(|m| m.session_id == selected.session_id);
                    match member {
                        Some(m) => (json!(m.wake_status), m.wake_error.as_ref().map(|e| json!(e))),
                        None => (Value::Null, None),
                    }
                }
                _ => (Value::Null, None),
            };
            let (last_read_at, last_read_seq, unread_count, awaiting_since) = match &run_id {
                Some(run_id) => {
                    let read = db.collaboration_read_of(&room.id, &selected.session_id, run_id)?;
                    let unread = db.collaboration_unread_of(&room.id, run_id, &selected.session_id)?;
                    (
                        read.as_ref().map(|r| json!(r.read_at)).unwrap_or(Value::Null),
                        read.as_ref().map(|r| json!(r.through_seq)).unwrap_or(Value::Null),
                        json!(unread.count),
                        unread
                            .awaiting_since
                            .map(|at| json!(at))
                            .unwrap_or(Value::Null),
                    )
                }
                _ => (Value::Null, Value::Null, json!(0), Value::Null),
            };
            let session = db.get_session(&selected.session_id)?;
            Ok(json!({
                "session_id": selected.session_id,
                "title": session.as_ref().and_then(|s| s.title.as_deref()),
                "agent": session.as_ref().map(|s| s.agent),
                "project_id": session.as_ref().and_then(|s| s.project_id.as_deref()),
                "agent_id": crate::agent::session_agent_id(db, &selected.session_id)?,
                "wake_method": selected.wake_method,
                "wake_status": wake_status,
                "connection_state": connection_state(participation, now),
                "phase": participation.and_then(|p| p.phase.clone()).map(|p| json!(p)).unwrap_or(Value::Null),
                "phase_since": participation.and_then(|p| p.phase_since.clone()).map(|p| json!(p)).unwrap_or(Value::Null),
                "last_heartbeat_at": participation.map(|p| json!(p.last_heartbeat_at)).unwrap_or(Value::Null),
                "last_read_at": last_read_at,
                "last_read_seq": last_read_seq,
                "unread_count": unread_count,
                "awaiting_since": awaiting_since,
                "error": wake_error,
            }))
        })
        .collect::<CliResult<Vec<_>>>()?;
    Ok(json!({
        "task_id": task_id,
        "title": title,
        "room": room,
        "run": run,
        "members": members,
    }))
}

fn lead_appointments(
    catalog: crate::agent::TeamCatalog,
    task: &str,
) -> Vec<(Option<String>, uuid::Uuid)> {
    use crate::agent::TeamPositionKind::{ProjectLead, TaskLead};
    let mut leads = Vec::new();
    for position in catalog.teams.into_iter().flat_map(|team| team.positions) {
        let Some(target) = position.target_id else {
            continue;
        };
        let project = match position.kind {
            TaskLead if target == task => None,
            ProjectLead => Some(target),
            _ => continue,
        };
        leads.extend(
            position
                .members
                .into_iter()
                .map(|member| (project.clone(), member)),
        );
    }
    leads
}

/// Sessions in linked ordinary projects or current leads' archives, with available wake
/// modes. Terminal capability reuses the launcher's resume validation
/// (adapter support, source presence, install); desktop capability follows the
/// adapter's resume route.
pub(crate) fn candidates(
    db: &Db,
    home: &NoEndingHome,
    task_id: &str,
    cursor: Option<String>,
    limit: usize,
    project_id: Option<&str>,
    agent_id: Option<&str>,
    query: Option<&str>,
) -> CliResult<Value> {
    db.get_workstream(task_id)?
        .ok_or_else(|| CliError::new("not_found", format!("task {task_id} 不存在")))?;
    let leads = lead_appointments(crate::agent::list_teams(db, home)?, task_id);
    let page = db.collaboration_candidate_sessions_with_leads(
        task_id,
        cursor.as_deref(),
        limit,
        project_id,
        agent_id,
        query,
        &leads,
    )?;
    let states = crate::launcher::availability::terminal_resume_states(db, &page.items)?;
    let items = page
        .items
        .iter()
        .filter_map(|id| db.get_session(id).ok().flatten().map(|s| (id.clone(), s)))
        .map(|(id, session)| {
            let adapter = crate::adapters::adapter_for(session.agent);
            let archived = session.is_archived();
            let desktop = !archived
                && matches!(
                    adapter.desktop_resume_route(&session),
                    crate::adapters::ResumeRoute::Desktop(_)
                );
            let terminal = states.get(&id).cloned().unwrap_or(
                crate::launcher::availability::TerminalResumeState {
                    available: false,
                    reason: None,
                },
            );
            let mut modes = Vec::new();
            if !archived && terminal.available {
                modes.push(json!(store::WAKE_TERMINAL));
            }
            if desktop {
                modes.push(json!(store::WAKE_DESKTOP));
            }
            let reason = if modes.is_empty() {
                if archived {
                    Some("已归档的会话不能继续".to_string())
                } else {
                    terminal
                        .reason
                        .or_else(|| Some("这段对话暂时无法继续".to_string()))
                }
            } else {
                None
            };
            Ok(json!({
                "session_id": id,
                "title": session.title,
                "agent": session.agent.as_str(),
                "project_id": session.project_id,
                "agent_id": crate::agent::session_agent_id(db, &id)?,
                "wake_modes": modes,
                "unavailable_reason": reason,
            }))
        })
        .collect::<CliResult<Vec<_>>>()?;
    Ok(json!({"items":items,"next_cursor":page.next_cursor}))
}

pub(crate) struct StartParams {
    pub task_id: String,
    pub members: Vec<store::SelectedMember>,
    pub coordinator_session_id: Option<String>,
    pub expected_revision: Option<i64>,
    pub initial_message: Option<String>,
    pub request_id: String,
}
pub(crate) fn start(
    db: &Db,
    home: &NoEndingHome,
    params: StartParams,
) -> CliResult<store::CollaborationStartOutcome> {
    // A replay must be recognised BEFORE capability re-probing: the original
    // start succeeded once, so the same request returns that result even if a
    // member's CLI has since disappeared.
    let replay = db.collaboration_request_exists(&params.request_id)?;
    if !replay {
        // Revalidate the requested wake method against real capability; the
        // user picked from candidates, but the backend never trusts that.
        let states = crate::launcher::availability::terminal_resume_states(
            db,
            &params
                .members
                .iter()
                .map(|m| m.session_id.clone())
                .collect::<Vec<_>>(),
        )?;
        for member in &params.members {
            let session = db
                .get_session(&member.session_id)?
                .ok_or_else(|| CliError::new("not_found", "成员会话不存在"))?;
            let capable = match member.wake_method.as_str() {
                store::WAKE_TERMINAL => states.get(&member.session_id).is_some_and(|s| s.available),
                store::WAKE_DESKTOP => {
                    matches!(
                        crate::adapters::adapter_for(session.agent).desktop_resume_route(&session),
                        crate::adapters::ResumeRoute::Desktop(_)
                    )
                }
                _ => false,
            };
            if !capable {
                return Err(CliError::new(
                    "invalid_arguments",
                    format!(
                        "成员 {} 不支持所选的继续方式 {}",
                        member.session_id, member.wake_method
                    ),
                ));
            }
        }
    }
    // Keep the team snapshot stable through transactional admission.
    let _team_lock = (!replay).then(|| crate::agent::lock(home)).transpose()?;
    Ok(db.collaboration_start_with_leads(
        &params.task_id,
        &params.members,
        params.coordinator_session_id.as_deref(),
        params.expected_revision,
        params.initial_message.as_deref(),
        &params.request_id,
        || {
            if replay {
                return Err(crate::error::other("原开局请求已不可用，请刷新后重试。"));
            }
            Ok(lead_appointments(
                crate::agent::list_teams_locked(db, home)?,
                &params.task_id,
            ))
        },
    )?)
}

/// Every run-scoped operation answers only the room's CURRENT run: an old run
/// id is stale, a stopped run is over — both are `run_inactive`, never a
/// silent success that would leak into a newer run.
pub(crate) fn guard_current_run(db: &Db, room_id: &str, run_id: &str) -> CliResult<()> {
    let current = db
        .collaboration_current_run(room_id)?
        .ok_or_else(|| CliError::new("run_inactive", "协作室还没有任何运行"))?;
    if current.id != run_id {
        return Err(CliError::new(
            "run_inactive",
            "协作运行已更新，不能在旧运行上操作",
        ));
    }
    if current.status == "stopped" {
        return Err(CliError::new("run_inactive", "协作已停止"));
    }
    Ok(())
}

pub(crate) struct StopParams {
    pub room_id: String,
    pub run_id: String,
    pub expected_revision: Option<i64>,
    /// None = desktop user (always allowed). Some(session) = coordinator only.
    pub initiator_session_id: Option<String>,
    pub request_id: String,
}
pub(crate) fn stop(db: &Db, params: StopParams) -> CliResult<Value> {
    guard_current_run(db, &params.room_id, &params.run_id)?;
    if let Some(initiator) = &params.initiator_session_id {
        let room = db
            .collaboration_room_by_id(&params.room_id)?
            .ok_or_else(|| CliError::new("not_found", "协作室不存在"))?;
        if room.coordinator_session_id.as_deref() != Some(initiator.as_str()) {
            return Err(CliError::new(
                "operation_rejected",
                "只有当前负责人可以停止协作",
            ));
        }
    }
    if let Some(expected) = params.expected_revision {
        let room = db.collaboration_room_by_id(&params.room_id)?;
        if room.is_some_and(|room| room.revision != expected) {
            return Err(CliError::new(
                "operation_rejected",
                "协作室配置已被其他人修改，请刷新后重试",
            ));
        }
    }
    db.collaboration_stop(
        &params.room_id,
        &params.run_id,
        params.initiator_session_id.as_deref(),
        &params.request_id,
    )?;
    let task_id = db
        .collaboration_room_by_id(&params.room_id)?
        .map(|room| room.task_id)
        .unwrap_or_default();
    room_view(db, &task_id)
}

pub(crate) fn set_coordinator(
    db: &Db,
    room_id: &str,
    run_id: &str,
    session_id: Option<String>,
    expected_revision: i64,
    request_id: &str,
) -> CliResult<Value> {
    guard_current_run(db, room_id, run_id)?;
    db.collaboration_set_coordinator(
        room_id,
        run_id,
        session_id.as_deref(),
        expected_revision,
        request_id,
    )?;
    let task_id = db
        .collaboration_room_by_id(room_id)?
        .map(|room| room.task_id)
        .unwrap_or_default();
    room_view(db, &task_id)
}

pub(crate) fn send(
    db: &Db,
    room_id: &str,
    run_id: &str,
    body: &str,
    sender: &str,
    request_id: &str,
) -> CliResult<Value> {
    guard_current_run(db, room_id, run_id)?;
    let message = db.collaboration_send(room_id, run_id, Some(sender), body, request_id)?;
    Ok(json!(message))
}

pub(crate) fn messages(
    db: &Db,
    room_id: &str,
    run_id: Option<&str>,
    cursor: Option<String>,
    limit: usize,
) -> CliResult<Value> {
    let page = db.collaboration_messages_page(room_id, run_id, cursor.as_deref(), limit)?;
    Ok(json!(page))
}

/// CLI/MCP send contract. Attribution comes from the verified session.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomSend {
    pub room: String,
    pub run: String,
    pub message: String,
}
/// CLI/MCP stop contract: only the run's current coordinator may stop.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, rmcp::schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomStop {
    pub room: String,
    pub run: String,
}
pub(crate) fn room_view_by_room(db: &Db, room_id: &str) -> CliResult<Value> {
    let room = db
        .collaboration_room_by_id(room_id)?
        .ok_or_else(|| CliError::new("not_found", format!("协作室 {room_id} 不存在")))?;
    room_view(db, &room.task_id)
}

/// Heartbeat cadence and the disconnected window (plan §4): renew about every
/// 10s; 30s without a valid renewal means the connection is gone.
pub(crate) const BEAT_SECS: u64 = 10;

pub(crate) struct RoomJoin {
    pub room: String,
    pub run: String,
    pub holder: String,
    /// The concrete holder instance: an MCP server connection id, or the CLI
    /// resident kind. Reuse is bound to it, not just to the holder kind.
    pub holder_instance: String,
}
pub(crate) fn join(db: &Db, session: &str, p: RoomJoin) -> CliResult<Value> {
    guard_current_run(db, &p.room, &p.run)?;
    let cutoff =
        (chrono::Utc::now() - chrono::Duration::seconds(CONNECTED_WINDOW_SECS)).to_rfc3339();
    let outcome = db.collaboration_join(
        &p.room,
        &p.run,
        session,
        &p.holder,
        &p.holder_instance,
        &cutoff,
    )?;
    Ok(json!({
        "connection_id": outcome.connection_id,
        "session": session,
        // A reusing joiner must not spawn a second resident resource.
        "reused": outcome.reused,
        "role": outcome.role.map(|r| json!(r)).unwrap_or(Value::Null),
        "through_seq": outcome.through_seq,
        "beat_seconds": BEAT_SECS,
        "notice": if outcome.reused {
            "已复用现有参与连接：不要再起第二个监听进程，直接 room wait 取未读。"
        } else {
            "已加入：room wait 取未读；完整读完这一批再 ack 到已读 seq；空闲或 timeout 都继续 wait。"
        },
    }))
}

pub(crate) struct RoomAck {
    pub room: String,
    pub run: String,
    pub through_seq: i64,
}
pub(crate) fn ack(db: &Db, session: &str, p: RoomAck) -> CliResult<Value> {
    guard_current_run(db, &p.room, &p.run)?;
    let through = db.collaboration_ack(&p.room, &p.run, session, p.through_seq)?;
    Ok(json!({"through_seq": through}))
}

pub(crate) struct RoomLeave {
    pub room: String,
    pub run: String,
}
/// Leaving is member cleanup: allowed on a stopped run, idempotent, and it
/// never touches another run's participation.
pub(crate) fn leave(db: &Db, session: &str, p: RoomLeave) -> CliResult<Value> {
    db.collaboration_leave(&p.room, &p.run, session)?;
    Ok(json!({"left": true}))
}

pub(crate) struct RoomWait {
    pub room: String,
    pub run: String,
    pub timeout_seconds: Option<u64>,
    pub limit: usize,
}
/// Wait for the member's unread batch in the current run. Entry marks the
/// participation listening; handing out a batch marks it processing until the
/// next wait. A stopped run ends the wait with status=stopped instead of an
/// error, so every waiter learns about the stop.
pub(crate) fn room_wait(
    db: &Db,
    session: &str,
    p: RoomWait,
    authorize: impl Fn() -> CliResult<()>,
) -> CliResult<Value> {
    if !(1..=100).contains(&p.limit) {
        return Err(CliError::new("invalid_arguments", "limit 需在 1～100 之间"));
    }
    let current = db
        .collaboration_current_run(&p.room)?
        .ok_or_else(|| CliError::new("run_inactive", "协作室还没有任何运行"))?;
    if current.id != p.run {
        return Err(CliError::new(
            "run_inactive",
            "协作运行已更新，不能在旧运行上操作",
        ));
    }
    let entry = db
        .collaboration_participations_for_run(&p.run)?
        .into_iter()
        .find(|part| {
            part.session_id == session && part.left_at.is_none() && part.room_id == p.room
        });
    let entry_connection = match entry {
        Some(part) => part.id.clone(),
        None => return Err(CliError::new("join_required", "请先加入协作再等待消息")),
    };
    let deadline = p.timeout_seconds.map(|s| {
        std::time::Instant::now()
            .checked_add(std::time::Duration::from_secs(s))
            .ok_or_else(|| CliError::new("invalid_arguments", "timeout 超出可等待范围"))
    });
    let deadline = deadline.transpose()?;
    // Entry marks listening; a delivered batch marks processing. Both ride on
    // the entry connection so a superseded wait cannot repaint the new one.
    db.collaboration_set_phase(&entry_connection, Some("listening"))?;
    let mut fetch = || {
        authorize()?;
        db.collaboration_wait_page(&p.room, &p.run, session, p.limit)
            .map_err(CliError::from)
    };
    room_wait_loop(
        db,
        &p.room,
        &p.run,
        session,
        &entry_connection,
        &current.status,
        deadline,
        &mut fetch,
    )
}

fn room_wait_loop(
    db: &Db,
    room_id: &str,
    run_id: &str,
    session_id: &str,
    entry_connection: &str,
    entry_status: &str,
    deadline: Option<std::time::Instant>,
    fetch: &mut dyn FnMut() -> CliResult<store::CollaborationMessagesPage>,
) -> CliResult<Value> {
    if entry_status == "stopped" {
        return Ok(wait_value(
            "stopped",
            &store::CollaborationMessagesPage {
                items: vec![],
                next_cursor: None,
                latest_seq: 0,
            },
        ));
    }
    loop {
        crate::platform::cancellation::check().map_err(CliError::from)?;
        // Liveness first: a deleted room, task or session must end the wait.
        let room_alive = db.collaboration_room_by_id(room_id)?.is_some();
        let session_alive = db.get_session(session_id)?.is_some();
        if !room_alive || !session_alive {
            return Err(CliError::new(
                "not_found",
                "协作室或成员会话已删除，等待结束",
            ));
        }
        let Some(current) = db.collaboration_current_run(room_id)? else {
            return Err(CliError::new("not_found", "协作运行不存在，等待结束"));
        };
        if current.id != run_id {
            // A newer run replaced ours; the old wait has nothing to serve.
            return Err(CliError::new(
                "run_inactive",
                "协作运行已更新，不能在旧运行上操作",
            ));
        }
        if current.status == "stopped" {
            db.collaboration_set_phase(entry_connection, None)?;
            return Ok(wait_value(
                "stopped",
                &store::CollaborationMessagesPage {
                    items: vec![],
                    next_cursor: None,
                    latest_seq: 0,
                },
            ));
        }
        // The waiting request owns its entry connection only: a leave, a
        // takeover or a deleted row ends it instead of letting a stale waiter
        // consume mail that belongs to a newer connection.
        match db.collaboration_participation_state(room_id, run_id, session_id)? {
            Some((id, left)) if id == entry_connection && !left => {}
            _ => {
                return Err(CliError::new(
                    "join_required",
                    "参与连接已结束，请重新加入后再等待",
                ))
            }
        }
        let expired = deadline.is_some_and(|d| std::time::Instant::now() >= d);
        let unread = db.collaboration_unread_of(room_id, run_id, session_id)?;
        if unread.count > 0 || expired {
            let page = fetch()?;
            if !page.items.is_empty() {
                db.collaboration_set_phase(entry_connection, Some("processing"))?;
                return Ok(wait_value("messages", &page));
            }
            if expired {
                return Ok(wait_value(
                    "timeout",
                    &store::CollaborationMessagesPage {
                        items: vec![],
                        next_cursor: None,
                        latest_seq: page.latest_seq,
                    },
                ));
            }
            // The batch vanished between the probe and the fetch (acked or
            // deleted elsewhere); that is not a timeout, so keep waiting.
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

fn wait_value(status: &str, page: &store::CollaborationMessagesPage) -> Value {
    // Every wait answer names the next action, so a timeout reads as "this wait
    // ended" instead of "the collaboration ended".
    let notice = match status {
        "messages" if page.next_cursor.is_some() => {
            "本批未读完：用 next_cursor 续读，读完再 ack，然后继续 wait。"
        }
        "messages" => "完整读完本批，按需回复，ack 到已读到的 seq，然后继续 wait。",
        "timeout" => "本次等待结束，协作未结束：继续 room wait，不提交宿主最终回复。",
        _ => "本运行已停止：不再 wait 或接新工作，leave 清理本人参与后收尾。",
    };
    json!({
        "status": status,
        "items": page.items,
        "next_cursor": page.next_cursor,
        "latest_seq": page.latest_seq,
        "notice": notice,
    })
}

/// The MCP holder for one participation: a tokio task renewing the lease
/// across wait requests within the connection. It exits when superseded, the
/// run moves on or stops, the targets are deleted, or the connection ends
/// (the cancellation registry signals it during shutdown). If no runtime is
/// reachable the lease simply expires, which the UI reports honestly.
pub(crate) fn spawn_mcp_heartbeat(
    db: std::sync::Arc<Db>,
    room_id: String,
    run_id: String,
    connection_id: String,
    authorize: impl Fn() -> bool + Send + Sync + 'static,
) -> bool {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return false;
    };
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let authorize = std::sync::Arc::new(authorize);
    crate::platform::cancellation::track_flag(flag.clone());
    runtime.spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(BEAT_SECS)).await;
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let verify = authorize.clone();
            if !matches!(
                tokio::task::spawn_blocking(move || verify()).await,
                Ok(true)
            ) {
                return;
            }
            match db.collaboration_renew(&connection_id) {
                Ok(store::RenewOutcome::Renewed) => {}
                _ => return,
            }
            match db.collaboration_current_run(&room_id) {
                Ok(Some(current)) if current.id == run_id && current.status != "stopped" => {}
                _ => return,
            }
        }
    });
    true
}

/// The CLI resident listener: renews one connection id every beat and exits
/// when superseded, deleted, the run moves on or stops, or the console is
/// cancelled. It never marks the participation left — a vanished process must
/// look disconnected, not like an intentional leave.
pub(crate) fn listen(
    db: &Db,
    room_id: &str,
    run_id: &str,
    connection_id: &str,
    authorize: impl Fn() -> bool,
) -> i32 {
    loop {
        match db.collaboration_renew(connection_id) {
            Ok(store::RenewOutcome::Renewed) => {}
            Ok(store::RenewOutcome::Unowned) => return 0,
            Ok(store::RenewOutcome::Gone) => return 0,
            Err(_) => return 1,
        }
        match db.collaboration_current_run(room_id) {
            Ok(Some(current)) if current.id == run_id && current.status != "stopped" => {}
            // Stopped run, replaced run, or deleted room: the resident part
            // of this participation ends.
            _ => return 0,
        }
        if crate::platform::cancellation::requested() {
            return 0;
        }
        std::thread::sleep(std::time::Duration::from_secs(BEAT_SECS));
        if !authorize() {
            return 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::collaboration::{CollaborationMessage, CollaborationMessagesPage};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct TempDb(std::path::PathBuf, Db);
    impl TempDb {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("ne-room-wait-{}", crate::storage::new_id()));
            let db = Db::open(&root.join("noending.db")).unwrap();
            db.write()
                .execute_batch(
                    "INSERT INTO workstreams(id,title,created_at,updated_at) VALUES('t','任务','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
                     INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES
                       ('a','codex','na','jsonl','/a'),('b','codex','nb','jsonl','/b');
                     INSERT INTO projects(id,name,created_at,updated_at) VALUES ('room-project','Room project','now','now');
                     INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES ('room-path','/room-fixture','room-project');
                     UPDATE sessions SET workspace_path_id='room-path' WHERE id IN ('a','b');
                     INSERT INTO workstream_projects(workstream_id,project_id) VALUES ('t','room-project');",
                )
                .unwrap();
            Self(root, db)
        }
    }
    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lead_sources_deduplicate_before_paging_and_change_admission_at_the_next_start() {
        let fixture = TempDb::new();
        let db = &fixture.1;
        let agent = uuid::Uuid::new_v4();
        db.write().execute_batch(
            "INSERT INTO projects(id,name,created_at,updated_at) VALUES
                ('second-project','Second project','now','now'),('archive','档案','now','now');
             INSERT OR IGNORE INTO projects(id,name,created_at,updated_at) VALUES ('noending-system','System','now','now');
             INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES
                ('profile','/profile','archive'),('sibling','/sibling','archive'),('sys','/fixture/system','noending-system');
             INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id)
                VALUES ('lead-session','codex','nc','jsonl','/lead','profile'),
                       ('sibling-session','codex','nd','jsonl','/sibling','sibling'),
                       ('system-session','codex','ne','jsonl','/sys','sys');
             INSERT INTO workstream_projects(workstream_id,project_id) VALUES
                ('t','second-project'),('t','archive'),('t','noending-system');",
        ).unwrap();
        db.write().execute(
            "INSERT INTO project_agents(agent_id,project_id,workspace_path_id) VALUES (?,'archive','profile')",
            [agent.to_string()],
        ).unwrap();
        // An existing Home can still contain a former follow. It grants no candidacy
        // after the real appointment is removed, even when the private project was linked.
        db.write()
            .execute(
                "INSERT INTO workstream_agents(workstream_id,agent_id) VALUES('t',?1)",
                [agent.to_string()],
            )
            .unwrap();
        let home = NoEndingHome::new(fixture.0.to_str().unwrap(), None).unwrap();
        let role_change = |target: &str, appoint: bool| {
            use crate::agent::TeamEdit;
            let team = crate::agent::list_teams(db, &home)
                .unwrap()
                .teams
                .pop()
                .unwrap();
            let position = team
                .positions
                .iter()
                .find(|seat| seat.target_id.as_deref() == Some(target))
                .unwrap();
            let position_id = position.role.version.id.parse().unwrap();
            let edit = if appoint {
                TeamEdit::Appoint {
                    agent_id: agent,
                    position_id,
                }
            } else {
                TeamEdit::Dismiss {
                    agent_id: agent,
                    position_id,
                }
            };
            crate::agent::change_team(db, &home, team.version, edit).unwrap();
        };
        role_change("room-project", true);
        role_change("second-project", true);
        let agent_id = agent.to_string();
        let list = |cursor, limit, project, agent: Option<&str>, leads: &[_]| {
            db.collaboration_candidate_sessions_with_leads(
                "t", cursor, limit, project, agent, None, leads,
            )
            .unwrap()
        };
        assert_eq!(
            list(None, 20, Some("noending-system"), None, &[]).items,
            ["system-session"]
        );
        let project_leads = [
            (Some("room-project".to_owned()), agent),
            (Some("second-project".to_owned()), agent),
        ];
        let unrelated_project = [(Some("unrelated".to_owned()), agent)];
        let archive_project = [(Some("archive".to_owned()), agent)];
        assert!(list(None, 20, None, Some(&agent_id), &unrelated_project)
            .items
            .is_empty());
        assert!(list(None, 20, None, Some(&agent_id), &archive_project)
            .items
            .is_empty());
        assert!(list(None, 20, Some("archive"), None, &project_leads)
            .items
            .is_empty());
        assert_eq!(
            list(None, 20, None, Some(&agent_id), &project_leads).items,
            ["lead-session"]
        );
        assert_eq!(
            list(None, 20, None, Some(&agent_id), &[(None, agent)]).items,
            ["lead-session"]
        );
        assert_eq!(
            list(None, 20, Some("room-project"), None, &project_leads).items,
            ["a", "b"]
        );
        let first = list(None, 2, None, None, &project_leads);
        assert_eq!(first.items, ["a", "b"]);
        let second = list(first.next_cursor.as_deref(), 2, None, None, &project_leads);
        assert_eq!(second.items, ["lead-session", "system-session"]);
        assert!(second.next_cursor.is_none());

        let members = ["a", "lead-session"].map(|id| store::SelectedMember {
            session_id: id.into(),
            wake_method: store::WAKE_TERMINAL.into(),
        });
        let start = |request, leads: &[_]| {
            db.collaboration_start_with_leads("t", &members, None, None, None, request, || {
                Ok(leads.to_vec())
            })
        };
        let start_from_team = |request| {
            let _lock = crate::agent::lock(&home).unwrap();
            db.collaboration_start_with_leads("t", &members, None, None, None, request, || {
                Ok(lead_appointments(
                    crate::agent::list_teams_locked(db, &home)?,
                    "t",
                ))
            })
        };
        assert!(start("start", &archive_project).is_err());
        assert!(db.collaboration_room_by_task("t").unwrap().is_none());
        let run = start_from_team("start").unwrap();
        assert_eq!(run.room.selected_members, members);

        role_change("room-project", false);
        role_change("second-project", false);
        // With the appointments removed, a replay still refers to the first
        // accepted request. A new request rechecks the current roster.
        let replay = db
            .collaboration_start_with_leads("t", &members, None, None, None, "start", || {
                panic!("replay must not recalculate membership")
            })
            .unwrap();
        assert_eq!(run.run.id, replay.run.id);
        assert!(list(None, 20, None, Some(&agent_id), &[]).items.is_empty());
        db.collaboration_stop(&run.room.id, &run.run.id, None, "stop")
            .unwrap();
        assert!(start_from_team("new-start")
            .unwrap_err()
            .to_string()
            .contains("lead-session"));

        role_change("t", true);
        let restarted = start_from_team("new-start").unwrap();
        assert_ne!(restarted.run.id, run.run.id);
        db.collaboration_stop(&restarted.room.id, &restarted.run.id, None, "stop-again")
            .unwrap();
        db.write()
            .execute(
                "UPDATE projects SET visibility='archived' WHERE id='archive'",
                [],
            )
            .unwrap();
        assert!(list(None, 20, None, Some(&agent_id), &project_leads)
            .items
            .is_empty());
        assert!(start("archived-lead", &[(None, agent)]).is_err());
    }

    fn page(items: Vec<CollaborationMessage>, latest_seq: i64) -> CollaborationMessagesPage {
        CollaborationMessagesPage {
            items,
            next_cursor: None,
            latest_seq,
        }
    }

    #[test]
    fn room_wait_keeps_waiting_when_the_batch_disappears_before_fetch() {
        let t = TempDb::new();
        let started =
            t.1.collaboration_start(
                "t",
                &[
                    store::SelectedMember {
                        session_id: "a".into(),
                        wake_method: "desktop".into(),
                    },
                    store::SelectedMember {
                        session_id: "b".into(),
                        wake_method: "desktop".into(),
                    },
                ],
                None,
                None,
                None,
                "r1",
            )
            .unwrap();
        let cutoff = (chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc3339();
        // The author joins before posting.
        t.1.collaboration_join(
            &started.room.id,
            &started.run.id,
            "a",
            "cli",
            "cli-author",
            &cutoff,
        )
        .unwrap();
        let mail =
            t.1.collaboration_send(
                &started.room.id,
                &started.run.id,
                Some("a"),
                "稍纵即逝",
                "m1",
            )
            .unwrap();
        // The wait loop verifies its participation each iteration; it holds
        // the connection id the join produced.
        let participation =
            t.1.collaboration_join(
                &started.room.id,
                &started.run.id,
                "b",
                "cli",
                "cli-resident",
                &cutoff,
            )
            .unwrap();
        let entry_connection = participation.connection_id;
        let deliver = AtomicBool::new(false);
        let mut fetch = || {
            if deliver.load(Ordering::SeqCst) {
                let items = t
                    .1
                    .collaboration_messages_page(&started.room.id, Some(&started.run.id), None, 50)
                    .unwrap()
                    .items;
                Ok(page(
                    items.into_iter().filter(|m| m.id == mail.id).collect(),
                    mail.seq,
                ))
            } else {
                // The probe reported unread mail, but the page came back empty
                // because it was consumed elsewhere in between.
                Ok(page(vec![], mail.seq))
            }
        };
        std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                room_wait_loop(
                    &t.1,
                    &started.room.id,
                    &started.run.id,
                    "b",
                    &entry_connection,
                    "starting",
                    None,
                    &mut fetch,
                )
            });
            std::thread::sleep(std::time::Duration::from_millis(800));
            assert!(
                !handle.is_finished(),
                "an empty fetched batch must keep waiting instead of returning"
            );
            deliver.store(true, Ordering::SeqCst);
            let value = handle.join().unwrap().unwrap();
            assert_eq!(value["status"], "messages");
            assert_eq!(value["items"][0]["body"], "稍纵即逝");
        });
    }
}
