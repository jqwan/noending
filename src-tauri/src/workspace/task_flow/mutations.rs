use super::*;
use crate::workspace::task_items::can_execute;

pub(crate) fn write(
    conn: &Connection,
    task: &str,
    action: &Value,
    session: Option<&str>,
    manager: bool,
) -> Result<Value> {
    writable(conn, task)?;
    if let Some(s) = session {
        if !can_execute(conn, task, s)? {
            return Err(other("会话已失效"));
        }
    } else if !manager {
        return Err(other("需要已核验的会话"));
    }
    let kind = required(action, "kind")?;
    let mut data = action.clone();
    data.as_object_mut()
        .ok_or_else(|| other("请指定任务操作"))?
        .remove("kind");
    let mut settings = settings(conn, task)?;
    let status = settings["status"].as_str().unwrap();
    if !manager
        && matches!(
            kind,
            "configure"
                | "decision"
                | "criteria"
                | "assign"
                | "invite"
                | "pin"
                | "cancel"
                | "review"
        )
    {
        return Err(other("需要任务管理权限"));
    }
    if kind == "configure" {
        return configure(conn, task, session, &mut settings, &mut data);
    }
    let item = optional(action, "item_id")?;
    if let Some(id) = item {
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_items WHERE task_id=?1 AND id=?2)",
            params![task, id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(other("该任务中不存在此事项"));
        }
    }
    if kind == "decision" {
        keys(action, &["item_id", "text", "room_id", "message_seq"])?;
        required(action, "text")?;
        if !action["room_id"].is_null() || !action["message_seq"].is_null() {
            let room = required(action, "room_id")?;
            let seq = action
                .get("message_seq")
                .filter(|s| !s.is_null())
                .map(|_| integer(action, "message_seq"))
                .transpose()?;
            if !conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM collaboration_rooms r
                 WHERE r.task_id=?1 AND r.id=?2 AND (?3 IS NULL OR EXISTS (
                   SELECT 1 FROM collaboration_messages m WHERE m.room_id=r.id AND m.seq=?3)))",
                params![task, room, seq],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(other("找不到本任务的协作室或消息"));
            }
        }
        let id = record(conn, task, item, session, kind, &data)?;
        return Ok(json!({"activity_id":id,"item_id":item,"status":status}));
    }
    if matches!(status, "completed" | "cancelled")
        || (status == "paused" && !matches!(kind, "progress" | "pin" | "criteria" | "decline"))
    {
        return Err(other("任务已暂停或结束，请先恢复进行中"));
    }
    let item = item.ok_or_else(|| other("需要 item_id"))?;
    let mut state = State::load(conn, item)?;
    let old = state.status.clone();
    let previous = state.executor.clone();
    if !manager && !matches!(kind, "claim" | "decline") && session != state.executor.as_deref() {
        return Err(other("需要当前执行会话或任务管理者"));
    }
    if matches!(old.as_str(), "completed" | "cancelled") && kind != "reopen" {
        return Err(other("事项已结束，请先重新打开"));
    }
    let stamp = now();
    if action.get("text").is_some() {
        string(action, "text")?;
    }
    if action.get("revision").is_some() {
        let revision = integer(action, "revision")?;
        if !conn.query_row(
            "SELECT revision=?2 FROM task_items WHERE id=?1",
            params![item, revision],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(stale("事项已变化，请刷新后操作"));
        }
    }
    match kind {
        "assign" | "claim" | "invite" | "handoff" | "decline" => {
            state.transfer(conn, task, session, kind, action, &stamp)?;
            data["executor_id"] = json!(state.executor);
            data["previous_executor_id"] = json!(previous);
            data["assignment_version"] = json!(state.assignment);
        }
        "pin" => {
            keys(action, &["item_id", "pinned", "revision"])?;
            let pin = action["pinned"]
                .as_bool()
                .ok_or_else(|| other("请指定 pinned"))?;
            state.pinned = pin;
        }
        "criteria" => {
            keys(action, &["item_id", "criteria", "revision"])?;
            state.criteria = string(action, "criteria")?.into();
        }
        "progress" | "block" | "resume" => {
            keys(action, &["item_id", "text", "next_step", "revision"])?;
            match kind {
                "progress" => {
                    state.progress = required(action, "text")?.into();
                }
                "block" if old == "active" => {
                    state.blocker = required(action, "text")?.into();
                    required(action, "next_step")?;
                    state.status = "blocked".into();
                }
                "resume" if old == "blocked" => {
                    state.blocker.clear();
                    state.status = "active".into();
                }
                _ => return Err(other("仅进行中的事项可标受阻，仅受阻事项可恢复")),
            }
            if action.get("next_step").is_some() {
                state.next_step = string(action, "next_step")?.into();
            }
        }
        "submit" => {
            keys(
                action,
                &[
                    "item_id",
                    "text",
                    "version",
                    "evidence",
                    "document_id",
                    "document_version",
                    "revision",
                ],
            )?;
            if !matches!(old.as_str(), "active" | "review") {
                return Err(other("仅进行中或待验收事项可提交新版"));
            }
            required(action, "version")?;
            validate_evidence(conn, task, action)?;
            state.progress = required(action, "text")?.into();
            state.next_step.clear();
            state.status = "review".into();
        }
        "review" => {
            keys(
                action,
                &[
                    "item_id",
                    "text",
                    "approved",
                    "submission_id",
                    "evidence",
                    "document_id",
                    "document_version",
                    "remaining",
                    "revision",
                ],
            )?;
            let submission = integer(action, "submission_id")?;
            if old != "review" || state.submission != Some(submission) {
                return Err(stale("受测版本已变化，请刷新后重新核对"));
            }
            validate_evidence(conn, task, action)?;
            required(action, "text")?;
            let approved = action["approved"]
                .as_bool()
                .ok_or_else(|| other("请指定 approved"))?;
            let remaining = if action.get("remaining").is_some() {
                string(action, "remaining")?
            } else {
                ""
            };
            state.status = if approved { "completed" } else { "active" }.into();
            state.next_step = if !approved && remaining.is_empty() {
                required(action, "text")?
            } else {
                remaining
            }
            .into();
            data["version"] = event(conn, task, Some(submission))?["data"]["version"].clone();
        }
        "cancel" => {
            keys(action, &["item_id", "text", "revision"])?;
            required(action, "text")?;
            state.status = "cancelled".into();
            state.blocker.clear();
            state.next_step.clear();
        }
        "reopen" if manager && matches!(old.as_str(), "completed" | "cancelled") => {
            keys(action, &["item_id", "text", "revision"])?;
            state.status = if state.executor.is_some() {
                "active"
            } else {
                "pending"
            }
            .into();
            state.next_step = required(action, "text")?.into();
        }
        _ => return Err(other("不支持的事项操作或状态")),
    }
    if matches!(state.status.as_str(), "completed" | "cancelled") {
        state.pinned = false;
        if state.invitee.take().is_some() {
            state.assignment += 1
        }
    }
    if old != state.status {
        data["previous_status"] = json!(old);
        data["status"] = json!(state.status);
    }
    if status == "pending" && matches!(state.status.as_str(), "active" | "blocked" | "review") {
        conn.execute(
            "INSERT INTO task_flow(task_id,status) VALUES (?1,'active')
            ON CONFLICT(task_id) DO UPDATE SET status='active'",
            [task],
        )?;
        data["task_status"] = json!("active");
    }
    let id = record_at(conn, task, Some(item), session, kind, &data, &stamp)?;
    if kind == "submit" {
        state.submission = Some(id)
    }
    if kind == "review" {
        state.review = Some(id)
    }
    state.save(conn, item, if kind == "pin" { Some(id) } else { None })?;
    conn.execute(
        "UPDATE task_items SET revision=revision+1,updated_at=?2 WHERE id=?1",
        params![item, stamp],
    )?;
    Ok(
        json!({"activity_id":id,"item_id":item,"status":state.status,"executor_id":state.executor,
        "invitee_id":state.invitee,"assignment_version":state.assignment}),
    )
}

