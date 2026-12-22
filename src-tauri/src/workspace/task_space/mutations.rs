//! The caller holds an immediate transaction through receipt insertion.
use super::*;
fn validate_projects(c: &Connection, id: &str, a: &Value) -> Result<()> {
    if let Some(raw) = a.get("project_ids") {
        let ids: Vec<String> = serde_json::from_value(raw.clone())?;
        for p in ids.iter().filter(|p| !p.starts_with("peer:")) {
            if p=="noending-system" || !c.query_row("SELECT EXISTS(SELECT 1 FROM projects WHERE id=? AND visibility='normal' AND id NOT IN (SELECT project_id FROM project_agents))",[p],|r|r.get::<_,bool>(0))?{return Err(denied())}
        }
        set_projects_conn(c, id, &ids)?;
    }
    Ok(())
}
fn check_lead(c: &Connection, task: &str, lead: Option<&str>) -> Result<()> {
    if !valid_lead(c, task, lead.ok_or_else(denied)?)? {
        return Err(denied());
    }
    Ok(())
}
fn create(c: &Connection, id: &str, s: Option<&str>, a: &Value) -> Result<Value> {
    if s.is_some() && a.get("lead_session_id").is_some() {
        return Err(denied());
    }
    let lead = s.or(a["lead_session_id"].as_str());
    let status = if lead.is_some() { "active" } else { "draft" };
    let title = field(a, "title")?.trim();
    let description = a["description"].as_str().unwrap_or("");
    c.execute(
        "INSERT INTO workstreams(id,title,description,lead_session_id,status,created_at,updated_at)
 VALUES(?1,?2,?3,?4,?5,?6,?6)",
        params![id, title, description, lead, status, now()],
    )?;
    validate_projects(c, id, a)?;
    if let Some(project) = lead
        .map(|who| ordinary_project(c, who))
        .transpose()?
        .flatten()
    {
        c.execute(
            "INSERT OR IGNORE INTO workstream_projects(workstream_id,project_id) VALUES(?,?)",
            params![id, project],
        )?;
    }
    if lead.is_some() {
        check_lead(c, id, lead)?;
    }
    task_flow::record(c, id, s, "task_create")?;
    let mut result = json!({"id":id,"version":1,"status":status});
    if let Some(items) = a["items"].as_array() {
        if items.len() > 100 {
            return Err(other("invalid_arguments: 不能一次创建超过 100 个事项"));
        }
        let mut created = Vec::new();
        for entry in items {
            created.push(apply(c, id, s, "item_create", entry)?);
        }
        result["items"] = created.into();
    }
    Ok(result)
}
// A queued native submission may already have crossed the process boundary.
fn revoke(c: &Connection, id: &str, reason: &str) -> Result<()> {
    c.execute("UPDATE dispatches SET active=0,reason=?2,updated_at=?3,
 delivery=CASE WHEN delivery='delivered' THEN delivery WHEN delivery='sending' OR attempted_at IS NOT NULL THEN 'uncertain' ELSE 'revoked' END,
 feedback='superseded' WHERE task_id=?1 AND active=1",params![id,reason,now()])?;
    Ok(())
}
struct Task {
    lead: Option<String>,
    version: i64,
    status: String,
    visibility: String,
}
impl Task {
    fn load(c: &Connection, id: &str) -> Result<Self> {
        c.query_row(
            "SELECT lead_session_id,version,status,visibility FROM workstreams WHERE id=?",
            [id],
            |r| {
                Ok(Self {
                    lead: r.get(0)?,
                    version: r.get(1)?,
                    status: r.get(2)?,
                    visibility: r.get(3)?,
                })
            },
        )
        .optional()?
        .ok_or_else(denied)
    }
    fn transfer(&self, c: &Connection, id: &str, sender: Option<&str>, a: &Value) -> Result<()> {
        let next = field(a, "lead_session_id")?;
        let text = field(a, "text")?.trim();
        if self.lead.as_deref() == Some(next)
            || (sender.is_some() && matches!(self.status.as_str(), "completed" | "cancelled"))
        {
            return Err(invalid());
        }
        check_lead(c, id, Some(next))?;
        let title: String = c.query_row("SELECT title FROM workstreams WHERE id=?", [id], |r| {
            r.get(0)
        })?;
        let status = match self.status.as_str() {
            "active" => "进行中",
            "paused" => "已暂停",
            "draft" => "草稿",
            "cancelled" => "已取消",
            "completed" => "已完成",
            _ => return Err(invalid()),
        };
        let notice=format!("【任务交接】{title}（{status}）\n任务 ID：{id}\n\n{text}\n\n请用 task_get 核对当前负责会话和任务状态。仅在本会话仍负责且任务进行中时接续。先核实在途工作，避免重复派工。");
        if notice.len() > 65536
            || notice
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(other("invalid_arguments: 交接信含控制字符或超过 64 KiB"));
        }
        // Revocation, reassignment, notification, activity and receipt all
        // share the same transaction. No recipient confirmation is needed.
        revoke(c, id, "负责会话变更，请核实原会话")?;
        c.execute(
            "UPDATE workstreams SET lead_session_id=?,reviewed_through=0 WHERE id=?",
            params![next, id],
        )?;
        crate::storage::mailbox::insert_message(c, &new_id(), next, sender, &notice)
    }
    fn update(&self, c: &Connection, id: &str, name: &str, a: &Value) -> Result<()> {
        let status = a["status"].as_str().unwrap_or(&self.status);
        let visibility = a["visibility"].as_str().unwrap_or(&self.visibility);
        if !matches!(visibility, "normal" | "archived") {
            return Err(invalid());
        }
        if name == "task_close" {
            let conclusion = field(a, "conclusion")?;
            if self.status!="active" || !c.query_row("SELECT
    EXISTS(SELECT 1 FROM task_items WHERE task_id=?1 AND status='completed') AND
    NOT EXISTS(SELECT 1 FROM task_items WHERE task_id=?1 AND status NOT IN ('completed','cancelled')) AND
    NOT EXISTS(SELECT 1 FROM dispatch_reconcile r JOIN dispatches d ON r.original_id=d.message_id WHERE d.task_id=?1) AND
    NOT EXISTS(SELECT 1 FROM dispatches WHERE task_id=?1 AND (active=1 OR (delivery IN ('uncertain','delivered') AND stop_verified=0)))",[id],|r|r.get::<_,bool>(0))?{return Err(invalid())}
            c.execute(
                "UPDATE workstreams SET status='completed',conclusion=? WHERE id=?",
                params![conclusion, id],
            )?;
            return Ok(());
        }
        if status != self.status
            && !matches!(
                (self.status.as_str(), status),
                ("draft" | "paused" | "completed" | "cancelled", "active")
                    | ("active", "paused")
                    | ("draft" | "active" | "paused", "cancelled")
            )
        {
            return Err(invalid());
        }
        if status == "active" && visibility == "normal" {
            check_lead(c, id, self.lead.as_deref())?
        }
        if matches!(self.status.as_str(), "completed" | "cancelled")
            && status == self.status
            && visibility == self.visibility
        {
            return Err(invalid());
        }
        if a.get("title").is_some() {
            field(a, "title")?;
        }
        if let Some(date) = a["due_at"].as_str() {
            chrono::DateTime::parse_from_rfc3339(date).map_err(|_| other("期限需为有效时间"))?;
        }
        let fields_changed = c.query_row(
            "SELECT title IS NOT coalesce(json_extract(?2,'$.title'),title)
              OR description IS NOT coalesce(json_extract(?2,'$.description'),description)
             FROM workstreams WHERE id=?1",
            params![id, a.to_string()],
            |r| r.get::<_, bool>(0),
        )?;
        let mut projects_changed = false;
        if a.get("project_ids").is_some() {
            let projects =
                || crate::storage::workstream_projects::project_ids_for_workstream(c, id);
            let before = projects()?;
            validate_projects(c, id, a)?;
            let after = projects()?;
            if self.lead.is_some() {
                check_lead(c, id, self.lead.as_deref())
                    .map_err(|_| other("请保留负责会话所属项目，或先变更负责会话。"))?;
            }
            projects_changed = before != after;
        }
        if status != "active" || visibility != "normal" || fields_changed || projects_changed {
            revoke(c, id, "任务状态或项目关联已变化")?
        }
        c.execute("UPDATE workstreams SET status=?2,visibility=?3,
   title=coalesce(json_extract(?4,'$.title'),title),description=coalesce(json_extract(?4,'$.description'),description),
   priority=coalesce(json_extract(?4,'$.priority'),priority),
   due_at=CASE WHEN json_type(?4,'$.due_at') IS NULL THEN due_at ELSE json_extract(?4,'$.due_at') END
   WHERE id=?1",params![id,status,visibility,a.to_string()])?;
        Ok(())
    }
}
fn item(c: &Connection, task: &str, name: &str, a: &Value) -> Result<Value> {
    if name == "item_create" {
        let id = new_id();
        c.execute("INSERT INTO task_items(id,task_id,title,description,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?5)",
  params![id,task,field(a,"title")?.trim(),a["description"].as_str().unwrap_or(""),now()])?;
        return Ok(json!({"id":id,"item_id":id,"revision":1}));
    }
    let id = field(a, "item_id")?;
    let (status, revision): (String, i64) = c
        .query_row(
            "SELECT status,revision FROM task_items WHERE id=? AND task_id=?",
            params![id, task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(denied)?;
    if a["revision"] != revision {
        return Err(stale());
    }
    let next = a["status"].as_str().unwrap_or(&status);
    if (!a["status"].is_null() && !matches!(next, "active" | "cancelled"))
        || (matches!(status.as_str(), "completed" | "cancelled") && next != "active")
    {
        return Err(invalid());
    }
    let conclusion = if next == "cancelled" {
        field(a, "text")?
    } else {
        if !a["text"].is_null() {
            return Err(invalid());
        }
        ""
    };
    if a.get("title").is_some() {
        field(a, "title")?;
    }
    // Editing requirements can retire a queued, never-attempted order.
    // Any other outstanding delivery must be resolved by the lead first.
    if a.get("title").is_some() || a.get("description").is_some() {
        c.execute(
            "UPDATE dispatches SET active=0,feedback='superseded',reason='事项要求已变更',
                   updated_at=?2,delivery='revoked'
                   WHERE item_id=?1 AND active=1 AND delivery='queued' AND attempted_at IS NULL",
            params![id, now()],
        )?;
    }
    ensure_resolved(c, task, id)?;
    c.execute(
        "UPDATE task_items SET status=?2,revision=revision+1,updated_at=?3,
        title=coalesce(?4,title),description=coalesce(?5,description),conclusion=?6 WHERE id=?1",
        params![
            id,
            next,
            now(),
            a["title"].as_str(),
            a["description"].as_str(),
            conclusion
        ],
    )?;
    Ok(json!({"item_id":id,"revision":revision+1,"status":next}))
}

pub(super) fn ensure_resolved(c: &Connection, task: &str, item: &str) -> Result<()> {
    if c.query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatches d WHERE d.task_id=? AND d.item_id=? AND
          (d.active=1 OR (d.delivery IN ('uncertain','delivered') AND d.stop_verified=0)
           OR EXISTS(SELECT 1 FROM dispatch_reconcile r WHERE r.original_id=d.message_id)))",
        params![task, item],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(other("invalid_state: 请先核实并结束当前调度"));
    }
    Ok(())
}

pub(super) fn apply(
    c: &Connection,
    id: &str,
    s: Option<&str>,
    name: &str,
    a: &Value,
) -> Result<Value> {
    // The desktop sends untyped JSON. Reject obsolete keys before recording activity.
    let allowed: &[&str] = match name {
        "task_create" => &[
            "title",
            "description",
            "project_ids",
            "items",
            "lead_session_id",
        ],
        "task_transfer" => &["task_id", "lead_session_id", "text", "version"],
        "task_update" => &[
            "task_id",
            "version",
            "title",
            "description",
            "project_ids",
            "priority",
            "status",
            "visibility",
            "due_at",
            "text",
            "reviewed_through",
            "reconcile_message_id",
        ],
        "item_create" => &["task_id", "title", "description"],
        "item_update" => &[
            "task_id",
            "item_id",
            "revision",
            "title",
            "description",
            "status",
            "text",
        ],
        "task_review" => &[
            "task_id", "item_id", "reply_id", "revision", "approved", "text",
        ],
        _ => &[],
    };
    if !allowed.is_empty() {
        let fields = a.as_object().ok_or_else(invalid)?;
        if fields.keys().any(|k| !allowed.contains(&k.as_str()))
            || ["description", "status", "text", "reply_id"]
                .iter()
                .any(|k| !a[k].is_null() && !a[k].is_string())
        {
            return Err(invalid());
        }
    }
    if name == "task_create" {
        return create(c, id, s, a);
    }
    let mut event = name;
    let mut out = {
        if let Some(who) = s {
            if !can_read_task_conn(c, who, id)? {
                return Err(denied());
            }
        }
        let t = Task::load(c, id)?;
        let manage = match s {
            None => true,
            Some(who) => can_manage_task_conn(c, who, id)?,
        };
        if t.visibility != "normal"
            && !(s.is_none()
                && name == "task_update"
                && a["visibility"] == "normal"
                && a.as_object().is_some_and(|m| m.len() == 3))
        {
            return Err(invalid());
        }
        if !manage {
            return Err(denied());
        }
        if name == "task_stop" {
            return apply(c, id, s, "dispatch_cancel", a);
        }
        if matches!(name, "task_assign" | "task_review") {
            if t.status != "active" {
                return Err(invalid());
            }
            return if name == "task_assign" {
                assignments::assign(c, id, s.ok_or_else(denied)?, t.version, a)
            } else {
                assignments::review(c, id, s, t.version, a)
            };
        }
        if name.starts_with("task_") {
            if a["version"] != t.version {
                return Err(stale());
            }
            if name == "task_update" && a.get("reconcile_message_id").is_some() {
                let who = s.ok_or_else(denied)?;
                if a.as_object().is_none_or(|o| o.len() != 3) {
                    return Err(invalid());
                }
                let message = field(a, "reconcile_message_id")?;
                let dispatch_id:String=c.query_row(
                    "SELECT d.id FROM dispatches d JOIN dispatch_reconcile r ON r.original_id=d.message_id
                     WHERE d.task_id=?1 AND r.message_id=?2
                     UNION SELECT d.id FROM dispatches d JOIN dispatch_replies r ON d.id=r.dispatch_id
                     WHERE d.task_id=?1 AND r.message_id=?2",params![id,message],|r|r.get(0))
                     .optional()?.ok_or_else(denied)?;
                dispatch::reconcile(c, who, id, &dispatch_id, message)?;
                return Ok(
                    json!({"reconciled":true,"dispatch_id":dispatch_id,"version":t.version}),
                );
            }
            // The lead acknowledges only the exact snapshot the current lead inspected.
            // The acknowledgement itself must not become the next pending change.
            if name == "task_update" && a.get("reviewed_through").is_some() {
                let who = s.ok_or_else(denied)?;
                if t.status != "active" || a.as_object().is_none_or(|o| o.len() != 3) {
                    return Err(invalid());
                }
                let cursor = a["reviewed_through"].as_i64().ok_or_else(invalid)?;
                let changed=c.execute("UPDATE workstreams SET reviewed_through=?3 WHERE id=?1 AND lead_session_id=?2 AND change_seq=?3",params![id,who,cursor])?;
                if changed != 1 {
                    return Err(stale());
                }
                return Ok(json!({"reviewed_through":cursor,"version":t.version}));
            }
            match name {
                "task_transfer" => {
                    t.transfer(c, id, s, a)?;
                }
                "task_close" => t.update(c, id, name, a)?,
                "task_update" => {
                    t.update(c, id, name, a)?;
                    let visibility = a["visibility"].as_str().filter(|v| *v != t.visibility);
                    let status = a["status"].as_str().filter(|v| *v != t.status);
                    event = match (visibility, status) {
                        (Some("archived"), _) => "task_archive",
                        (Some("normal"), _) => "task_restore",
                        (_, Some("paused")) => "task_pause",
                        (_, Some("active")) => "task_start",
                        (_, Some("cancelled")) => "task_cancel",
                        _ => name,
                    };
                }
                _ => return Err(invalid()),
            }
            c.execute("UPDATE workstreams SET version=version+1 WHERE id=?", [id])?;
            json!({"version":t.version+1})
        } else if name == "dispatch_cancel" || (name == "dispatch_create" && t.status == "active") {
            let mut d = dispatch::change(c, s.ok_or_else(denied)?, name, a)?;
            let item = field(&d, "item_id")?;
            // Queuing work does not mean it was accepted. A returned item
            // stays active until the next verdict.
            c.execute(
                "UPDATE task_items SET revision=revision+1,updated_at=?2 WHERE id=?1",
                params![item, now()],
            )?;
            let revision =
                c.query_row("SELECT revision FROM task_items WHERE id=?", [item], |r| {
                    r.get::<_, i64>(0)
                })?;
            d["revision"] = revision.into();
            d
        } else if matches!(name, "item_create" | "item_update")
            && (t.status == "active" || (name == "item_create" && t.status == "draft"))
        {
            item(c, id, name, a)?
        } else {
            return Err(invalid());
        }
    };
    task_flow::record(c, id, s, event)?;
    if name == "task_transfer" {
        out["handoff_sent"] = true.into();
        out["lead_session_id"] = a["lead_session_id"].clone();
    }
    Ok(out)
}
