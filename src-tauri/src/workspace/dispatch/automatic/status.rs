//! Snapshot for a single session on its execution device. No reservation,
//! launch or task-specific review decision is made by a status read.
use super::*;
use crate::terminal::activity::DispatchActivity;

#[derive(serde::Serialize, Debug)]
pub(crate) struct Status {
    #[serde(skip_serializing_if = "Option::is_none")]
    launch_model: Option<String>,
    state: &'static str,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after_ms: Option<u64>,
}

pub(super) fn reason(code: &str) -> &'static str {
    match code {
        "tool_not_allowed" => "此工具未参与自动派工",
        "model_disabled" => "此模型未获准自动派工",
        "model_unverified" => "无法确认当前型号符合派工设置",
        "active_order" => "已有派工",
        "unverified_stop" => "上一轮尚未确认结束",
        "temporary_worktree" => "临时工作树会话",
        "session_blocked" => "会话暂时停用",
        // A previous opt-out can remain after a new managed terminal starts.
        // This is dispatch eligibility, not the current terminal's input mode.
        "unmanaged" => "未参与自动派工",
        "manual_input" => "有手动输入",
        "pending_input" | "terminal_writing" => "有待处理输入",
        "delivery_error" => "上次投递异常",
        "terminal_unauthorized" | "terminal_unbound" => "终端尚未完成绑定或授权",
        "terminal_not_idle" => "未确认空闲",
        "plugin_disabled" => "官方插件已停用",
        "tool_disabled" => "已停用此工具的启动功能",
        "tool_blocked" => "运行工具暂不可用",
        "model_unavailable" => "无法确定启动配置",
        "network_cooldown" => issue::NETWORK,
        "model_blocked" => issue::LIMIT,
        "provider_auth_blocked" => issue::AUTH,
        "writer_busy" => "外部工具可能占用",
        "writer_unknown" => "无法核实外部占用",
        "invalid_native_id"
        | "codex_native_archived"
        | "codex_source_unavailable"
        | "resume_unavailable" => "无法安全续接",
        "unsupported_tool" => "运行工具不支持派工",
        "archived" => "已归档",
        "no_project" => "未关联可派工项目",
        "identity" => "会话身份未核实",
        _ => "暂时无法确认",
    }
}