fn validate_evidence(conn: &Connection, task: &str, a: &Value) -> Result<()> {
    if a.get("evidence").is_some() {
        string(a, "evidence")?;
    }
    if !a["document_id"].is_null() || !a["document_version"].is_null() {
        let doc = required(a, "document_id")?;
        let version = integer(a, "document_version")?;
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_document_versions
               WHERE task_id=?1 AND document_id=?2 AND version=?3)",
            params![task, doc, version],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(other("证据引用的文档版本不存在"));
        }
    }
    Ok(())
}

fn configure(
    conn: &Connection,
    task: &str,
    session: Option<&str>,
    current: &mut Value,
    data: &mut Value,
) -> Result<Value> {
    keys(
        data,
        &[
            "priority",
            "due_at",
            "status",
            "criteria",
            "text",
            "lead_session_id",
        ],
    )?;
    if ![
        "priority",
        "due_at",
        "status",
        "criteria",
        "lead_session_id",
    ]
    .iter()
    .any(|k| data.get(k).is_some())
    {
        return Err(other("请选择需要更新的任务属性"));
    }
    if data.get("text").is_some() {
        string(data, "text")?;
    }
    if let Some(id) = optional(data, "lead_session_id")? {
        // Pin the original agent as well as the session. A moved session must
        // not inherit delivery even if its new owner also manages this task.
        let agent = crate::agent::session_agent_id_conn(conn, id)?
            .ok_or_else(|| other("请选择负责人的有效档案会话"))?;
        data["lead_agent_id"] = json!(agent);
    }
    if data.get("status").is_some() {
        let s = required(data, "status")?;
        match s {
            "cancelled" if current["status"] != "cancelled" => {
                required(data, "text")?;
            }
            "completed" => {
                let open = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM task_items i
                       LEFT JOIN task_item_flow f ON f.item_id=i.id
                       WHERE i.task_id=?1 AND COALESCE(f.status,'pending') NOT IN ('completed','cancelled'))",
                    [task], |r|r.get::<_,bool>(0),
                )?;
                if open {
                    return Err(other("仍有事项未完成或取消"));
                }
            }
            "pending" | "active" | "paused" | "cancelled" => {}
            _ => return Err(other("未知任务状态")),
        }
        let previous = current["status"].take();
        current["status"] = json!(s);
        data["previous_status"] = previous;
    }
    if data.get("priority").is_some() {
        let p = required(data, "priority")?;
        if !matches!(p, "low" | "normal" | "high" | "urgent") {
            return Err(other("未知优先级"));
        }
        current["priority"] = json!(p);
    }
    if data.get("criteria").is_some() {
        current["criteria"] = json!(string(data, "criteria")?)
    }
    if data.get("due_at").is_some() {
        let due = optional(data, "due_at")?;
        if let Some(t) = due {
            if chrono::DateTime::parse_from_rfc3339(t).is_err()
                && chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d").is_err()
            {
                return Err(other("截止时间需要日期或带时区的时间"));
            }
        }
        current["due_at"] = json!(due);
    }
    conn.execute(
        "INSERT INTO task_flow(task_id,status,priority,criteria,due_at) VALUES(?1,?2,?3,?4,?5)
        ON CONFLICT(task_id) DO UPDATE SET status=excluded.status,priority=excluded.priority,
        criteria=excluded.criteria,due_at=excluded.due_at",
        params![
            task,
            current["status"].as_str(),
            current["priority"].as_str(),
            current["criteria"].as_str(),
            current["due_at"].as_str()
        ],
    )?;
    let id = record(conn, task, None, session, "configure", data)?;
    Ok(json!({"activity_id":id,"status":current["status"]}))
}

