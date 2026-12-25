//! One read transaction for the object and the grants used to render it.
use super::*;
use rusqlite::Params;
#[derive(serde::Serialize)]
pub struct Card {
    status: String,
    priority: String,
    due_at: Option<String>,
    counts: Value,
}
fn counts(c: &Connection, id: &str) -> Result<(Value, i64)> {
    let mut counts = json!({"total":0,"pending":0,"active":0,"blocked":0,"review":0,"completed":0,"cancelled":0});
    let mut total = 0;
    let mut blocked = 0;
    let mut st = c.prepare(&format!(
        "SELECT status,count(*),sum(blocked) FROM {} WHERE task_id=? GROUP BY status",
        task_flow::ITEMS
    ))?;
    let mut rows = st.query([id])?;
    while let Some(row) = rows.next()? {
        let status: String = row.get(0)?;
        let n: i64 = row.get(1)?;
        counts[status] = n.into();
        total += n;
        blocked += row.get::<_, i64>(2)?;
    }
    counts["total"] = total.into();
    counts["blocked"] = blocked.into();
    let (pending, checks, replies): (i64, i64, i64) = c.query_row(
        "SELECT count(*),
                count(*) FILTER (WHERE stop_verified=0 AND
                    (delivery='uncertain' OR (delivery='delivered' AND active=0))),
                count(*) FILTER (WHERE active=1 AND feedback='replied')
         FROM dispatch_state WHERE task_id=? AND
            (active=1 OR (delivery IN ('uncertain','delivered') AND stop_verified=0))",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    counts["checks"] = checks.into();
    counts["replies"] = replies.into();
    Ok((counts, pending))
}

pub(crate) fn card(c: &Connection, id: &str) -> Result<(Card, Option<String>)> {
    let (counts, _) = counts(c, id)?;
    Ok(c.query_row("SELECT status,priority,due_at,CASE WHEN change_seq>1 THEN updated_at END FROM workstreams WHERE id=?1",[id],|r|Ok((Card{status:r.get(0)?,priority:r.get(1)?,due_at:r.get(2)?,counts},r.get(3)?)))?)
}
// Only explicit projections may cross this boundary. Never serialize a table wholesale.
fn rows(c: &Connection, sql: &str, p: impl Params) -> Result<Vec<Value>> {
    let mut stmt = c.prepare(sql)?;
    let mut query = stmt.query(p)?;
    let mut out = vec![];
    while let Some(r) = query.next()? {
        let mut row = json!({});
        for (i, k) in r.as_ref().column_names().iter().enumerate() {
            use rusqlite::types::ValueRef::*;
            row[*k] = match r.get_ref(i)? {
                Null => Value::Null,
                Text(_) => Value::String(r.get(i)?),
                Integer(n)
                    if matches!(
                        *k,
                        "active"
                            | "late"
                            | "stop_verified"
                            | "blocked"
                            | "self_completed"
                            | "approved"
                            | "automatic"
                    ) =>
                {
                    json!(n != 0)
                }
                Integer(n) => json!(n),
                _ => return Err(invalid()),
            };
        }
        out.push(row)
    }
    Ok(out)
}
pub(crate) fn overview(c: &Connection, id: &str) -> Result<Value> {
    let mut t=rows(c,"SELECT w.id,w.title,w.description,w.conclusion,w.status,w.visibility,w.priority,w.due_at,w.created_at,w.updated_at,w.lead_session_id,w.version,p.name AS owner_name,
 w.change_seq AS activity_cursor,w.reviewed_through
 FROM workstreams w LEFT JOIN sessions s ON s.id=w.lead_session_id LEFT JOIN workspace_paths wp ON wp.id=s.workspace_path_id LEFT JOIN project_agents a ON a.project_id=wp.project_id LEFT JOIN projects p ON p.id=a.project_id WHERE w.id=?",[id])?.pop().ok_or_else(denied)?;
    let mut projects=rows(c,"SELECT p.id,p.name,NULL AS workspace FROM projects p JOIN workstream_projects l ON p.id=l.project_id WHERE l.workstream_id=?1 UNION ALL SELECT project_id,name,workspace FROM task_peer_projects WHERE workstream_id=?1 ORDER BY 1",[id])?;
    if let Some(internal) = agent_project_for_task(c, id)? {
        if let Some(project) = projects.iter_mut().find(|p| p["id"] == internal) {
            project["is_agent"] = true.into();
        }
    }
    t["project_ids"] = Value::Array(projects.iter().map(|p| p["id"].clone()).collect());
    t["projects"] = Value::Array(projects);
    t["overdue"] = json!(
        t["status"] == "active"
            && t["due_at"]
                .as_str()
                .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
                .is_some_and(|due| due < chrono::Utc::now())
    );
    // The board needs actionable rounds separately from normal in-flight work.
    let (counts, pending) = counts(c, id)?;
    t["pending_count"] = pending.into();
    t["counts"] = counts;
    let lead = t["lead_session_id"].as_str().map(str::to_owned);
    t["needs_takeover"] = json!(match lead.as_deref() {
        Some(s) => !valid_lead(c, id, s)?,
        None => true,
    });
    if let Some(lead) = lead {
        // Keep private prompts and session titles out of shared projections.
        let label = match t["owner_name"].as_str() {
            Some(name) => name,
            None if ordinary_project(c, &lead)?.is_some() => "项目会话",
            None => "会话",
        };
        t["owner_name"] = format!("{label} · {}", lead.chars().take(8).collect::<String>()).into();
    }
    Ok(t)
}
fn rounds(c: &Connection, id: &str, only: Option<&str>, user: bool) -> Result<Vec<Value>> {
    let private = if user {
        ",(SELECT body FROM mailbox_messages m WHERE m.id=d.message_id AND m.reply_to IS NULL) AS instruction,d.message_id,d.proof,d.verified_stop,d.reason"
    } else {
        ""
    };
    let mut rounds = rows(
        c,
        &format!(
            "SELECT d.id,d.task_id,d.item_id,d.round,d.sender_session_id,d.target_session_id,
                    CASE WHEN d.project_id='' OR d.project_id LIKE 'peer:%:' THEN NULL ELSE d.project_id END AS project_id,d.delivery,d.feedback,d.active,d.approved,
                    d.stop_verified,d.created_at,d.updated_at,d.attempted_at,d.confirmed_at,
                    dc.selection IS NOT NULL AS automatic,coalesce(dc.attempt,1) AS attempt,
                    dc.accepted_at,coalesce(dc.issue,'') AS issue{private}
             FROM dispatch_state d LEFT JOIN dispatch_control dc ON dc.dispatch_id=d.id
             WHERE d.task_id=?1 AND (?2 IS NULL OR d.id=?2) ORDER BY d.created_at,d.round"
        ),
        params![id, only],
    )?;
    for d in &mut rounds {
        // Never forward free-form diagnostics or a private delivery reason as an issue.
        if !matches!(
            d["issue"].as_str(),
            Some(
                "" | "暂无可用会话"
                    | "投递失败"
                    | "投递存疑"
                    | "送达 5 分钟未接单"
                    | "进程退出"
                    | "长时间未反馈"
                    | "工具不可用"
                    | "执行终端已退出，先核实工作进度"
                    | "执行中断，先核实工作进度"
                    | "执行会话等待确认"
                    | "长时间未观察到进展，请核实"
                    | "模型限流，等待恢复"
                    | "对端暂时离线，等待恢复"
                    | "对端新建会话失败"
                    | "对端暂无可用工具或安全目录"
                    | "对端无法安全投递"
                    | "对端执行异常，请核实"
                    | "新建会话失败，未绑定接收方"
                    | "没有可用的工具或安全项目目录"
                    | "无法向候选会话安全投递"
            )
        ) {
            d["issue"] = json!("派工异常");
        }
        let fields = if user {
            ",m.id AS message_id,m.body,m.feedback"
        } else {
            ""
        };
        // The desktop displays the last on-time reply. Bound that window by
        // the reviewed letter, without exposing its ID in shared projections.
        let sql = format!(
            "SELECT m.created_at,CASE WHEN m.seq>reviewed.seq THEN 1 ELSE m.dispatch_late END AS late{fields}
             FROM dispatches d JOIN mailbox_messages m ON m.reply_to=d.message_id
             LEFT JOIN mailbox_messages reviewed ON reviewed.id=d.review_reply_id
             WHERE d.id=? AND m.dispatch_late IS NOT NULL ORDER BY m.seq"
        );
        d["replies"] = Value::Array(rows(c, &sql, [field(d, "id")?])?);
    }
    Ok(rounds)
}
fn detail(c: &Connection, id: &str, user: bool) -> Result<Value> {
    let mut t = overview(c, id)?;
    t["items"] = Value::Array(rows(
        c,
        &format!(
            "SELECT id,task_id,title,status,blocked,self_completed,revision,created_at,updated_at
             FROM {} WHERE task_id=? ORDER BY created_at,id",
            task_flow::ITEMS
        ),
        [id],
    )?);
    let rounds = rounds(c, id, None, user)?;
    let current: std::collections::HashMap<_, _> = rounds
        .iter()
        .filter(|d| d["active"] == true)
        .filter_map(|d| Some((d["item_id"].as_str()?, d["id"].as_str()?)))
        .collect();
    if let Some(items) = t["items"].as_array_mut() {
        for item in items {
            if item["status"] != "active" {
                continue;
            }
            if let Some(progress) = current
                .get(field(item, "id")?)
                .and_then(|id| crate::workspace::task_progress::get_conn(c, id))
            {
                item["progress"] = json!(progress);
            }
        }
    }
    t["dispatches"] = Value::Array(rounds);
    Ok(t)
}
pub(crate) fn shared_conn(c: &Connection, id: &str) -> Result<Value> {
    detail(c, id, false)
}
fn list(c: &Connection, session: Option<&str>, args: &Value) -> Result<Value> {
    let mut stmt=c.prepare("SELECT w.id FROM workstreams w WHERE (?1 IS NULL OR status=?1)
 AND (?2 IS NULL OR EXISTS(SELECT 1 FROM workstream_projects l WHERE l.workstream_id=w.id AND l.project_id=?2) OR EXISTS(SELECT 1 FROM task_peer_projects l WHERE l.workstream_id=w.id AND l.project_id=?2))
 AND (?3=0 OR lead_session_id=?4) AND (?5 IS NULL OR visibility=?5)
 AND (?6 IS NULL OR EXISTS(SELECT 1 FROM dispatches d WHERE d.task_id=w.id AND d.id=?6)) AND (?7=0 OR
  w.change_seq > w.reviewed_through
)
 ORDER BY w.updated_at DESC,w.id")?;
    let ids = stmt.query_map(
        params![
            args["status"].as_str(),
            args["project_id"].as_str(),
            args["mine"] == true,
            session,
            args["visibility"].as_str(),
            args["dispatch_id"].as_str(),
            args["pending_changes"] == true,
        ],
        |r| r.get::<_, String>(0),
    )?;
    let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize;
    let offset = args["after"].as_u64().unwrap_or(0) as usize;
    let mut skip = offset;
    let mut items = vec![];
    let mut cursor = None;
    for id in ids {
        let id = id?;
        if let Some(s) = session {
            if !can_read_task_conn(c, s, &id)? {
                continue;
            }
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if items.len() == limit {
            cursor = Some(offset + limit);
            break;
        }
        let mut t = overview(c, &id)?;
        t["can_manage"] = json!(match session {
            Some(s) => can_manage_task_conn(c, s, &id)?,
            None => true,
        });
        items.push(t)
    }
    Ok(json!({"items":items,"next_cursor":cursor}))
}
pub(crate) fn read(db: &Db, session: Option<&str>, name: &str, args: &Value) -> Result<Value> {
    let conn = db.read();
    let c = &conn.unchecked_transaction()?;
    if name == "task_projects" {
        if let Some(who) = session {
            if !session_enabled(c, who)?
                || agent_project_for_session(c, who)?.is_none()
                    && ordinary_project(c, who)?.is_none()
                    && !unbound_session(c, who)?
            {
                return Err(denied());
            }
        }
        return Ok(
            json!({"items":crate::workspace::linked_tasks::projects(c)?,"workspaces":crate::workspace::linked_tasks::workspaces(c)?}),
        );
    }
    if name == "task_list" {
        return list(c, session, args);
    }
    let id = field(args, "task_id")?;
    if let Some(s) = session {
        if !can_read_task_conn(c, s, id)? {
            return Err(denied());
        }
    }
    match name {
        "task_leads" if session.is_none() => {
            // Only the desktop user may see titles across projects.
            task_flow::writable(c, id)?;
            let mut items = Vec::new();
            for row in rows(
                c,
                "SELECT s.id AS session_id,s.title,s.agent_tool AS tool,p.name AS project_name
                FROM sessions s LEFT JOIN project_session_membership m ON m.session_id=s.id
                LEFT JOIN projects p ON p.id=m.project_id
                WHERE s.archived_at IS NULL
                ORDER BY coalesce(s.last_activity_at,s.started_at) DESC,s.id",
                [],
            )? {
                if valid_lead(c, id, field(&row, "session_id")?)? {
                    items.push(row);
                }
            }
            Ok(json!({"items":items}))
        }
        "task_targets" => {
            let caller = session.ok_or_else(denied)?;
            if !can_manage_task_conn(c, caller, id)? {
                return Err(denied());
            }
            let project = args["project_id"].as_str();
            if project.is_some() && args["workspace_id"].is_string() {
                return Err(invalid());
            }
            if !c.query_row(
                "SELECT status='active' FROM workstreams WHERE id=?",
                [id],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(denied());
            }
            if project.is_some_and(|p| p.starts_with("peer:")) || args["workspace_id"].is_string() {
                return crate::workspace::linked_tasks::targets(
                    c,
                    project.unwrap_or_default(),
                    args,
                );
            }
            let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize;
            let mut offset = args["after"].as_u64().unwrap_or(0);
            let start = offset;
            // A lead may inspect routing metadata, never another project's prompts or titles.
            let mut items = Vec::new();
            dispatch::visit_targets(
                c,
                dispatch::TargetScope::Local {
                    lead: caller,
                    project,
                },
                |worker| {
                    if offset > 0 {
                        offset -= 1;
                    } else {
                        items.push(json!({"session_id":worker.id,"tool":worker.agent,"project_id":worker.project_id}));
                    }
                    items.len() <= limit
                },
            )?;
            let cursor = (items.len() > limit).then(|| start + limit as u64);
            items.truncate(limit);
            Ok(json!({"project_id":project,"items":items,"next_cursor":cursor}))
        }
        "task_get" => {
            let mut t = detail(c, id, session.is_none())?;
            t["workspace_id"] = json!(c.query_row(
                "SELECT value FROM settings WHERE key='dispatch.workspace_id'",
                [],
                |r| r.get::<_, String>(0)
            )?);
            t["can_manage"] = json!(match session {
                None => true,
                Some(s) => can_manage_task_conn(c, s, id)?,
            });
            let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100);
            let mut activities=rows(c,"SELECT id,actor,kind,lead_session_id,created_at FROM task_events WHERE task_id=?1 AND (?2 IS NULL OR id<?2) ORDER BY id DESC LIMIT ?3",params![id,args["before"].as_i64(),limit+1])?;
            if activities.len() > limit as usize {
                activities.pop();
                t["next_cursor"] = activities.last().unwrap()["id"].clone();
            }
            t["activities"] = Value::Array(activities);
            Ok(t)
        }
        "dispatch_get" => rounds(c, id, Some(field(args, "dispatch_id")?), session.is_none())?
            .pop()
            .ok_or_else(denied),
        _ => Err(invalid()),
    }
}
