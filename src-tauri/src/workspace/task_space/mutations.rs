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
fn check_pair(c: &Connection, task: &str, owner: Option<&str>, lead: Option<&str>) -> Result<()> {
    let Some(lead) = lead else {
        return Err(denied());
    };
    if !valid_lead(c, task, owner, lead)? {
        return Err(denied());
    }
    Ok(())
}
fn create(c: &Connection, id: &str, s: Option<&str>, a: &Value) -> Result<Value> {
    let own = match s {
        Some(who) => local_agent(c, who)?,
        None => None,
    };
    let owner = a["owner_agent_id"].as_str().or(own.as_deref());
    let lead = a["lead_session_id"].as_str().or(s);
    if s.is_some() && (lead != s || owner != own.as_deref()) {
        return Err(denied());
    }
    let status = if lead.is_some() { "active" } else { "draft" };
    let title = field(a, "title")?.trim();
    let description = a["description"].as_str().unwrap_or("");
    c.execute("INSERT INTO workstreams(id,title,description,owner_agent_id,lead_session_id,status,created_at,updated_at)
 VALUES(?1,?2,?3,?4,?5,?6,?7,?7)",params![id,title,description,owner,lead,status,now()])?;
    crate::storage::context_repo::ensure_workstream_state_conn(c, id)?;
    validate_projects(c, id, a)?;
    if let (Some(session), None) = (s, owner) {
        let project = ordinary_project(c, session)?.ok_or_else(denied)?;
        c.execute(
            "INSERT OR IGNORE INTO workstream_projects(workstream_id,project_id) VALUES(?,?)",
            params![id, project],
        )?;
    }
    if lead.is_some() || owner.is_some() {
        check_pair(c, id, owner, lead)?;
    }
    let mut result = json!({"id":id,"version":1,"status":status});
    if let Some(items) = a["items"].as_array() {
        if items.len() > 100 {
            return Err(other("invalid_arguments: 不能一次创建超过 100 个事项"));
        }
        let mut created = Vec::new();
        let mut event = a.clone();
        event.as_object_mut().ok_or_else(invalid)?.remove("items");
        result["activity_id"] = task_flow::record(c, id, None, s, "task_create", &event)?.into();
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
    owner: Option<String>,
    lead: Option<String>,
    transfer: Option<String>,
    version: i64,
    status: String,
    visibility: String,
}
impl Task {
    fn load(c: &Connection, id: &str) -> Result<Self> {
        c.query_row("SELECT owner_agent_id,lead_session_id,transfer_agent_id,version,status,visibility FROM workstreams WHERE id=?",[id],|r|Ok(Self{owner:r.get(0)?,lead:r.get(1)?,transfer:r.get(2)?,version:r.get(3)?,status:r.get(4)?,visibility:r.get(5)?})).optional()?.ok_or_else(denied)
    }
    fn transfer(
        &self,
        c: &Connection,
        id: &str,
        s: Option<&str>,
        a: &Value,
        manage: bool,
    ) -> Result<()> {
        field(a, "text")?;
        let action = field(a, "action")?;
        let owner = a["owner_agent_id"].as_str();
        let (target, lead) = match action {
            "force" if s.is_none() => (owner, a["lead_session_id"].as_str()),
            "request" if manage => {
                let to = field(a, "owner_agent_id")?;
                if Some(to) == self.owner.as_deref()
                    || !agent::active_agent(c, uuid::Uuid::parse_str(to).map_err(|_| denied())?)?
                {
                    return Err(denied());
                }
                c.execute(
                    "UPDATE workstreams SET transfer_agent_id=? WHERE id=?",
                    params![to, id],
                )?;
                return Ok(());
            }
            "accept" if s.is_some() && self.transfer.is_some() => (self.transfer.as_deref(), s),
            "takeover" if self.owner.is_some() && s.is_some() && s != self.lead.as_deref() => {
                check_pair(c, id, self.owner.as_deref(), self.lead.as_deref())?;
                (self.owner.as_deref(), s)
            }
            _ => return Err(denied()),
        };
        if owner.is_some() && owner != target
            || a["lead_session_id"]
                .as_str()
                .is_some_and(|v| Some(v) != lead)
        {
            return Err(denied());
        }
        check_pair(c, id, target, lead)?;
        revoke(c, id, "负责人变更，请核实原会话")?;
        c.execute("UPDATE workstreams SET owner_agent_id=?,lead_session_id=?,transfer_agent_id=NULL WHERE id=?",params![target,lead,id])?;
        Ok(())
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
    NOT EXISTS(SELECT 1 FROM dispatches WHERE task_id=?1 AND (active=1 OR (delivery IN ('uncertain','delivered') AND verified_stop='')))",[id],|r|r.get::<_,bool>(0))?{return Err(invalid())}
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
            check_pair(c, id, self.owner.as_deref(), self.lead.as_deref())?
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
            if self.owner.is_none() && self.lead.is_some() {
                check_pair(c, id, None, self.lead.as_deref())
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
    let (status,revision,version,evidence):(String,i64,Option<String>,String)=c.query_row("SELECT status,revision,result_version,evidence FROM task_items WHERE id=? AND task_id=?",params![id,task],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or_else(denied)?;
    if a["revision"] != revision {
        return Err(stale());
    }
    let active=c.query_row("SELECT EXISTS(SELECT 1 FROM dispatches WHERE item_id=? AND (active=1 OR (delivery IN ('uncertain','delivered') AND verified_stop='')))",[id],|r|r.get::<_,bool>(0))?;
    let next = if name == "item_review" {
        let result = field(a, "result_version")?;
        if active || status != "review" || version.as_deref() != Some(result) {
            return Err(stale());
        }
        let approved = a["approved"].as_bool().ok_or_else(invalid)?;
        let text = field(a, "text")?;
        let next = if approved { "completed" } else { "active" };
        let review =
            json!({"approved":approved,"text":text,"result_version":result,"evidence":evidence});
        c.execute(
            "UPDATE task_items SET status=?,review=?,revision=revision+1,updated_at=? WHERE id=?",
            params![next, review.to_string(), now(), id],
        )?;
        next
    } else {
        if active
            && ["title", "description"]
                .iter()
                .any(|key| a.get(key).is_some())
        {
            c.execute("UPDATE dispatches SET active=0,feedback='superseded',reason='事项要求已变更',updated_at=?2,
   delivery=CASE WHEN delivery='sending' OR attempted_at IS NOT NULL THEN 'uncertain' ELSE 'revoked' END
   WHERE item_id=?1 AND active=1 AND delivery IN ('queued','sending')",params![id,now()])?;
            if c.query_row("SELECT EXISTS(SELECT 1 FROM dispatches WHERE item_id=? AND (active=1 OR (delivery IN ('uncertain','delivered') AND verified_stop='')))",[id],|r|r.get::<_,bool>(0))?{return Err(other("请先核实并结束当前调度"))}
        }
        let next = a["status"].as_str().unwrap_or(&status);
        if next == "completed"
            || (matches!(status.as_str(), "cancelled" | "completed") && next != "active")
        {
            return Err(invalid());
        }
        if next == "blocked" {
            field(a, "blocker")?;
        }
        if matches!(next, "review" | "cancelled") && active {
            return Err(other("invalid_state: 请先核实并结束当前调度"));
        }
        if next == "cancelled"
            && a["text"]
                .as_str()
                .or(a["progress"].as_str())
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            return Err(other("请说明取消原因"));
        }
        if next == "review" {
            let result = field(a, "result_version")?;
            field(a, "evidence")?;
            if version.as_deref() == Some(result) {
                return Err(stale());
            }
        }
        if a.get("title").is_some() {
            field(a, "title")?;
        }
        c.execute("UPDATE task_items SET status=?2,revision=revision+1,updated_at=?3,
   title=coalesce(json_extract(?4,'$.title'),title),description=coalesce(json_extract(?4,'$.description'),description),
   progress=coalesce(json_extract(?4,'$.progress'),progress),
   blocker=CASE WHEN ?2='blocked' THEN json_extract(?4,'$.blocker') ELSE '' END,
   next_step=coalesce(json_extract(?4,'$.next_step'),next_step),
   result_version=CASE WHEN ?2='review' THEN json_extract(?4,'$.result_version') ELSE result_version END,
   evidence=CASE WHEN ?2='review' THEN json_extract(?4,'$.evidence') ELSE evidence END,
   review=CASE WHEN ?2='review' THEN NULL ELSE review END WHERE id=?1",params![id,next,now(),a.to_string()])?;
        next
    };
    Ok(json!({"item_id":id,"revision":revision+1,"status":next}))
}
pub(super) fn apply(
    c: &Connection,
    id: &str,
    s: Option<&str>,
    name: &str,
    a: &Value,
) -> Result<Value> {
    // The desktop sends untyped JSON. Reject obsolete keys before recording activity.
    if matches!(
        name,
        "task_create" | "task_update" | "item_create" | "item_update"
    ) && ["goal", "scope", "criteria"]
        .iter()
        .any(|key| a.get(key).is_some())
    {
        return Err(invalid());
    }
    let mut data = a.clone();
    let mut out = if name == "task_create" {
        let created = create(c, id, s, a)?;
        if created["items"].is_array() {
            return Ok(created);
        }
        created
    } else {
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
        if matches!(name, "document_save" | "document_restore") {
            let args = doc_args(
                a,
                if name == "document_save" {
                    "save_document"
                } else {
                    "restore_document"
                },
            )?;
            return documents::write(c, id, &args, s, true);
        }
        if !manage && name != "task_transfer" {
            return Err(denied());
        }
        if matches!(name, "task_assign" | "task_review" | "task_stop") {
            let lead = s.ok_or_else(denied)?;
            if name == "task_stop" {
                return apply(c, id, s, "dispatch_cancel", a);
            }
            if t.status != "active" {
                return Err(invalid());
            }
            return if name == "task_assign" {
                assignments::assign(c, id, lead, t.version, a)
            } else {
                assignments::review(c, id, lead, t.version, a)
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
            // A heartbeat acknowledges only the exact snapshot the current lead inspected.
            // The acknowledgement itself must not become the next pending change.
            if name == "task_update" && a.get("reviewed_through").is_some() {
                let who = s.ok_or_else(denied)?;
                if t.status != "active" || a.as_object().is_none_or(|o| o.len() != 3) {
                    return Err(invalid());
                }
                let cursor = a["reviewed_through"].as_i64().ok_or_else(invalid)?;
                let current = c.query_row(
                    "SELECT max(id) FROM task_activities WHERE task_id=? AND kind!='task_reviewed'",
                    [id],
                    |r| r.get::<_, Option<i64>>(0),
                )?;
                if current != Some(cursor) {
                    return Err(stale());
                }
                let previous=c.query_row("SELECT id FROM task_activities WHERE task_id=? AND kind='task_reviewed' AND session_id=? AND json_extract(data,'$.reviewed_through')=?",params![id,who,cursor],|r|r.get::<_,i64>(0)).optional()?;
                let activity = match previous {
                    Some(id) => id,
                    None => {
                        c.execute("INSERT INTO task_activities(task_id,session_id,kind,data,created_at) VALUES(?,?,'task_reviewed',?,?)",params![id,who,json!({"reviewed_through":cursor}).to_string(),now()])?;
                        c.last_insert_rowid()
                    }
                };
                return Ok(
                    json!({"activity_id":activity,"reviewed_through":cursor,"version":t.version}),
                );
            }
            match name {
                "task_transfer" => t.transfer(c, id, s, a, manage)?,
                "task_update" | "task_close" => t.update(c, id, name, a)?,
                _ => return Err(invalid()),
            }
            c.execute("UPDATE workstreams SET version=version+1 WHERE id=?", [id])?;
            json!({"version":t.version+1})
        } else if name == "dispatch_cancel" || (name == "dispatch_create" && t.status == "active") {
            let mut d = dispatch::change(c, s.ok_or_else(denied)?, name, a)?;
            let item = field(&d, "item_id")?;
            // Queuing work does not mean it was accepted. A returned item
            // already became active in item_review and stays active here.
            c.execute(
                "UPDATE task_items SET revision=revision+1,updated_at=?2 WHERE id=?1",
                params![item, now()],
            )?;
            let revision =
                c.query_row("SELECT revision FROM task_items WHERE id=?", [item], |r| {
                    r.get::<_, i64>(0)
                })?;
            d["revision"] = revision.into();
            data = json!({"dispatch_id":d["dispatch_id"],"delivery":d["delivery"]});
            d
        } else if matches!(name, "item_create" | "item_update" | "item_review")
            && (t.status == "active" || (name == "item_create" && t.status == "draft"))
        {
            item(c, id, name, a)?
        } else {
            return Err(invalid());
        }
    };
    let activity = task_flow::record(c, id, out["item_id"].as_str(), s, name, &data)?;
    out["activity_id"] = activity.into();
    Ok(out)
}