struct State {
    status: String,
    executor: Option<String>,
    invitee: Option<String>,
    assignment: i64,
    claimed_at: Option<String>,
    progress: String,
    next_step: String,
    blocker: String,
    criteria: String,
    submission: Option<i64>,
    review: Option<i64>,
    pinned: bool,
}

impl State {
    fn load(conn: &Connection, item: &str) -> Result<Self> {
        conn.execute(
            "INSERT OR IGNORE INTO task_item_flow(item_id) VALUES(?1)",
            [item],
        )?;
        Ok(conn.query_row(
            "SELECT status,executor_id,invitee_id,assignment_version,claimed_at,
          progress,next_step,blocker,criteria,submission_id,review_id,pin_rank IS NOT NULL
          FROM task_item_flow WHERE item_id=?1",
            [item],
            |r| {
                Ok(Self {
                    status: r.get(0)?,
                    executor: r.get(1)?,
                    invitee: r.get(2)?,
                    assignment: r.get(3)?,
                    claimed_at: r.get(4)?,
                    progress: r.get(5)?,
                    next_step: r.get(6)?,
                    blocker: r.get(7)?,
                    criteria: r.get(8)?,
                    submission: r.get(9)?,
                    review: r.get(10)?,
                    pinned: r.get(11)?,
                })
            },
        )?)
    }

