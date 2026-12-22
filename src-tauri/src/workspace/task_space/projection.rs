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
// A reply awaiting the lead's verdict is still attached to the live
// dispatch. Keep its body private and leave manual, versioned reviews alone.
// Use the same latest non-late reply as assignments::review, even after repair.
const ITEM_STATUS: &str = "CASE WHEN i.status='active' AND EXISTS (
    SELECT 1 FROM dispatches d WHERE d.item_id=i.id AND d.active=1 AND d.feedback='replied'
    AND NOT EXISTS(SELECT 1 FROM dispatch_reconcile q WHERE q.original_id=d.message_id)
    AND (SELECT trim(m.body) GLOB '【送验】?*' FROM dispatch_replies r
         JOIN mailbox_messages m ON m.id=r.message_id
         WHERE r.dispatch_id=d.id AND r.late=0 ORDER BY m.seq DESC LIMIT 1)
) THEN 'review' ELSE i.status END";

pub(crate) fn card(c: &Connection, id: &str) -> Result<(Card, Option<String>)> {
    let mut counts = json!({"total":0,"pending":0,"active":0,"blocked":0,"review":0,"completed":0,"cancelled":0});
    let mut total = 0;
    let mut st = c.prepare(&format!(
        "SELECT {ITEM_STATUS},count(*) FROM task_items i WHERE task_id=? GROUP BY 1"
    ))?;
    for row in st.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (k, n) = row?;
        counts[k] = n.into();
        total += n;
    }
    counts["total"] = total.into();
    Ok(c.query_row("SELECT status,priority,due_at,(SELECT max(created_at) FROM task_activities WHERE task_id=?1 AND kind!='task_create') FROM workstreams WHERE id=?1",[id],|r|Ok((Card{status:r.get(0)?,priority:r.get(1)?,due_at:r.get(2)?,counts},r.get(3)?)))?)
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
                Integer(n) if matches!(*k, "active" | "late" | "stop_verified") => json!(n != 0),
                Integer(n) => json!(n),
                _ => return Err(invalid()),
            };
        }
        out.push(row)
    }
    Ok(out)
}
pub(crate) fn overview(c: &Connection, id: &str) -> Result<Value> {
    let mut t=rows(c,"SELECT w.id,w.title,w.description,w.conclusion,w.status,w.visibility,w.priority,w.due_at,w.created_at,w.updated_at,w.owner_agent_id,w.lead_session_id,w.transfer_agent_id,w.version,p.name AS owner_name,
 (SELECT coalesce(max(id),0) FROM task_activities WHERE task_id=w.id AND kind!='task_reviewed') AS activity_cursor,
 (SELECT coalesce(max(json_extract(data,'$.reviewed_through')),0) FROM task_activities WHERE task_id=w.id AND session_id=w.lead_session_id AND kind='task_reviewed') AS reviewed_through
 FROM workstreams w LEFT JOIN project_agents a ON a.agent_id=w.owner_agent_id LEFT JOIN projects p ON p.id=a.project_id WHERE w.id=?",[id])?.pop().ok_or_else(denied)?;
    let projects=rows(c,"SELECT p.id,p.name,NULL AS workspace FROM projects p JOIN workstream_projects l ON p.id=l.project_id WHERE l.workstream_id=?1 UNION ALL SELECT project_id,name,workspace FROM task_peer_projects WHERE workstream_id=?1 ORDER BY 1",[id])?;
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
    let (pending, checks, replies): (i64, i64, i64) = c.query_row(
        "SELECT count(*),
                count(*) FILTER (WHERE verified_stop='' AND
                    (delivery='uncertain' OR (delivery='delivered' AND active=0))),
                count(*) FILTER (WHERE active=1 AND feedback='replied')
         FROM dispatches WHERE task_id=? AND
            (active=1 OR (delivery IN ('uncertain','delivered') AND verified_stop=''))",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    t["pending_count"] = pending.into();
    t["counts"] = card(c, id)?.0.counts;
    t["counts"]["checks"] = checks.into();
    t["counts"]["replies"] = replies.into();
    let lead = t["lead_session_id"].as_str().map(str::to_owned);
    t["needs_takeover"] = json!(match lead.as_deref() {
        Some(s) => !valid_lead(c, id, t["owner_agent_id"].as_str(), s)?,
        None => true,
    });
    if let Some(lead) = lead.filter(|_| t["owner_agent_id"].is_null()) {
        // Avoid copying a session title or a prompt into a shared task.
        t["owner_name"] = format!("项目会话 · {}", lead.chars().take(8).collect::<String>()).into();
    }
    for key in ["progress", "blocker", "next_step"] {
        t[key]=c.query_row(&format!("SELECT {key} FROM task_items WHERE task_id=? AND {key}!='' ORDER BY updated_at DESC,id LIMIT 1"),[id],|r|r.get::<_,String>(0)).optional()?.unwrap_or_default().into();
    }
    Ok(t)
}
fn rounds(c: &Connection, id: &str, only: Option<&str>, user: bool) -> Result<Vec<Value>> {
    let private = if user {
        ",d.instruction,d.message_id,d.proof,d.verified_stop,d.reason"
    } else {
        ""
    };
    let mut rounds = rows(
        c,
        &format!(
            "SELECT d.id,d.task_id,d.item_id,d.round,d.sender_session_id,d.target_session_id,
                    d.project_id,d.task_version,d.delivery,d.feedback,d.active,
                    d.verified_stop!='' AS stop_verified,d.created_at,d.updated_at,d.attempted_at,d.confirmed_at,
                    coalesce(dc.automatic,0) AS automatic,coalesce(dc.attempt,1) AS attempt,
                    dc.accepted_at,coalesce(dc.issue,'') AS issue{private}
             FROM dispatches d LEFT JOIN dispatch_control dc ON dc.dispatch_id=d.id
             WHERE d.task_id=?1 AND (?2 IS NULL OR d.id=?2) ORDER BY d.created_at,d.round"
        ),
        params![id, only],
    )?;
    for d in &mut rounds {
        d["automatic"] = json!(d["automatic"] == 1);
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
        let fields = if user { ",r.message_id,m.body" } else { "" };
        let sql=format!("SELECT r.created_at,r.late{fields} FROM dispatch_replies r LEFT JOIN mailbox_messages m ON m.id=r.message_id WHERE r.dispatch_id=? ORDER BY m.seq");
        d["replies"] = Value::Array(rows(c, &sql, [field(d, "id")?])?);
    }
    Ok(rounds)
}
fn detail(c: &Connection, id: &str, user: bool) -> Result<Value> {
    let mut t = overview(c, id)?;
    t["items"] = Value::Array(rows(
        c,
        &format!(
        "SELECT id,task_id,title,description,{ITEM_STATUS} AS status,progress,blocker,next_step,
         revision,coalesce(result_version,'') result_version,evidence,coalesce(review,'') review,
         created_at,updated_at FROM task_items i WHERE task_id=? ORDER BY created_at,id"
    ),
        [id],
    )?);
    t["dispatches"] = Value::Array(rounds(c, id, None, user)?);
    Ok(t)
}
pub(crate) fn shared_conn(c: &Connection, id: &str) -> Result<Value> {
    detail(c, id, false)
}
fn list(c: &Connection, session: Option<&str>, args: &Value) -> Result<Value> {
    let agent = match session {
        Some(s) => local_agent(c, s)?,
        None => None,
    };
    let mut stmt=c.prepare("SELECT w.id FROM workstreams w WHERE (?1 IS NULL OR status=?1)
 AND (?2 IS NULL OR EXISTS(SELECT 1 FROM workstream_projects l WHERE l.workstream_id=w.id AND l.project_id=?2) OR EXISTS(SELECT 1 FROM task_peer_projects l WHERE l.workstream_id=w.id AND l.project_id=?2))
 AND (?3=0 OR owner_agent_id=?4 OR (?4 IS NULL AND owner_agent_id IS NULL AND lead_session_id=?8)) AND (?5 IS NULL OR visibility=?5)
 AND (?6 IS NULL OR EXISTS(SELECT 1 FROM dispatches d WHERE d.task_id=w.id AND d.id=?6)) AND (?7=0 OR
  coalesce((SELECT max(id) FROM task_activities WHERE task_id=w.id AND kind!='task_reviewed'),0)
  > coalesce((SELECT max(json_extract(data,'$.reviewed_through')) FROM task_activities
    WHERE task_id=w.id AND session_id=w.lead_session_id AND kind='task_reviewed'),0)
  OR EXISTS(SELECT 1 FROM dispatch_reconcile r JOIN dispatches d ON r.original_id=d.message_id WHERE d.task_id=w.id))
 ORDER BY w.updated_at DESC,w.id")?;
    let ids = stmt.query_map(
        params![
            args["status"].as_str(),
            args["project_id"].as_str(),
            args["mine"] == true,
            agent,
            args["visibility"].as_str(),
            args["dispatch_id"].as_str(),
            args["pending_changes"] == true,
            session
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
        // Reconciliation only appears on the local user's board, never in shared counts.
        if session.is_none() {
            let count: i64 = c.query_row(
                "SELECT count(*) FROM dispatch_reconcile f
                 JOIN dispatches d ON d.message_id=f.original_id WHERE d.task_id=?",
                [&id],
                |r| r.get(0),
            )?;
            t["counts"]["reconciliation"] = count.into();
        }
        t["can_manage"] = json!(match session {
            Some(s) => can_manage_task_conn(c, s, &id)?,
            None => true,
        });
        t["can_edit_documents"] = json!(t["visibility"] == "normal");
        items.push(t)
    }
    Ok(json!({"items":items,"next_cursor":cursor}))
}
pub(crate) fn read(db: &Db, session: Option<&str>, name: &str, args: &Value) -> Result<Value> {
    let conn = db.read();
    let c = &conn.unchecked_transaction()?;
    if name == "task_projects" {
        if let Some(who) = session {
            if local_agent(c, who)?.is_none() && ordinary_project(c, who)?.is_none() {
                return Err(denied());
            }
        }
        return Ok(json!({"items":crate::workspace::linked_tasks::projects(c)?}));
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
        "task_targets" => {
            let caller = session.ok_or_else(denied)?;
            if !can_manage_task_conn(c, caller, id)? {
                return Err(denied());
            }
            let project = field(args, "project_id")?;
            if project.starts_with("peer:") {
                return crate::workspace::linked_tasks::targets(c, id, project, args);
            }
            let paths=rows(c,"SELECT w.id AS path_id,w.canonical_path AS cwd FROM workstreams t
                JOIN workstream_projects l ON l.workstream_id=t.id JOIN projects p ON p.id=l.project_id
                JOIN workspace_paths w ON w.project_id=p.id
                WHERE t.id=? AND t.status='active' AND p.id=? AND p.visibility='normal'
                AND p.id!='noending-system' AND NOT EXISTS(SELECT 1 FROM project_agents WHERE project_id=p.id)
                ORDER BY w.id", params![id,project])?;
            if paths.is_empty() {
                return Err(denied());
            }
            let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize;
            let offset = args["after"].as_u64().unwrap_or(0);
            // A lead may inspect routing metadata, never another project's prompts or titles.
            let mut items=rows(c,"SELECT s.id AS session_id,s.agent_tool AS tool,s.workspace_path_id AS path_id
                FROM sessions s JOIN project_session_membership m ON m.session_id=s.id
                WHERE m.project_id=? AND s.id!=? AND s.archived_at IS NULL
                AND s.agent_tool IN ('codex','claude_code','pi','antigravity') AND trim(s.root_native_session_id)!=''
                ORDER BY s.id LIMIT ? OFFSET ?",params![project,caller,limit+1,offset])?;
            let cursor = (items.len() > limit).then(|| offset + limit as u64);
            items.truncate(limit);
            Ok(json!({"project_id":project,"paths":paths,"items":items,"next_cursor":cursor}))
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
            t["can_edit_documents"] = json!(t["visibility"] == "normal");
            if t["can_manage"] == true {
                t["reconcile_pending"] = Value::Array(rows(
                    c,
                    "SELECT f.message_id,d.id AS dispatch_id,f.created_at FROM dispatch_reconcile f
                     JOIN dispatches d ON f.original_id=d.message_id
                     WHERE d.task_id=? ORDER BY f.created_at,f.message_id",
                    [id],
                )?);
            }
            let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100);
            let mut activities=rows(c,"SELECT id,task_id,item_id,session_id AS actor,kind,created_at,data FROM task_activities WHERE task_id=?1 AND (?2 IS NULL OR id<?2) ORDER BY id DESC LIMIT ?3",params![id,args["before"].as_i64(),limit+1])?;
            if activities.len() > limit as usize {
                activities.pop();
                t["next_cursor"] = activities.last().unwrap()["id"].clone();
            }
            for activity in &mut activities {
                activity["data"] = serde_json::from_str(field(activity, "data")?)?;
            }
            t["activities"] = Value::Array(activities);
            Ok(t)
        }
        "dispatch_get" => rounds(c, id, Some(field(args, "dispatch_id")?), session.is_none())?
            .pop()
            .ok_or_else(denied),
        "document_list" | "document_get" => {
            let edit = task_flow::writable(c, id).is_ok();
            documents::read(
                c,
                id,
                &doc_args(
                    args,
                    if name == "document_list" {
                        "documents"
                    } else {
                        "document"
                    },
                )?,
                session,
                edit,
            )
        }
        _ => Err(invalid()),
    }
}
