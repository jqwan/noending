//! One read transaction for the object and the grants used to render it.
use super::*;
use rusqlite::Params;
use std::collections::BTreeMap;
#[derive(serde::Serialize)]
pub struct Card {
    status: String,
    priority: String,
    due_at: Option<String>,
    counts: Value,
}
pub(super) struct Summary {
    pub counts: Value,
    pub pending: i64,
    issues: BTreeMap<String, String>,
}

pub(super) fn summary(c: &Connection, id: &str) -> Result<Summary> {
    let mut counts = json!({"total":0,"pending":0,"active":0,"blocked":0,"review":0,"completed":0,"cancelled":0});
    let mut total = 0;
    let mut blocked = 0;
    let mut help = 0;
    let mut st = c.prepare(&format!(
        "SELECT status,count(*),sum(blocked),sum(has_help) FROM {} WHERE task_id=? GROUP BY status",
        task_flow::ITEMS
    ))?;
    let mut rows = st.query([id])?;
    while let Some(row) = rows.next()? {
        let status: String = row.get(0)?;
        let n: i64 = row.get(1)?;
        counts[status] = n.into();
        total += n;
        blocked += row.get::<_, i64>(2)?;
        help += row.get::<_, i64>(3)?;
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
    let issues = if counts["pending"] != 0 || counts["active"] != 0 {
        dispatch::alerts::issues(c, id)?
    } else {
        BTreeMap::new()
    };
    if !issues.is_empty() {
        counts["issues"] = issues.len().into();
    }
    // Read answers remain in round history but need no further attention.
    let resumed = help - blocked;
    counts["replies"] = (replies - resumed).into();
    Ok(Summary {
        counts,
        pending,
        issues,
    })
}

pub(crate) fn card(c: &Connection, id: &str) -> Result<(Card, Option<String>)> {
    let counts = summary(c, id)?.counts;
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
                            | "resumed_after_help"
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
    Ok(snapshot(c, id)?.0)
}

fn snapshot(c: &Connection, id: &str) -> Result<(Value, BTreeMap<String, String>)> {
    let mut t=rows(c,"SELECT w.id,w.title,w.description,w.conclusion,w.status,w.visibility,w.priority,w.due_at,w.created_at,w.updated_at,w.lead_session_id,w.version,p.name AS owner_name,
 w.change_seq AS activity_cursor,w.reviewed_through
 FROM workstreams w LEFT JOIN sessions s ON s.id=w.lead_session_id LEFT JOIN workspace_paths wp ON wp.id=s.workspace_path_id LEFT JOIN project_agents a ON a.project_id=wp.project_id LEFT JOIN projects p ON p.id=a.project_id WHERE w.id=?",[id])?.pop().ok_or_else(denied)?;
    let mut projects = crate::workspace::workstream::projects_for_workstream_conn(c, id)?;
    projects.sort_by(|left, right| left.id.cmp(&right.id));
    t["project_ids"] = json!(projects.iter().map(|p| &p.id).collect::<Vec<_>>());
    t["projects"] = serde_json::to_value(projects)?;
    t["overdue"] = json!(
        t["status"] == "active"
            && t["due_at"]
                .as_str()
                .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
                .is_some_and(|due| due < chrono::Utc::now())
    );
    // The board needs actionable rounds separately from normal in-flight work.
    let Summary {
        counts,
        pending,
        issues,
    } = summary(c, id)?;
    t["pending_count"] = pending.into();
    t["counts"] = counts;
    let lead = t["lead_session_id"].as_str().map(str::to_owned);
    t["needs_takeover"] = json!(match lead.as_deref() {
        Some(s) => !valid_lead(c, s)?,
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
    Ok((t, issues))
}
// Only letters explicitly attached to this round may enter its private history.
// Ordinary correspondence between the same sessions remains private mailbox data.
fn supplements(c: &Connection, dispatch: &str) -> Result<Vec<Value>> {
    let mut letters = rows(c, "SELECT m.id AS message_id,m.body,m.created_at,
        coalesce(json_extract(m.headers,'$.answer_to'),m.reply_to) AS answer_to
        FROM dispatches d JOIN mailbox_messages m
          ON m.sender_session_id=d.sender_session_id AND m.recipient_session_id=d.target_session_id
        WHERE d.id=?1 AND (
          (m.reply_to IS NULL AND json_extract(m.headers,'$.supplement_to')=d.message_id)
          OR m.reply_to IN (SELECT h.id FROM mailbox_messages h
            WHERE h.reply_to=d.message_id AND h.dispatch_late IS NOT NULL AND h.feedback='blocked'
              AND h.sender_session_id=d.target_session_id AND h.recipient_session_id=d.sender_session_id))
        ORDER BY m.seq", [dispatch])?;
    // Historical cross-device replies keep only verifiable send metadata after
    // acknowledgement. Match the exact help letter, peer epoch and endpoints.
    letters.extend(rows(
        c,
        "SELECT s.message_id,NULL AS body,
        json_extract(s.payload,'$.created_at') AS created_at,h.id AS answer_to
        FROM dispatches d JOIN mailbox_messages h ON h.reply_to=d.message_id
          AND h.dispatch_late IS NOT NULL AND h.feedback='blocked'
          AND h.sender_session_id=d.target_session_id AND h.recipient_session_id=d.sender_session_id
        JOIN remote_mail_sent s ON s.namespace='personal-mail' AND s.peer_id=h.peer_id
          AND s.actor=d.sender_session_id
          AND json_extract(s.payload,'$.reply_to')=h.remote_id
          AND json_extract(s.payload,'$.target_epoch')=h.remote_epoch
          AND 'peer:'||s.peer_id||':'||json_extract(s.payload,'$.to')=d.target_session_id
          AND json_extract(s.payload,'$.feedback') IS NULL
        WHERE d.id=? ORDER BY s.seq",
        [dispatch],
    )?);
    let remote: Option<String> = c
        .query_row(
            "SELECT json_extract(m.headers,'$.supplements') FROM dispatches d
         JOIN mailbox_messages m ON m.id=d.message_id WHERE d.id=?",
            [dispatch],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    if let Some(remote) = remote {
        let remote: Vec<Value> = serde_json::from_str(&remote)?;
        for letter in remote {
            let (Some(id), Some(body)) = (letter["id"].as_str(), letter["body"].as_str()) else {
                continue;
            };
            if letters.iter().any(|v| v["message_id"] == id) {
                continue;
            }
            letters.push(json!({"message_id":id,"body":body,
                "created_at":letter["created_at"].as_str(),"answer_to":letter["answer_to"].as_str()}));
        }
    }
    Ok(letters)
}
fn rounds(c: &Connection, id: &str, only: Option<&str>, user: bool) -> Result<Vec<Value>> {
    let private = if user {
        ",d.model AS runtime_key,(SELECT body FROM mailbox_messages m WHERE m.id=d.message_id AND m.reply_to IS NULL) AS instruction,d.message_id,d.proof,d.verified_stop,CASE WHEN d.review_reply_id IS NOT NULL THEN d.updated_at END AS reviewed_at"
    } else {
        ""
    };
    let mut rounds = rows(
        c,
        &format!(
            "SELECT d.id,d.task_id,d.item_id,d.round,d.sender_session_id,d.target_session_id,
                    CASE WHEN d.project_id='' OR d.project_id LIKE 'peer:%:' THEN NULL ELSE d.project_id END AS project_id,d.delivery,d.feedback,d.active,d.approved,
                    d.stop_verified,d.created_at,d.updated_at,d.attempted_at,d.confirmed_at,
                    d.selection IS NOT NULL AS automatic,d.attempt,
                    d.accepted_at,d.issue,d.reason{private}
             FROM dispatch_state d
             WHERE d.task_id=?1 AND (?2 IS NULL OR d.id=?2) ORDER BY d.created_at,d.round"
        ),
        params![id, only],
    )?;
    for d in &mut rounds {
        if let Some(Value::String(key)) = d.as_object_mut().and_then(|o| o.remove("runtime_key")) {
            if let Some(label) = dispatch::automatic::models::label(&key) {
                d["launch_model"] = json!(label);
            }
        }
        let cause = dispatch::issue::cause(
            field(d, "delivery")?,
            d["issue"].as_str().unwrap_or_default(),
            d["reason"].as_str().unwrap_or_default(),
        );
        // A pending question or a submitted result takes precedence over
        // diagnostics from the earlier part of this round.
        let paused = !cause.is_empty()
            && d["feedback"] == "replied"
            && !dispatch::should_monitor(c, field(d, "id")?, "replied")?;
        d["issue"] = json!(if paused { "" } else { cause });
        if !user {
            if let Some(row) = d.as_object_mut() {
                row.remove("reason");
            }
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
        if user {
            d["supplements"] = Value::Array(supplements(c, field(d, "id")?)?);
        }
    }
    Ok(rounds)
}
fn detail(c: &Connection, id: &str, user: bool) -> Result<Value> {
    let (mut t, mut issues) = snapshot(c, id)?;
    t["items"] = Value::Array(rows(
        c,
        &format!(
            "SELECT id,task_id,title,status,blocked,has_help AND NOT blocked AS resumed_after_help,
                    self_completed,revision,created_at,updated_at
             FROM {} WHERE task_id=? ORDER BY created_at,id",
            task_flow::ITEMS
        ),
        [id],
    )?);
    if !issues.is_empty() {
        for item in t["items"].as_array_mut().ok_or_else(invalid)? {
            if let Some(issue) = issues.remove(field(item, "id")?) {
                item["issue"] = issue.into();
            }
        }
    }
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

type ItemSnapshots = BTreeMap<String, (Value, Option<String>)>;

// Only local task_get needs the execution directory. Keep the original letter
// ID out of session responses, and never attach a reused tree to a past round.
fn item_snapshots(c: &Connection, task: &Value, session: Option<&str>) -> Result<ItemSnapshots> {
    let mut stmt = c.prepare(
        "SELECT d.item_id,d.message_id,d.target_session_id,w.target FROM dispatches d
         LEFT JOIN item_worktrees w ON w.message_id=d.message_id
         WHERE d.task_id=? AND d.active=1",
    )?;
    let mut rows = stmt.query([field(task, "id")?])?;
    let mut trees = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let Some(mut tree) = crate::workspace::item_worktrees::info(c, &row.get::<_, String>(1)?)?
        else {
            continue;
        };
        if let Some(who) = session {
            if task["lead_session_id"] != who && row.get::<_, String>(2)? != who {
                tree = json!({"item_id":tree["item_id"],"branch":tree["branch"],
                    "base_commit":tree["base_commit"],"path":null,"root_id":null});
            }
        }
        trees.insert(row.get(0)?, (tree, row.get(3)?));
    }
    Ok(trees)
}

fn attach_worktrees(task: &mut Value, mut trees: ItemSnapshots) -> Result<()> {
    if trees.is_empty() {
        return Ok(());
    }
    for (tree, target) in trees.values_mut() {
        if let Some(target) = target {
            super::super::task_development::enrich_item(target, tree);
        }
    }
    for round in task["dispatches"].as_array_mut().ok_or_else(invalid)? {
        if round["active"] == true {
            if let Some((tree, _)) = trees.get(field(round, "item_id")?) {
                round["worktree"] = tree.clone();
            }
        }
    }
    for item in task["items"].as_array_mut().ok_or_else(invalid)? {
        if let Some((tree, _)) = trees.remove(field(item, "id")?) {
            item["worktree"] = tree;
        }
    }
    Ok(())
}

// Cancellation or pausing does not prove that the previous writer stopped.
// Keep these checks visible on the desktop and to a returning lead.
const IN_FLIGHT: &str = "w.visibility='normal' AND w.status!='completed'
    AND (w.status='active' OR EXISTS(
        SELECT 1 FROM dispatches d WHERE d.task_id=w.id AND d.stop_verified=0 AND
        (d.delivery='uncertain' OR (d.delivery='delivered' AND d.active=0))))";

// Select the small desktop landing page before resolving projects and
// dispatch state. Closed tasks must not displace outstanding stop checks.
fn desktop_overview(c: &Connection) -> Result<Value> {
    let cleanups = super::super::task_development::incidents::pending(c, None)?;
    let mut stmt = c.prepare(&format!(
        "WITH recent AS (
          SELECT w.id, (SELECT created_at FROM task_events e
             WHERE e.task_id=w.id AND e.kind='task_close' ORDER BY e.id DESC LIMIT 1) AS closed_at
          FROM workstreams w WHERE w.status='completed' AND w.visibility='normal'
          ORDER BY COALESCE(closed_at,w.updated_at) DESC,w.id LIMIT 5
        )
        SELECT id,closed_at FROM recent UNION ALL
        SELECT w.id,NULL FROM workstreams w
        WHERE ({IN_FLIGHT}) OR (w.id IN (SELECT key FROM json_each(?1)) AND w.id NOT IN (SELECT id FROM recent))"
    ))?;
    let mut selected = stmt.query([serde_json::to_string(&cleanups)?])?;
    let mut items = Vec::new();
    while let Some(row) = selected.next()? {
        let id: String = row.get(0)?;
        let (mut t, issues) = snapshot(c, &id)?;
        t.as_object_mut().ok_or_else(invalid)?.retain(|key, _| {
            matches!(
                key.as_str(),
                "id" | "title"
                    | "status"
                    | "visibility"
                    | "updated_at"
                    | "projects"
                    | "lead_session_id"
                    | "pending_count"
                    | "counts"
                    | "needs_takeover"
            )
        });
        if let Some(reason) = cleanups.get(&id) {
            reason.project(&mut t);
        }
        if let Some(at) = row.get::<_, Option<String>>(1)? {
            t["closed_at"] = at.into();
        }
        if issues.len() == 1 && t["counts"]["checks"] == 0 {
            if let Some((item_id, cause)) = issues.first_key_value() {
                t["incident"] = json!({"item_id":item_id,"cause":cause});
            }
        }
        items.push(t);
    }
    Ok(json!({"items":items}))
}

// Only live checkouts of completed tasks need Git. Release the reader before
// probing them, then apply visibility, ownership and pagination to the result.
fn pending_merges(db: &Db, who: &str) -> Result<Vec<String>> {
    let candidates = {
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        if !valid_lead(&tx, who)? {
            return Err(denied());
        }
        let mut stmt = tx.prepare(
            "SELECT DISTINCT b.task_id FROM task_worktrees b JOIN workstreams w ON w.id=b.task_id
             WHERE w.lead_session_id=? AND w.visibility='normal' AND w.status='completed'
             AND b.phase='ready' AND b.external_removed=0",
        )?;
        let mut candidates = Vec::new();
        for id in stmt.query_map([who], |r| r.get::<_, String>(0))? {
            let id = id?;
            let snapshots = super::super::task_development::snapshot(&tx, &id, false)?;
            candidates.push((id, snapshots));
        }
        candidates
    };
    Ok(candidates
        .into_iter()
        .filter_map(|(id, rows)| {
            rows.into_iter()
                .any(|row| row.resolve(false)["state"] == "pending_merge")
                .then_some(id)
        })
        .collect())
}

// Acknowledging a change does not finish work. Conversely a close event
// can remain unacknowledged long after the last action was taken.
fn leading(
    c: &Connection,
    who: &str,
    offset: usize,
    limit: usize,
    merges: &[String],
) -> Result<Value> {
    let cleanups = super::super::task_development::incidents::pending(c, Some(who))?;
    let mut stmt = c.prepare(&format!(
        "SELECT w.id,w.title,w.status FROM workstreams w
         WHERE w.lead_session_id=?1 AND w.visibility='normal' AND (
            ({IN_FLIGHT}) OR w.status='paused' OR w.id IN (SELECT key FROM json_each(?2))
            OR (w.status='completed' AND w.id IN (SELECT value FROM json_each(?3))))
         ORDER BY w.updated_at DESC,w.id LIMIT ?4 OFFSET ?5"
    ))?;
    let mut rows = stmt.query(params![
        who,
        serde_json::to_string(&cleanups)?,
        serde_json::to_string(merges)?,
        limit + 1,
        offset
    ])?;
    let mut items = Vec::new();
    let mut cursor = None;
    while let Some(row) = rows.next()? {
        if items.len() == limit {
            cursor = Some(offset + limit);
            break;
        }
        let id: String = row.get(0)?;
        let Summary {
            counts, pending, ..
        } = summary(c, &id)?;
        let mut item = json!({"id":id,"title":row.get::<_,String>(1)?,"status":row.get::<_,String>(2)?,
            "counts":counts,"pending_count":pending});
        if item["status"] == "completed" && merges.contains(&id) {
            item["pending_merge"] = true.into();
        }
        if let Some(reason) = cleanups.get(&id) {
            reason.project(&mut item);
        }
        items.push(item);
    }
    Ok(json!({"items":items,"next_cursor":cursor}))
}

fn list(c: &Connection, session: Option<&str>, args: &Value, merges: &[String]) -> Result<Value> {
    let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize;
    let offset = args["after"].as_u64().unwrap_or(0) as usize;
    if let Some(who) = session {
        if !valid_lead(c, who)? {
            return Err(denied());
        }
    }
    if args["scope"] == "leading" {
        return leading(c, session.ok_or_else(denied)?, offset, limit, merges);
    }
    if args["scope"] == "assigned" {
        let who = session.ok_or_else(denied)?;
        return super::letters::assigned(c, who, offset, limit);
    }
    let default_project = if let Some(who) = session {
        if args["project_id"].is_null()
            && args["scope"] != "all"
            && args["mine"] != true
            && args["pending_changes"] != true
            && args["dispatch_id"].is_null()
        {
            session_project(c, who)?
        } else {
            None
        }
    } else {
        None
    };
    let cleanups = super::super::task_development::incidents::pending(c, session)?;
    let mut stmt=c.prepare("SELECT w.id FROM workstreams w WHERE (?1 IS NULL OR status=?1)
 AND (?2 IS NULL OR EXISTS(SELECT 1 FROM workstream_projects l WHERE l.workstream_id=w.id AND l.project_id=?2) OR EXISTS(SELECT 1 FROM task_peer_projects l WHERE l.workstream_id=w.id AND l.project_id=?2))
 AND (?3=0 OR lead_session_id=?4) AND (?5 IS NULL OR visibility=?5)
 AND (?6 IS NULL OR EXISTS(SELECT 1 FROM dispatches d WHERE d.task_id=w.id AND d.id=?6)) AND (?7=0 OR
  w.change_seq > w.reviewed_through OR w.id IN (SELECT key FROM json_each(?8))
)
 ORDER BY CASE WHEN ?1='completed' THEN (SELECT created_at FROM task_events
  WHERE task_id=w.id AND kind='task_close' ORDER BY id DESC LIMIT 1) END DESC,w.updated_at DESC,w.id")?;
    let ids = stmt.query_map(
        params![
            args["status"].as_str(),
            args["project_id"].as_str().or(default_project.as_deref()),
            args["mine"] == true,
            session,
            args["visibility"].as_str(),
            args["dispatch_id"].as_str(),
            args["pending_changes"] == true,
            serde_json::to_string(&cleanups)?,
        ],
        |r| r.get::<_, String>(0),
    )?;
    let mut skip = offset;
    let mut items = vec![];
    let mut cursor = None;
    for id in ids {
        let id = id?;
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if items.len() == limit {
            cursor = Some(offset + limit);
            break;
        }
        let mut t = overview(c, &id)?;
        if let Some(reason) = cleanups.get(&id) {
            reason.project(&mut t);
        }
        t["can_manage"] = json!(match session {
            Some(s) => can_manage_task_conn(c, s, &id)?,
            None => true,
        });
        items.push(t)
    }
    Ok(json!({"items":items,"next_cursor":cursor}))
}
pub(super) fn follow_ups(c: &Connection, id: &str, lead: Option<&str>) -> Result<Vec<Value>> {
    rows(c, "SELECT id,json_extract(definition,'$.name') AS name,next_at
        FROM session_schedules WHERE session_id=?1 AND next_at IS NOT NULL AND json_valid(definition)
        AND json_extract(definition,'$.task_id')=?2 ORDER BY next_at,id",params![lead,id])
}

pub(crate) fn read(db: &Db, session: Option<&str>, name: &str, args: &Value) -> Result<Value> {
    let merges = if name == "task_list" && args["scope"] == "leading" {
        pending_merges(db, session.ok_or_else(denied)?)?
    } else {
        Vec::new()
    };
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    let c = &tx;
    // Dispatch lookups require a verified session, even on a local desktop.
    if name == "task_get" && !args["dispatch_id"].is_null() {
        let who = session.ok_or_else(denied)?;
        if !valid_lead(c, who)? {
            return Err(denied());
        }
        let after = args["after"].as_u64().unwrap_or(0);
        if after > i64::MAX as u64 || !args["task_id"].is_null() {
            return Err(invalid());
        }
        return super::letters::get(c, who, field(args, "dispatch_id")?, after);
    }
    if name == "task_projects" {
        if let Some(who) = session {
            if !valid_lead(c, who)? {
                return Err(denied());
            }
        }
        return Ok(
            json!({"items":crate::workspace::linked_tasks::projects(c)?,"workspaces":crate::workspace::linked_tasks::workspaces(c)?}),
        );
    }
    if name == "task_list" {
        if session.is_none() && args["scope"] == "overview" {
            return desktop_overview(c);
        }
        let mut page = list(c, session, args, &merges)?;
        // The desktop board reads the paged task_list projection. Keep discovery
        // calls lightweight and release the reader before examining Git.
        if session.is_none() && args["scope"] != "all" {
            let tasks = page["items"].as_array_mut().ok_or_else(invalid)?;
            let snapshots = tasks
                .iter()
                .map(|task| super::super::task_development::snapshot(c, field(task, "id")?, true))
                .collect::<Result<Vec<_>>>()?;
            drop(tx);
            drop(conn);
            for (task, rows) in tasks.iter_mut().zip(snapshots) {
                if !rows.is_empty() {
                    task["development"] =
                        Value::Array(rows.into_iter().map(|row| row.resolve(false)).collect());
                }
            }
        }
        return Ok(page);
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
                "SELECT s.id AS session_id,s.title AS title,s.agent_tool AS tool,p.name AS project_name
                FROM sessions s LEFT JOIN project_session_membership m ON m.session_id=s.id
                LEFT JOIN projects p ON p.id=m.project_id
                WHERE s.archived_at IS NULL
                ORDER BY coalesce(s.last_activity_at,s.started_at) DESC,s.id",
                [],
            )? {
                if valid_lead(c, field(&row, "session_id")?)? {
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
            let items = item_snapshots(c, &t, session)?;
            let snapshots = super::super::task_development::snapshot(
                c,
                id,
                session.is_none_or(|s| t["lead_session_id"] == s),
            )?;
            t["workspace_id"] = json!(c.query_row(
                "SELECT value FROM settings WHERE key='dispatch.workspace_id'",
                [],
                |r| r.get::<_, String>(0)
            )?);
            t["can_manage"] = json!(match session {
                None => true,
                Some(s) => can_manage_task_conn(c, s, id)?,
            });
            if t["can_manage"] == true {
                if let Some(reason) =
                    super::super::task_development::incidents::pending(c, session)?.get(id)
                {
                    reason.project(&mut t);
                }
                // Only the desktop or the actual lead may see its own timers.
                // Never project the prompt into task lists or shared history.
                let plans = follow_ups(c, id, t["lead_session_id"].as_str())?;
                if !plans.is_empty() {
                    t["follow_ups"] = Value::Array(plans);
                }
            }
            let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 100);
            let mut activities=rows(c,"SELECT id,actor,kind,lead_session_id,created_at FROM task_events WHERE task_id=?1 AND (?2 IS NULL OR id<?2) ORDER BY id DESC LIMIT ?3",params![id,args["before"].as_i64(),limit+1])?;
            if activities.len() > limit as usize {
                activities.pop();
                t["next_cursor"] = activities.last().unwrap()["id"].clone();
            }
            t["activities"] = Value::Array(activities);
            drop(tx);
            drop(conn);
            attach_worktrees(&mut t, items)?;
            if !snapshots.is_empty() {
                t["development"] = Value::Array(
                    snapshots
                        .into_iter()
                        .map(|row| row.resolve(false))
                        .collect(),
                );
            }
            Ok(t)
        }
        "dispatch_get" => rounds(c, id, Some(field(args, "dispatch_id")?), session.is_none())?
            .pop()
            .ok_or_else(denied),
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod correspondence_tests {
    use super::*;

    #[test]
    fn round_history_collects_only_attached_letters_and_keeps_shared_projection_private() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("data/noending.db")).unwrap();
        let c = db.write();
        c.execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path)
            VALUES('lead','codex','lead','test','test'),('worker','codex','worker','test','test'),('other','codex','other','test','test');
            INSERT INTO workstreams(id,title,status,lead_session_id,created_at,updated_at) VALUES('t','Task','active','lead','1','1');
            INSERT INTO task_items(id,task_id,title,status,created_at,updated_at) VALUES('i','t','Item','active','1','1');").unwrap();
        let original = new_id();
        let help = new_id();
        let append = new_id();
        let answer = new_id();
        let legacy = new_id();
        let remote = new_id();
        let unstamped = new_id();
        let send = |id: &str,
                    from: &str,
                    to: &str,
                    reply: Option<&str>,
                    feedback: Option<&str>,
                    headers: Value,
                    body: &str| {
            c.execute("INSERT INTO mailbox_messages(id,sender_session_id,recipient_session_id,reply_to,dispatch_late,feedback,headers,body,created_at,reply_required)
                VALUES(?1,?2,?3,?4,CASE WHEN ?5 IS NOT NULL THEN 0 END,?5,?6,?7,'2026-12-26T10:00:00Z',?8)",
                params![id,from,to,reply,feedback,headers.to_string(),body,id==original]).unwrap();
        };
        send(
            &original,
            "lead",
            "worker",
            None,
            None,
            json!({"supplements":[
            {"id":remote,"body":"remote-append","created_at":"2026-12-26T10:01:00Z","answer_to":help},
            {"id":append,"body":"duplicate-copy"}, {"id":unstamped,"body":"older-remote"}]}),
            "original-secret",
        );
        c.execute("INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,target_session_id,project_id,native_id,tool,path_id,message_id,delivery,attempted_at,created_at,updated_at)
            VALUES('d','t','i',1,(SELECT value FROM settings WHERE key='dispatch.workspace_id'),'lead','worker','','worker','codex','',?1,'delivered','1','2026-12-26T10:00:00Z','1')",[&original]).unwrap();
        send(
            &help,
            "worker",
            "lead",
            Some(&original),
            Some("blocked"),
            json!({}),
            "help-secret",
        );
        send(
            &append,
            "lead",
            "worker",
            None,
            None,
            json!({"supplement_to":original}),
            "local-append",
        );
        send(
            &answer,
            "lead",
            "worker",
            None,
            None,
            json!({"supplement_to":original,"answer_to":help}),
            "new-answer",
        );
        send(
            &legacy,
            "lead",
            "worker",
            Some(&help),
            None,
            json!({}),
            "legacy-answer",
        );
        let unrelated = new_id();
        send(
            &unrelated,
            "lead",
            "worker",
            None,
            None,
            json!({}),
            "ordinary-private",
        );
        send(
            &new_id(),
            "other",
            "worker",
            None,
            None,
            json!({"supplement_to":original}),
            "foreign-sender",
        );
        send(
            &new_id(),
            "lead",
            "other",
            Some(&help),
            None,
            json!({}),
            "wrong-recipient",
        );
        send(
            &new_id(),
            "lead",
            "worker",
            None,
            None,
            json!({"supplement_to":new_id()}),
            "another-round",
        );
        send(
            &new_id(),
            "lead",
            "worker",
            Some(&unrelated),
            None,
            json!({}),
            "ordinary-reply",
        );
        let private = rounds(&c, "t", None, true).unwrap().remove(0);
        let letters = private["supplements"].as_array().unwrap();
        assert_eq!(
            letters
                .iter()
                .map(|v| v["body"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "local-append",
                "new-answer",
                "legacy-answer",
                "remote-append",
                "older-remote"
            ]
        );
        assert_eq!(letters[1]["answer_to"], help);
        assert_eq!(letters[2]["answer_to"], help);
        assert_eq!(letters[3]["created_at"], "2026-12-26T10:01:00Z");
        assert!(letters[4]["created_at"].is_null());
        assert_eq!(private["replies"][0]["body"], "help-secret");
        let shared = rounds(&c, "t", None, false).unwrap().remove(0);
        assert!(shared.get("supplements").is_none());
        assert!(shared.get("instruction").is_none());
        assert!(shared["replies"][0].get("body").is_none());
        assert!(shared["replies"][0].get("message_id").is_none());
        assert!(!shared.to_string().contains(&help));
        // A real review emits its verdict time without changing the original letter.
        let submission = new_id();
        send(
            &submission,
            "worker",
            "lead",
            Some(&original),
            Some("review"),
            json!({}),
            "submitted",
        );
        c.execute("UPDATE dispatches SET review_reply_id=?1,active=0,closure='ended',updated_at='2026-12-26T10:05:00Z' WHERE id='d'",[submission]).unwrap();
        let reviewed = rounds(&c, "t", None, true).unwrap().remove(0);
        assert_eq!(reviewed["approved"], false);
        assert_eq!(reviewed["reviewed_at"], "2026-12-26T10:05:00Z");
        assert_eq!(reviewed["instruction"], "original-secret");
    }
    #[test]
    fn old_remote_answers_require_the_exact_help_peer_epoch_and_endpoints() {
        let root = tempfile::tempdir().unwrap();
        let db = Db::open(&root.path().join("data/noending.db")).unwrap();
        let c = db.write();
        let peer = new_id();
        let worker = new_id();
        let address = format!("peer:{peer}:{worker}");
        let original = new_id();
        let help = new_id();
        let native_help = new_id();
        c.execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('lead','codex','lead','test','test');
            INSERT INTO workstreams(id,title,status,lead_session_id,created_at,updated_at) VALUES('t','Task','active','lead','1','1');
            INSERT INTO task_items(id,task_id,title,status,created_at,updated_at) VALUES('i','t','Item','active','1','1');").unwrap();
        c.execute("INSERT INTO mailbox_messages(id,sender_session_id,body,created_at,reply_required) VALUES(?1,'lead','original','1',1)",[&original]).unwrap();
        c.execute("INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,target_session_id,project_id,native_id,tool,path_id,message_id,delivery,attempted_at,created_at,updated_at)
            VALUES('d','t','i',1,'ours','lead',?1,'',?2,'codex','',?3,'delivered','1','1','1')",params![address,worker,original]).unwrap();
        c.execute("INSERT INTO mailbox_messages(id,sender_session_id,recipient_session_id,body,created_at,reply_to,dispatch_late,feedback,peer_id,remote_id,remote_epoch)
            VALUES(?1,?2,'lead','help','1',?3,0,'blocked',?4,?5,'epoch')",params![help,address,original,peer,native_help]).unwrap();
        c.execute("INSERT INTO remote_mail_links(namespace,peer_id,epoch,next_seq,through_seq) VALUES('personal-mail',?1,'ours',10,0)",[&peer]).unwrap();
        let payload = json!({"reply_to":native_help,"target_epoch":"epoch","to":worker,"created_at":"2026-12-26T10:02:00Z","status":"read"});
        let good = new_id();
        c.execute("INSERT INTO remote_mail_sent(namespace,peer_id,message_id,seq,actor,payload) VALUES('personal-mail',?1,?2,1,'lead',?3)",params![peer,good,payload.to_string()]).unwrap();
        for (i, (key, value)) in [
            ("target_epoch", "other-epoch"),
            ("reply_to", "unrelated-help"),
            ("to", "other-worker"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut wrong = payload.clone();
            wrong[key] = value.into();
            c.execute("INSERT INTO remote_mail_sent(namespace,peer_id,message_id,seq,actor,payload) VALUES('personal-mail',?1,?2,?3,'lead',?4)",params![peer,new_id(),i+2,wrong.to_string()]).unwrap();
        }
        c.execute("INSERT INTO remote_mail_sent(namespace,peer_id,message_id,seq,actor,payload) VALUES('personal-mail',?1,?2,5,'other-lead',?3)",params![peer,new_id(),payload.to_string()]).unwrap();
        assert_eq!(
            supplements(&c, "d").unwrap(),
            vec![
                json!({"message_id":good,"body":null,"created_at":"2026-12-26T10:02:00Z","answer_to":help})
            ]
        );
        assert!(rounds(&c, "t", None, false).unwrap()[0]
            .get("supplements")
            .is_none());
    }
}