    fn save(&self, conn: &Connection, item: &str, new_pin: Option<i64>) -> Result<()> {
        conn.execute(
            "UPDATE task_item_flow SET status=?2,executor_id=?3,invitee_id=?4,
           assignment_version=?5,claimed_at=?6,progress=?7,next_step=?8,blocker=?9,criteria=?10,
           submission_id=?11,review_id=?12,pin_rank=CASE WHEN ?13 THEN COALESCE(?14,pin_rank) END
           WHERE item_id=?1",
            params![
                item,
                self.status,
                self.executor,
                self.invitee,
                self.assignment,
                self.claimed_at,
                self.progress,
                self.next_step,
                self.blocker,
                self.criteria,
                self.submission,
                self.review,
                self.pinned,
                new_pin
            ],
        )?;
        Ok(())
    }

    fn transfer(
        &mut self,
        conn: &Connection,
        task: &str,
        session: Option<&str>,
        kind: &str,
        a: &Value,
        stamp: &str,
    ) -> Result<()> {
        keys(
            a,
            &[
                "item_id",
                "assignment_version",
                "executor_id",
                "target_id",
                "text",
                "revision",
            ],
        )?;
        let expected = integer(a, "assignment_version")?;
        if a.get("executor_id").is_none()
            || self.executor.as_deref() != optional(a, "executor_id")?
            || self.assignment != expected
        {
            return Err(stale(&format!(
                "分工已变化，当前执行会话 {}，版本 {}",
                self.executor.as_deref().unwrap_or("空缺"),
                self.assignment
            )));
        }
        let target = optional(a, "target_id")?;
        if let Some(s) = target {
            if !can_execute(conn, task, s)? {
                return Err(other("目标会话不可用"));
            }
        }
        match kind {
            "claim" => {
                let s = session.ok_or_else(|| other("请由接手会话确认"))?;
                if target.is_some()
                    || self.invitee.as_deref().is_some_and(|n| n != s)
                    || (self.executor.is_some() && self.invitee.is_none())
                {
                    return Err(other("仅可接手已邀请本人或空缺的事项"));
                }
                self.executor = Some(s.into());
                self.invitee = None;
                self.claimed_at = Some(stamp.into());
            }
            "decline" => {
                if self.invitee.is_none() || self.invitee.as_deref() != session || target.is_some()
                {
                    return Err(other("仅被邀请会话可拒绝邀请"));
                }
                self.invitee = None;
            }
            "assign" => {
                if a.get("target_id").is_none() {
                    return Err(other("指定执行会话需要 target_id，传 null 表示解除分工"));
                }
                if target.is_none() && self.status == "review" {
                    return Err(other("待验收事项不能清空执行会话"));
                }
                if self.executor.as_deref() != target {
                    self.executor = target.map(str::to_owned);
                    self.claimed_at = target.map(|_| stamp.into());
                }
                self.invitee = None;
                if target.is_none() {
                    self.status = "pending".into();
                    self.blocker.clear();
                }
            }
            "invite" | "handoff" => {
                if kind == "handoff" {
                    required(a, "text")?;
                    if self.executor.is_none() {
                        return Err(other("空缺事项请使用邀请"));
                    }
                }
                let target = target.ok_or_else(|| other("请指定接手会话"))?;
                if Some(target) == self.executor.as_deref() {
                    return Err(other("目标已在执行此事项"));
                }
                self.invitee = Some(target.into());
            }
            _ => return Err(other("未知分工操作")),
        }
        if self.executor.is_some() && self.status == "pending" {
            self.status = "active".into();
        }
        self.assignment += 1;
        Ok(())
    }
}