fn eligibility(
    db: &Db,
    registry: &TerminalRegistry,
    s: &crate::domain::Session,
) -> std::result::Result<(), String> {
    if s.is_archived() {
        return Err("archived".into());
    }
    if !matches!(
        s.agent,
        AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Antigravity | AgentTool::Pi
    ) {
        return Err("unsupported_tool".into());
    }
    let project = s.project_id.as_deref().ok_or("no_project")?;
    {
        let c = db.read();
        let block = c.query_row(&format!(
            "SELECT {CANDIDATE_BLOCK} FROM sessions s JOIN workspace_paths w ON w.id=s.workspace_path_id
             WHERE s.id=?2 AND w.project_id=?3 AND trim(s.root_native_session_id)!=''"),
            params!["", s.id, project], |r| r.get::<_, Option<String>>(0))
            .optional().map_err(|_| "availability_unknown")?.ok_or("identity")?;
        if let Some(code) = block {
            return Err(code);
        }
        check_bound_session(&c, None, project, &s.id).map_err(|_| "identity")?;
    }
    check_worker(db, registry, s, &mut None)?;
    Ok(())
}

pub(crate) fn session(db: &Db, registry: &TerminalRegistry, s: &crate::domain::Session) -> Status {
    let live = registry.for_session(&s.id);
    let launch_model = match &live {
        Some(t) => models::live_key(db, registry, t).ok().flatten(),
        None => models::history(db, s).or_else(|| {
            crate::agent_runtime::store::last_launch(db, &s.id, &s.root_native_session_id, s.agent)
                .ok()
                .flatten()
        }),
    }
    .and_then(|key| models::label(&key));
    let check = eligibility(db, registry, s);
    let blocked = check.as_ref().err().map(String::as_str);
    // An acknowledgement only dismisses the UI badge. Keep an active
    // assignment's actual failure visible until execution resumes.
    let active = blocked == Some("active_order");
    let state = match live.map(|t| {
        if active {
            t.activity.execution_activity()
        } else {
            t.activity.state.dispatch_activity()
        }
    }) {
        None if matches!(blocked, Some("writer_busy" | "writer_unknown")) => "unknown",
        None => "stopped",
        Some(DispatchActivity::Ready) => "idle",
        Some(DispatchActivity::Working) => "working",
        Some(DispatchActivity::Waiting) => "waiting",
        Some(DispatchActivity::Failed | DispatchActivity::Interrupted) => "error",
        Some(DispatchActivity::Unknown) => "unknown",
    };
    let detail = if active {
        db.read()
            .query_row(
                "SELECT issue FROM dispatches WHERE target_session_id=? AND active=1",
                [&s.id],
                |row| row.get::<_, String>(0),
            )
            .ok()
    } else {
        None
    };
    let message = match detail.as_deref() {
        Some(issue::AUTH) => Some(issue::AUTH),
        Some(issue::LIMIT) => Some(issue::LIMIT),
        Some(issue::NETWORK) => Some(issue::NETWORK),
        Some(issue::FAILED) => Some(issue::FAILED),
        Some(issue::EXIT) => Some(issue::EXIT),
        Some(issue::STALE) => Some(issue::STALE),
        _ => blocked.map(reason),
    };
    // Recheck transient blocks only. Once ready, do not keep probing a
    // closed session's external process or launch environment.
    let retry_after_ms = matches!(
        blocked,
        Some(
            "session_blocked"
                | "tool_blocked"
                | "network_cooldown"
                | "provider_auth_blocked"
                | "model_blocked"
                | "active_order"
        )
    )
    .then_some(30_000);
    Status {
        launch_model,
        state,
        available: blocked.is_none(),
        reason: message,
        retry_after_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch;

    #[test]
    fn projection_checks_runtime_and_reservations_without_claiming_or_leaking_paths() {
        let (_dir, db, args) = dispatch::tests::fixture();
        let registry = TerminalRegistry::new(None);
        let worker = db.get_session("x").unwrap().unwrap();
        let key = model(&db, worker.agent).unwrap();
        availability::record(&db.write(), &key, availability::Fault::Network).unwrap();
        let status = session(&db, &registry, &worker);
        assert_eq!(status.state, "stopped");
        assert!(!status.available);
        assert_eq!(status.reason, Some(issue::NETWORK));
        availability::clear(&db.write(), &key).unwrap();
        assert_eq!(
            session(&db, &registry, &worker).reason,
            Some("无法安全续接")
        );

        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        let status = session(&db, &registry, &worker);
        assert_eq!(status.reason, Some("已有派工"));
        db.write()
            .execute("UPDATE dispatches SET issue=?", [issue::LIMIT])
            .unwrap();
        assert_eq!(session(&db, &registry, &worker).reason, Some(issue::LIMIT));
        db.write()
            .execute(
                "UPDATE dispatches SET issue='private file or model path'",
                [],
            )
            .unwrap();
        assert_eq!(session(&db, &registry, &worker).reason, Some("已有派工"));
        assert_eq!(
            db.read()
                .query_row(
                    "SELECT count(*) FROM dispatches WHERE attempted_at IS NOT NULL",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        db.write()
            .execute("UPDATE dispatches SET active=0,delivery='uncertain'", [])
            .unwrap();
        assert_eq!(
            session(&db, &registry, &worker).reason,
            Some("上一轮尚未确认结束")
        );
        assert!(!serde_json::to_string(&status)
            .unwrap()
            .contains(&worker.source_path));
    }
}
