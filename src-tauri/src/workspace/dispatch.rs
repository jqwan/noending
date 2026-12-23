//! Local, addressed work orders. Each order references one immutable letter, even before assignment.
//! Only the runtime may claim a pending order, immediately before touching the writer.
pub(crate) mod alerts;
pub(crate) mod automatic;
use crate::{
    error::{other, Result},
    storage::{new_id, now, Db},
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub(crate) const SCHEMA: &str = r#"
INSERT OR IGNORE INTO settings(key,value) VALUES('dispatch.workspace_id',lower(hex(randomblob(16))));
CREATE TABLE IF NOT EXISTS task_peer_cache (
 link TEXT PRIMARY KEY, grant_id TEXT NOT NULL UNIQUE, name TEXT NOT NULL, seen INTEGER NOT NULL,
 revision TEXT NOT NULL, directory TEXT NOT NULL CHECK(json_valid(directory))
);
CREATE TABLE IF NOT EXISTS task_peer_projects (
 workstream_id TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
 project_id TEXT NOT NULL, name TEXT NOT NULL, workspace TEXT NOT NULL,
 PRIMARY KEY(workstream_id,project_id)
);
CREATE TABLE IF NOT EXISTS dispatches (
 id TEXT PRIMARY KEY,
 task_id TEXT REFERENCES workstreams(id) ON DELETE CASCADE,
 item_id TEXT REFERENCES task_items(id) ON DELETE CASCADE,
 round INTEGER NOT NULL CHECK(round>0),
 workspace_id TEXT NOT NULL, sender_session_id TEXT NOT NULL, target_session_id TEXT NOT NULL,
 project_id TEXT NOT NULL,
 native_id TEXT NOT NULL, tool TEXT NOT NULL, path_id TEXT NOT NULL,
 message_id TEXT NOT NULL UNIQUE,
 delivery TEXT NOT NULL DEFAULT 'queued' CHECK(delivery IN ('queued','sending','delivered','uncertain','failed','revoked')),
 feedback TEXT NOT NULL DEFAULT 'none' CHECK(feedback IN ('none','replied','ended','superseded')),
 active INTEGER NOT NULL DEFAULT 1 CHECK(active IN (0,1)),
 approved INTEGER CHECK(approved IN (0,1)),
 verified_stop TEXT NOT NULL DEFAULT '',
 stop_verified INTEGER GENERATED ALWAYS AS (approved IS NOT NULL OR verified_stop!='') VIRTUAL,
 reason TEXT NOT NULL DEFAULT '', proof TEXT NOT NULL DEFAULT '',
 created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
 attempted_at TEXT, confirmed_at TEXT, resumed INTEGER NOT NULL DEFAULT 0,
 CHECK((task_id IS NOT NULL AND item_id IS NOT NULL) OR
       (task_id IS NULL AND item_id IS NULL AND sender_session_id LIKE 'peer:%')),
 UNIQUE(item_id,round)
);
CREATE TABLE IF NOT EXISTS dispatch_control (
 dispatch_id TEXT PRIMARY KEY REFERENCES dispatches(id) ON DELETE CASCADE,
 automatic INTEGER NOT NULL DEFAULT 0 CHECK(automatic IN (0,1)),
 attempt INTEGER NOT NULL DEFAULT 1 CHECK(attempt IN (1,2)),
 scope TEXT NOT NULL DEFAULT '', requested_tool TEXT NOT NULL DEFAULT '',
 accepted_at TEXT, issue TEXT NOT NULL DEFAULT '', notified TEXT NOT NULL DEFAULT '',
 launch_terminal TEXT, observed_terminal TEXT, model TEXT NOT NULL DEFAULT '',
 last_progress TEXT,last_seq INTEGER NOT NULL DEFAULT -1
);
CREATE TRIGGER IF NOT EXISTS dispatch_control_init AFTER INSERT ON dispatches BEGIN
 INSERT INTO dispatch_control(dispatch_id,scope) VALUES(new.id,coalesce(new.task_id,''));
END;
CREATE TABLE IF NOT EXISTS dispatch_exclusions (
 scope TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('session','model','tool')),
 subject TEXT NOT NULL, expires INTEGER, PRIMARY KEY(scope,kind,subject)
);
CREATE UNIQUE INDEX IF NOT EXISTS dispatch_active ON dispatches(item_id) WHERE active=1;
CREATE INDEX IF NOT EXISTS dispatch_task ON dispatches(task_id,created_at);
CREATE INDEX IF NOT EXISTS dispatch_pending ON dispatches(target_session_id,created_at) WHERE active=1;
CREATE INDEX IF NOT EXISTS dispatch_confirmation ON dispatches(updated_at)
 WHERE attempted_at IS NOT NULL AND confirmed_at IS NULL AND delivery IN ('queued','uncertain');
CREATE TRIGGER IF NOT EXISTS dispatch_lost_session AFTER UPDATE OF archived_at,workspace_path_id,root_native_session_id,agent_tool ON sessions
 WHEN new.archived_at IS NOT old.archived_at OR new.workspace_path_id IS NOT old.workspace_path_id
 OR new.agent_tool!=old.agent_tool OR new.root_native_session_id!=old.root_native_session_id BEGIN
 UPDATE dispatches SET active=0,feedback='superseded',reason='会话归属或可用性变化',
 updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
 delivery=CASE WHEN delivery='delivered' THEN delivery WHEN attempted_at IS NULL THEN 'revoked' ELSE 'uncertain' END
 WHERE active=1 AND (target_session_id=old.id OR sender_session_id=old.id);
END;
CREATE TRIGGER IF NOT EXISTS dispatch_lost_project AFTER UPDATE OF project_id ON workspace_paths
 WHEN new.project_id!=old.project_id BEGIN
 UPDATE dispatches SET active=0,feedback='superseded',reason='目标项目已变化',
 updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
 delivery=CASE WHEN delivery='delivered' THEN delivery WHEN attempted_at IS NULL THEN 'revoked' ELSE 'uncertain' END
 WHERE active=1 AND (path_id=old.id OR sender_session_id IN (SELECT id FROM sessions WHERE workspace_path_id=old.id));
END;
CREATE TABLE IF NOT EXISTS dispatch_replies (
 message_id TEXT PRIMARY KEY,dispatch_id TEXT NOT NULL REFERENCES dispatches(id) ON DELETE CASCADE,
 created_at TEXT NOT NULL,late INTEGER NOT NULL CHECK(late IN (0,1))
);
CREATE INDEX IF NOT EXISTS dispatch_feedback ON dispatch_replies(dispatch_id,created_at);
CREATE TABLE IF NOT EXISTS dispatch_reconcile (
 message_id TEXT PRIMARY KEY, original_id TEXT NOT NULL,created_at TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS instruction_immutable BEFORE UPDATE OF body,kind,sender_session_id ON mailbox_messages
 WHEN old.kind='instruction' OR new.kind='instruction' BEGIN
 SELECT RAISE(ABORT,'immutable instruction');
END;
CREATE TRIGGER IF NOT EXISTS dispatch_delete_letter AFTER DELETE ON dispatches BEGIN
 DELETE FROM mailbox_messages WHERE id=old.message_id AND kind='instruction';
END;
CREATE TRIGGER IF NOT EXISTS dispatch_detach_session BEFORE DELETE ON sessions BEGIN
 UPDATE mailbox_messages SET recipient_session_id=NULL WHERE recipient_session_id=old.id AND kind='instruction';
END;
CREATE TRIGGER IF NOT EXISTS dispatch_remove_unsent AFTER UPDATE OF delivery ON dispatches
 WHEN new.delivery IN ('failed','revoked') AND new.attempted_at IS NULL AND new.confirmed_at IS NULL
 AND NOT EXISTS(SELECT 1 FROM dispatch_control WHERE dispatch_id=new.id AND accepted_at IS NOT NULL)
 AND NOT EXISTS(SELECT 1 FROM dispatch_replies WHERE dispatch_id=new.id)
 BEGIN
 UPDATE mailbox_messages SET recipient_session_id=NULL WHERE id=new.message_id AND recipient_session_id=new.target_session_id
 AND read_at IS NULL AND kind='instruction';
 END;
CREATE TABLE IF NOT EXISTS dispatch_unmanaged (session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS mailbox_delivery_receipts (
 k TEXT PRIMARY KEY,message_id TEXT NOT NULL,digest TEXT NOT NULL,created_at TEXT NOT NULL,
 recipient_session_id TEXT
);
CREATE VIEW IF NOT EXISTS visible_mailbox_messages AS
 SELECT m.*,coalesce(d.id,r.dispatch_id) AS dispatch_id
 FROM mailbox_messages m LEFT JOIN dispatches d ON d.message_id=m.id
 LEFT JOIN dispatch_replies r ON r.message_id=m.id
 WHERE m.recipient_session_id IS NOT NULL AND ((d.id IS NULL AND m.kind!='instruction')
 OR d.delivery='delivered' OR d.confirmed_at IS NOT NULL);
"#;

fn field<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a[k].as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| other(format!("invalid_arguments: 缺少 {k}")))
}

fn target(
    c: &Connection,
    task: &str,
    item: &str,
    from: &str,
    to: &str,
    workspace: &str,
) -> Result<(String, String, String, String)> {
    let denied = || other("permission_denied: 当前负责会话、项目或目标已变化");
    if from == to {
        return Err(denied());
    }
    let valid: bool = c.query_row(
        "SELECT EXISTS(
 SELECT 1 FROM workstreams t JOIN task_items i ON t.id=i.task_id
 WHERE t.id=?1 AND i.id=?2 AND t.status='active' AND t.visibility='normal'
 AND i.status IN ('active','pending') AND t.lead_session_id=?3
 AND (SELECT value FROM settings WHERE key='dispatch.workspace_id')=?4)",
        params![task, item, from, workspace],
        |r| r.get(0),
    )?;
    if !valid {
        return Err(denied());
    }
    if to.starts_with("peer:") {
        return super::linked_tasks::target(c, to);
    }
    explicit_target(c, to)
}

// One eligibility check for the picker, peer inventory, permission card and
// actual delivery. Do not query the session and plugin tables per candidate.
pub(super) enum TargetScope<'a> {
    Explicit(&'a str),
    Local {
        lead: &'a str,
        project: Option<&'a str>,
    },
    Linked {
        lead: &'a str,
        task: &'a str,
    },
    Peer,
}
pub(super) fn visit_targets(
    c: &Connection,
    scope: TargetScope<'_>,
    mut visit: impl FnMut(crate::domain::Session) -> bool,
) -> Result<()> {
    use TargetScope::*;
    let filter=match scope {
        Explicit(_)=>"s.id=?1",
        Peer=>"NOT EXISTS(SELECT 1 FROM dispatch_unmanaged u WHERE u.session_id=s.id)",
        Local{..}=>"s.id!=?1 AND (?2 IS NULL OR p.id=?2)",
        Linked{..}=>"s.id!=?1 AND a.project_id IS NULL AND EXISTS(SELECT 1 FROM workstream_projects l WHERE l.workstream_id=?2 AND l.project_id=p.id)",
    };
    let mut stmt = c.prepare_cached(&format!(
        "SELECT s.*,p.id AS project_id,a.agent_id IS NOT NULL AS is_profile
        FROM sessions s LEFT JOIN workspace_paths w ON w.id=s.workspace_path_id
        LEFT JOIN projects p ON p.id=w.project_id LEFT JOIN project_agents a ON a.project_id=p.id
        WHERE s.archived_at IS NULL AND trim(s.root_native_session_id)!=''
        AND (s.workspace_path_id IS NULL OR (p.id!='noending-system' AND p.visibility='normal'))
        AND s.agent_tool IN ('codex','pi','claude_code','antigravity') AND {filter} ORDER BY s.id"
    ))?;
    let mut rows = match scope {
        Explicit(id) => stmt.query([id])?,
        Local { lead, project } => stmt.query(params![lead, project])?,
        Linked { lead, task } => stmt.query([lead, task])?,
        Peer => stmt.query([])?,
    };
    let mut plugins = std::collections::HashMap::new();
    while let Some(r) = rows.next()? {
        let row = crate::storage::row_session(r)?;
        let enabled = match plugins.entry(row.agent.as_str()) {
            std::collections::hash_map::Entry::Occupied(v) => *v.get(),
            std::collections::hash_map::Entry::Vacant(v) => {
                *v.insert(crate::packages::official::enabled_conn(c, row.agent)?)
            }
        };
        if !enabled {
            continue;
        }
        let adapter = crate::adapters::adapter_for(row.agent);
        if !adapter.has_terminal_cli()
            || !matches!(
                adapter.continue_route(&row),
                crate::adapters::ResumeRoute::Terminal
            )
            || (r.get::<_, bool>("is_profile")?
                && super::task_space::local_agent(c, &row.id)?.is_none())
        {
            continue;
        }
        if !visit(row) {
            break;
        }
    }
    Ok(())
}

pub(crate) fn explicit_target(
    c: &Connection,
    to: &str,
) -> Result<(String, String, String, String)> {
    let mut dest = None;
    visit_targets(c, TargetScope::Explicit(to), |row| {
        dest = Some((
            row.project_id.unwrap_or_default(),
            row.agent.as_str().to_owned(),
            row.root_native_session_id,
            row.workspace_path_id.unwrap_or_default(),
        ));
        false
    })?;
    dest.ok_or_else(|| other("unsupported_target: 会话已失效或无法接收工作指令"))
}

pub(crate) fn supports_instruction(c: &Connection, to: &str) -> Result<bool> {
    let mut supported = false;
    visit_targets(c, TargetScope::Explicit(to), |_| {
        supported = true;
        false
    })?;
    Ok(supported)
}

// Only the server-side original carries the instruction and its identity.
pub(crate) fn prompt() -> String {
    crate::terminal::notifications::INCOMING_MAIL_REMINDER.to_owned()
}

pub(super) fn insert_instruction(
    c: &Connection,
    id: &str,
    to: Option<&str>,
    from: &str,
    body: &str,
    link: Option<&str>,
) -> Result<()> {
    c.execute("INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,created_at,kind,origin,peer_id,remote_id)
       VALUES(?1,?2,?3,?4,?5,'instruction',?6,?7,?8)",
       params![id,to,from,body,now(),if link.is_some() {"remote_session"} else {"local"},link,link.map(|_|id)])?;
    Ok(())
}

fn letter(
    c: &Connection,
    task: &str,
    item: &str,
    args: &Value,
    id: &str,
    round: i64,
) -> Result<String> {
    let (name,title,description):(String,String,String)=c.query_row(
        "SELECT t.title,i.title,i.description FROM workstreams t JOIN task_items i ON i.task_id=t.id WHERE t.id=? AND i.id=?",
        params![task,item],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let mut body = format!(
        "【NoEnding 工作指令】第 {round} 轮\n任务 {name}（{task}）\n事项 {title}（{item}）"
    );
    for (label, content) in [
        ("工作要求", description.as_str()),
        ("本轮补充要求", args["instruction"].as_str().unwrap_or("")),
    ] {
        if !content.trim().is_empty() {
            body.push_str(&format!("\n\n{label}\n{}", content.trim()));
        }
    }
    body.push_str(&format!("\n\n用 workspace_tools guide=execution 查本轮执行指南。按项目规则执行，不自行再派工。与用户要求冲突、范围不清或无法回信时停止相关操作。\n请调用 mailbox_reply，传 reply_to={id}、message 和唯一 request_id。交付加 feedback=review，写明改动、已验证和未验证项。受阻加 feedback=blocked 并说明原因。普通反馈省略 feedback。回执不明先查 request_get，不重复发送。未送达不得声称已回信。"));
    let text = body.replace("\r\n", "\n");
    if text.len() > 65536
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(other("invalid_arguments: 工作信件含控制字符或超过 64 KiB"));
    }
    Ok(text)
}

pub(crate) fn change(tx: &Connection, session: &str, name: &str, args: &Value) -> Result<Value> {
    if tx.is_autocommit() {
        return Err(other("invalid_state: 调度需要写事务"));
    }
    let task = field(args, "task_id")?;
    if !super::task_space::can_manage_task_conn(tx, session, task)? {
        return Err(other("permission_denied: 请由当前负责会话操作"));
    }
    let at = now();
    if name == "dispatch_cancel" {
        let id = field(args, "dispatch_id")?;
        let (delivery,feedback,attempted):(String,String,bool)=tx.query_row(
            "SELECT delivery,feedback,attempted_at IS NOT NULL FROM dispatches
             WHERE task_id=?1 AND id=?2 AND (active=1 OR (delivery IN ('uncertain','delivered') AND stop_verified=0))",
            params![task,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?
            .ok_or_else(||other("invalid_state: 当前轮次已结束"))?;
        let replied = delivery == "delivered" && feedback == "replied";
        let must_verify = matches!(delivery.as_str(), "sending" | "uncertain")
            || delivery == "delivered"
            || (delivery == "queued" && attempted);
        let proof = if must_verify {
            field(args, "verified_stop")?
        } else {
            ""
        };
        let reason = if replied {
            field(args, "reason")?
        } else {
            args["reason"].as_str().unwrap_or(if must_verify {
                "已核实停止"
            } else {
                "撤销待发指令"
            })
        };
        let changed=tx.execute("UPDATE dispatches SET active=0,feedback='ended',reason=?3,updated_at=?4,verified_stop=?5,
 delivery=CASE WHEN delivery='sending' OR (delivery='queued' AND attempted_at IS NOT NULL) THEN 'uncertain'
 WHEN delivery='queued' THEN 'revoked' ELSE delivery END WHERE task_id=?1 AND id=?2",
 params![task,id,reason,at,proof])?;
        if changed == 0 {
            return Err(other("invalid_state: 当前轮次已失效"));
        }
        let (item, state): (String, String) = tx.query_row(
            "SELECT item_id,delivery FROM dispatches WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        return Ok(
            json!({"dispatch_id":id,"item_id":item,"delivery":state,"active":false,"feedback":"ended","stop_verified":must_verify}),
        );
    }
    if name != "dispatch_create" {
        return Err(other("invalid_arguments: 未知调度操作"));
    }
    let item = field(args, "item_id")?;
    let workspace = field(args, "workspace_id")?;
    let auto = args["project_id"].as_str();
    let to = args["target_session_id"].as_str().unwrap_or_default();
    let excluded = match &args["exclude_session_ids"] {
        Value::Null => Vec::new(),
        Value::Array(ids) if auto.is_some() => ids
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty() && s.trim() == *s && !s.contains(char::is_control))
                    .ok_or_else(|| other("invalid_arguments: exclude_session_ids 需要有效会话 ID"))
            })
            .collect::<Result<Vec<_>>>()?,
        _ => {
            return Err(other(
                "invalid_arguments: exclude_session_ids 仅用于项目自动派工，须为会话 ID 数组",
            ))
        }
    };
    let selection = auto
        .map(|project| -> Result<_> {
            let tool = args["tool"].as_str();
            let exclude_session_ids =
                automatic::validate(tx, task, item, session, project, tool, &excluded)?;
            Ok(automatic::Selection {
                tool: tool.unwrap_or_default().into(),
                exclude_session_ids,
            })
        })
        .transpose()?;
    let (project, tool, native, path) = if let Some(project) = auto {
        (
            project.to_owned(),
            String::new(),
            String::new(),
            String::new(),
        )
    } else {
        target(
            tx,
            task,
            item,
            session,
            field(args, "target_session_id")?,
            workspace,
        )?
    };
    let (version, revision, round, active): (i64, i64, i64, bool) = tx.query_row(
        "SELECT t.version,i.revision,
 (SELECT coalesce(max(round),0)+1 FROM dispatches WHERE item_id=i.id),
 EXISTS(SELECT 1 FROM dispatches WHERE item_id=i.id AND (active=1 OR (delivery IN ('uncertain','delivered') AND stop_verified=0)))
 FROM workstreams t JOIN task_items i ON t.id=i.task_id WHERE t.id=? AND i.id=?",
        params![task, item],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if args["version"] != version || args["revision"] != revision {
        return Err(other("version_conflict: 请刷新任务与事项"));
    }
    if active {
        return Err(other("invalid_state: 请先核对并结束原调度"));
    }
    let id = new_id();
    let mid = new_id();
    let input = letter(tx, task, item, args, &mid, round)?;
    // An unassigned order or an outgoing peer order has no local inbox yet.
    let recipient = (auto.is_none() && !to.starts_with("peer:")).then_some(to);
    insert_instruction(tx, &mid, recipient, session, &input, None)?;
    tx.execute("INSERT INTO dispatches(id,task_id,item_id,round,sender_session_id,target_session_id,project_id,message_id,created_at,updated_at,workspace_id,tool,native_id,path_id)
 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?9,?10,?11,?12,?13)",
 params![id,task,item,round,session,to,project,mid,at,workspace,tool,native,path])?;
    if let Some(selection) = selection {
        tx.execute(
            "UPDATE dispatch_control SET automatic=1,requested_tool=?2 WHERE dispatch_id=?1",
            params![id, selection.encode()?],
        )?;
    }
    Ok(
        json!({"automatic":auto.is_some(),"dispatch_id":id,"item_id":item,"message_id":mid,"round":round,"target_session_id":to,"delivery":"queued","feedback":"none","active":true}),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Delivery {
    pub id: String,
    pub target_session_id: String,
    pub instruction: String,
    pub message_id: String,
    pub native_id: String,
    pub tool: String,
    pub resumed: bool,
    pub automatic: bool,
}

impl Delivery {
    /// An addressed Codex or Pi terminal can be resumed without entering
    /// a user turn. Wait for its verified event channel before claiming mail.
    pub(crate) fn resume_without_prompt(&self) -> bool {
        cfg!(any(target_os = "macos", windows))
            && !self.automatic
            && matches!(self.tool.as_str(), "codex" | "pi")
    }
}

// Resuming must reserve this exact order only at the first operation
// that can expose the prompt to the worker.
#[derive(Clone, Copy)]
pub(crate) struct ResumeWork<'a> {
    pub delivery: &'a Delivery,
    pub claim: &'a dyn Fn() -> Result<()>,
}

// Inspect without consuming. A busy destination must not starve another target.
pub(crate) fn pending(db: &Db) -> Result<Vec<Delivery>> {
    let c = db.read();
    let mut st=c.prepare("SELECT d.id,d.target_session_id,d.message_id,d.native_id,d.tool,d.resumed,coalesce(k.automatic,0)
 FROM dispatches d LEFT JOIN dispatch_control k ON k.dispatch_id=d.id
 WHERE d.active=1 AND d.target_session_id!='' AND d.target_session_id NOT LIKE 'peer:%'
 AND (d.task_id IS NOT NULL OR EXISTS(SELECT 1 FROM task_peer_cache p WHERE p.link=d.workspace_id AND unixepoch()-p.seen BETWEEN 0 AND 15))
 AND d.delivery='queued' AND d.attempted_at IS NULL
 AND NOT EXISTS(SELECT 1 FROM dispatches x WHERE x.active=1 AND x.target_session_id=d.target_session_id
 AND (x.delivery IN ('sending','uncertain') OR (x.delivery='queued' AND (x.created_at,x.rowid)<(d.created_at,d.rowid))))
 ORDER BY d.updated_at,d.rowid")?;
    let rows = st.query_map([], |r| {
        Ok(Delivery {
            id: r.get(0)?,
            target_session_id: r.get(1)?,
            instruction: prompt(),
            message_id: r.get(2)?,
            native_id: r.get(3)?,
            tool: r.get(4)?,
            resumed: r.get(5)?,
            automatic: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
pub(crate) fn next(db: &Db) -> Result<Option<Delivery>> {
    Ok(pending(db)?.into_iter().next())
}

fn check_selection(c: &Connection, message: &str, session: &str) -> Result<()> {
    let (automatic,task,project):(bool,Option<String>,String)=c.query_row(
        "SELECT k.automatic,d.task_id,d.project_id FROM dispatches d JOIN dispatch_control k ON k.dispatch_id=d.id WHERE d.message_id=?",
        [message],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    if automatic {
        let ordinary = super::task_space::ordinary_project(c, session)?;
        if ordinary.as_ref()!=Some(&project) || (task.is_some() && !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM workstream_projects WHERE workstream_id=? AND project_id=?)",
            params![task,project],|r|r.get::<_,bool>(0))?) {
            return Err(other("permission_denied: 自动派工仅限关联普通项目"));
        }
    }
    Ok(())
}

fn verify(c: &Connection, d: &Delivery, sending: bool) -> Result<()> {
    if d.instruction != prompt() {
        return Err(other("invalid_state: 工作指令已变化"));
    }
    let (task,item,sender,workspace,project,path):(String,String,String,String,String,String)=c.query_row(
 "SELECT coalesce(task_id,''),coalesce(item_id,''),sender_session_id,workspace_id,project_id,path_id FROM dispatches
 WHERE id=?1 AND message_id=?2 AND target_session_id=?3 AND active=1
 AND ((?4 AND delivery='sending' AND attempted_at IS NOT NULL) OR (NOT ?4 AND delivery='queued' AND attempted_at IS NULL))
 AND EXISTS(SELECT 1 FROM mailbox_messages m WHERE m.id=?2 AND m.recipient_session_id=?3 AND m.kind='instruction' AND m.sender_session_id=dispatches.sender_session_id)",
 params![d.id,d.message_id,d.target_session_id,sending],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?.ok_or_else(||other("permission_denied: 原信或关联已失效"))?;
    check_selection(c, &d.message_id, &d.target_session_id)?;
    if task.is_empty() {
        return inbound(
            c,
            &workspace,
            &d.target_session_id,
            &project,
            &d.tool,
            &d.native_id,
            &path,
        );
    }
    if !super::task_space::can_manage_task_conn(c, &sender, &task)? {
        return Err(other("permission_denied: 负责人已变化"));
    }
    if target(c, &task, &item, &sender, &d.target_session_id, &workspace)?
        != (project, d.tool.clone(), d.native_id.clone(), path)
    {
        return Err(other("permission_denied: 投递目标已变化"));
    }
    Ok(())
}

/// A terminal paste and the submit key are separate writes. Losing
/// authorization between them must leave the pasted text unsubmitted.
pub(crate) fn verify_submission(db: &Db, d: &Delivery) -> Result<()> {
    let c = db.read();
    let tx = c.unchecked_transaction()?;
    verify(&tx, d, true)?;
    if unmanaged(&tx, &d.target_session_id)? {
        return Err(other("用户已退出托管"));
    }
    Ok(())
}

/// Reserve the launch only. Without an attempted_at the order remains
/// invisible to mailbox_receive until the original terminal is ready.
pub(crate) fn reserve_native_resume(db: &Db, d: &Delivery) -> Result<()> {
    db.tx(|c| {
        verify(c, d, false)?;
        if unmanaged(c, &d.target_session_id)? {
            return Err(other("用户已退出托管"));
        }
        let changed = c.execute(
            "UPDATE dispatches SET resumed=1 WHERE id=? AND resumed=0",
            [&d.id],
        )?;
        if changed != 1 {
            return Err(other("工作指令已启动原终端"));
        }
        Ok(())
    })
}

pub(crate) fn claim(db: &Db, d: &Delivery, resume: bool) -> Result<()> {
    db.tx(|c|{
 verify(c,d,false)?;
 if unmanaged(c,&d.target_session_id)? {return Err(other("用户已退出托管"))}
 // Only claim a cold launch here when it actually carries the prompt.
 let changed=c.execute("UPDATE dispatches SET delivery='sending',reason='',updated_at=?2,attempted_at=?2,
 resumed=?4
 WHERE id=?1 AND (?4=0 OR resumed=0) AND NOT EXISTS(SELECT 1 FROM dispatches x WHERE x.target_session_id=?3 AND x.active=1
 AND (x.delivery IN ('sending','uncertain') OR (x.delivery='queued' AND x.attempted_at IS NOT NULL)))",
 params![d.id,now(),d.target_session_id,resume])?;
 if changed!=1{return Err(other("invalid_state: 调度已被领取或原目标正忙"))}
 Ok(())
 })
}

pub(crate) fn waiting(db: &Db, id: &str, reason: &str) -> Result<bool> {
    Ok(db.write().execute("UPDATE dispatches SET reason=?2,updated_at=?3 WHERE id=?1 AND active=1 AND delivery='queued' AND attempted_at IS NULL AND reason<>?2",params![id,reason,now()])?==1)
}

// Measure one continuous wait at the head of this destination. Neither
// time spent behind another order nor a known busy turn consumes this window.
// Expiry only stops an unattempted order. It never grants permission to send.
pub(crate) fn await_readiness(db: &Db, id: &str) -> Result<bool> {
    const WAIT: &str = "等待原终端确认就绪，60 秒内未确认将停止。请检查登录、目录信任和插件";
    if waiting(db, id, WAIT)? {
        return Ok(true);
    }
    db.tx(|c| {
        transitions(
            c,
            "UPDATE dispatches SET delivery='failed',active=0,updated_at=?3,
 reason='未发送，无法确认原终端就绪。请检查登录、目录信任和插件，在原会话完成一轮对话后重新派发',
 proof='连续 60 秒未能确认首发条件，未写入'
 WHERE id=?1 AND reason=?2 AND active=1 AND delivery='queued' AND attempted_at IS NULL
 AND julianday(updated_at)<=julianday(?3,'-60 seconds') RETURNING id",
            params![id, WAIT, now()],
        )
    })
}

pub(super) fn record(c: &Connection, id: &str, kind: &str) -> Result<()> {
    if c.query_row(
        "SELECT task_id IS NULL FROM dispatches WHERE id=?",
        [id],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let (task, item): (String, String) = c.query_row(
        "SELECT task_id,item_id FROM dispatches WHERE id=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // A verified reply may arrive before a peer's acceptance receipt.
    // Do not advance unaccepted deliveries, superseded rounds or closed items.
    if matches!(
        kind,
        "dispatch_accepted" | "dispatch_progress" | "dispatch_feedback"
    ) {
        c.execute(
            "UPDATE task_items SET status='active',revision=revision+1,updated_at=?1
             WHERE task_id=?2 AND id=?3 AND status='pending' AND EXISTS(
                SELECT 1 FROM dispatches d JOIN dispatch_control k ON k.dispatch_id=d.id
                JOIN workstreams w ON w.id=d.task_id
                WHERE d.id=?4 AND d.active=1 AND w.status='active' AND w.visibility='normal'
                  AND w.lead_session_id=d.sender_session_id
                  AND (k.accepted_at IS NOT NULL OR d.feedback='replied'))",
            params![now(), task, item, id],
        )?;
    }
    super::task_flow::touch(c, &task)?;
    Ok(())
}

// Update the pending change cursor in the same transaction.
// Drop the RETURNING cursor before any nested write.
pub(crate) fn transitions(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<bool> {
    let mut stmt = c.prepare(sql)?;
    let ids = stmt
        .query_map(p, |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in &ids {
        record(c, id, "dispatch_delivery")?;
    }
    Ok(!ids.is_empty())
}

pub(crate) fn finish(db: &Db, id: &str, state: &str, proof: &str) -> Result<()> {
    if !matches!(
        state,
        "queued" | "delivered" | "uncertain" | "failed" | "revoked"
    ) || proof.is_empty()
    {
        return Err(other("invalid_state: 缺少投递依据"));
    }
    // A queue receipt is durable, never an invitation to send again.
    db.tx(|c|transitions(c,"UPDATE dispatches SET delivery=?2,proof=?3,updated_at=?4,
 reason=CASE ?2 WHEN 'uncertain' THEN '写入结果不明，需人工核实'
 WHEN 'failed' THEN CASE WHEN ?3 LIKE 'unsupported_target:%' THEN '请在原会话手动打开内嵌终端，核对后重新派发' ELSE '无法向原会话提交，请检查终端和目录' END
 WHEN 'revoked' THEN '发前复核未通过' WHEN 'queued' THEN '已提交，等待查收原信或回信' ELSE '' END,
 confirmed_at=CASE WHEN ?2='delivered' THEN ?4 END,
 active=CASE WHEN ?2 IN ('failed','revoked') THEN 0 ELSE active END
 WHERE id=?1 AND active=1 AND (delivery='sending' OR (delivery='queued' AND attempted_at IS NULL AND ?2 IN ('failed','revoked'))) RETURNING id",
 params![id,state,proof,now()]))?;
    Ok(())
}

pub(crate) fn recover(db: &Db) -> Result<()> {
    db.tx(|c|transitions(c,"UPDATE dispatches SET delivery='uncertain',reason='上次写入中断，需核实，禁止自动重发',updated_at=? WHERE delivery='sending' RETURNING id",[now()]))?;
    Ok(())
}

// A common wake signal proves nothing about which letter was received.
// Only the addressed session can confirm a particular attempted order.
pub(crate) fn confirm(db: &Db) -> Result<bool> {
    db.tx(|c| {
        let ts = now();
        let expired = transitions(
            c,
            "UPDATE dispatches SET delivery='uncertain',updated_at=?1,
                reason='已提交但 2 分钟内未收到查收确认或回信，请检查原会话，禁止自动重发'
             WHERE active=1 AND delivery='queued' AND attempted_at IS NOT NULL AND confirmed_at IS NULL
             AND NOT (proof='peer_waiting' AND EXISTS(SELECT 1 FROM task_peer_cache p WHERE dispatches.project_id LIKE 'peer:'||p.link||':%' AND unixepoch()-p.seen BETWEEN 0 AND 15))
             AND julianday(updated_at)<=julianday(?1,'-120 seconds') RETURNING id",
            [&ts],
        )?;
        Ok(expired)
    })
}

// Local and authenticated personal replies can reach this hook. Keep a successfully written
// letter even if linking it fails; a durable exception must then exist.
pub(crate) fn link_reply(
    c: &Connection,
    original: &str,
    reply: &str,
    sender: &str,
    recipient: &str,
) -> Result<()> {
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatches WHERE message_id=?)",
        [original],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let at = now();
    c.execute_batch("SAVEPOINT feedback_link")?;
    let result = attach(c, original, reply, sender, recipient);
    if result.is_err() {
        c.execute_batch("ROLLBACK TO feedback_link")?;
        c.execute(
            "INSERT INTO dispatch_reconcile(message_id,original_id,created_at) VALUES(?,?,?)",
            params![reply, original, at],
        )?;
    }
    c.execute_batch("RELEASE feedback_link")?;
    Ok(())
}

fn attach(
    c: &Connection,
    original: &str,
    reply: &str,
    sender: &str,
    recipient: &str,
) -> Result<()> {
    let at = now();
    let changed=c.execute("INSERT INTO dispatch_replies(message_id,dispatch_id,created_at,late)
 SELECT m.id,d.id,m.created_at,NOT (d.active=1 AND t.status='active' AND t.visibility='normal'
 AND t.lead_session_id IS d.sender_session_id AND i.status IN ('pending','active'))
 FROM dispatches d JOIN workstreams t ON t.id=d.task_id JOIN task_items i ON i.id=d.item_id
 JOIN mailbox_messages m ON m.id=?2 AND m.sender_session_id=?3 AND m.recipient_session_id=?4
 WHERE m.reply_to=?1 AND ((m.origin='local' AND m.peer_id IS NULL) OR
 (m.origin='remote_session' AND d.target_session_id LIKE 'peer:'||m.peer_id||':%' AND m.remote_id IS NOT NULL))
 AND d.workspace_id=(SELECT value FROM settings WHERE key='dispatch.workspace_id')
 AND d.message_id=?1 AND d.sender_session_id=?4 AND d.target_session_id=?3 AND d.attempted_at IS NOT NULL",
 params![original,reply,sender,recipient])?;
    if changed == 1 {
        c.execute("UPDATE dispatches SET feedback=CASE WHEN active=1 AND (SELECT late FROM dispatch_replies WHERE message_id=?2)=0 THEN 'replied' ELSE feedback END,
 delivery=CASE WHEN delivery='uncertain' AND active=0 AND stop_verified=0 THEN delivery ELSE 'delivered' END,confirmed_at=coalesce(confirmed_at,?3),updated_at=?3,
 reason=CASE WHEN active=0 THEN reason ELSE '' END,
 proof=CASE WHEN delivery='delivered' THEN proof ELSE '原收件会话已按原信回复' END
 WHERE message_id=?1",params![original,reply,at])?;
        let id: String = c.query_row(
            "SELECT dispatch_id FROM dispatch_replies WHERE message_id=?",
            [reply],
            |r| r.get(0),
        )?;
        record(c, &id, "dispatch_feedback")?;
    } else {
        return Err(other("invalid_state: 回信与原调度不匹配"));
    }
    Ok(())
}

/// Relink exactly one committed local reply. Replaying a completed repair
/// leaves the original feedback timestamp and the activity log untouched.
pub(crate) fn reconcile(
    c: &Connection,
    session: &str,
    task: &str,
    dispatch_id: &str,
    message_id: &str,
) -> Result<()> {
    if c.is_autocommit() || !super::task_space::can_manage_task_conn(c, session, task)? {
        return Err(other("permission_denied: 请由当前负责会话操作"));
    }
    crate::storage::mailbox::require_id(message_id)?;
    let (original, sender, recipient, linked): (String, String, String, bool) = c
        .query_row(
            "SELECT d.message_id,d.target_session_id,d.sender_session_id,r.message_id IS NOT NULL
         FROM dispatches d JOIN mailbox_messages m ON m.id=?3 AND m.reply_to=d.message_id
           AND ((m.origin='local' AND m.peer_id IS NULL) OR (m.origin='remote_session' AND d.target_session_id LIKE 'peer:'||m.peer_id||':%' AND m.remote_id IS NOT NULL)) AND m.sender_session_id=d.target_session_id
           AND m.recipient_session_id=d.sender_session_id
         LEFT JOIN dispatch_replies r ON r.message_id=m.id AND r.dispatch_id=d.id
         LEFT JOIN dispatch_reconcile q ON q.message_id=m.id AND q.original_id=d.message_id
         WHERE d.task_id=?1 AND d.id=?2 AND d.attempted_at IS NOT NULL
           AND d.workspace_id=(SELECT value FROM settings WHERE key='dispatch.workspace_id')
           AND (q.message_id IS NOT NULL OR r.message_id IS NOT NULL)",
            params![task, dispatch_id, message_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or_else(|| other("invalid_state: 未找到该轮的待关联回信"))?;
    if !linked {
        attach(c, &original, message_id, &sender, &recipient)?;
        c.execute(
            "DELETE FROM dispatch_reconcile WHERE message_id=? AND original_id=?",
            params![message_id, original],
        )?;
    }
    Ok(())
}

pub(crate) fn unmanaged(c: &Connection, session: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatch_unmanaged WHERE session_id=?)",
        [session],
        |r| r.get(0),
    )?)
}

// Only the addressed, attempted, still-authorized round
// can be opened early. An authenticated read or receive acknowledges it.
pub(crate) fn actionable(c: &Connection, session: &str, message: &str) -> Result<bool> {
    valid_instruction(c, session, message, false)
}

/// Further progress and delivery are allowed after an earlier reply, but
/// never after the owner has ended the round or its authority has changed.
pub(crate) fn can_report(c: &Connection, session: &str, message: &str) -> Result<bool> {
    valid_instruction(c, session, message, true)
}

fn valid_instruction(
    c: &Connection,
    session: &str,
    message: &str,
    follow_up: bool,
) -> Result<bool> {
    let round=c.query_row(
        "SELECT coalesce(d.task_id,''),coalesce(d.item_id,''),d.sender_session_id,d.workspace_id,d.project_id,d.tool,d.native_id,d.path_id
         FROM dispatches d JOIN mailbox_messages m ON m.id=d.message_id
         WHERE d.message_id=?1 AND d.target_session_id=?2 AND d.active=1 AND d.attempted_at IS NOT NULL
         AND d.delivery IN ('sending','queued','uncertain','delivered') AND (d.feedback='none' OR (?3 AND d.feedback='replied'))
         AND m.kind='instruction' AND m.recipient_session_id=?2 AND m.sender_session_id=d.sender_session_id
         AND NOT EXISTS(SELECT 1 FROM dispatch_reconcile q WHERE q.original_id=m.id)",
         params![message,session,follow_up], |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,
            (r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?)))).optional()?;
    let Some((task, item, sender, workspace, dest)) = round else {
        return Ok(false);
    };
    if check_selection(c, message, session).is_err() {
        return Ok(false);
    }
    if task.is_empty() {
        return Ok(inbound(c, &workspace, session, &dest.0, &dest.1, &dest.2, &dest.3).is_ok());
    }
    Ok(super::task_space::can_manage_task_conn(c, &sender, &task)?
        && target(c, &task, &item, &sender, session, &workspace)
            .is_ok_and(|current| current == dest))
}

fn inbound(
    c: &Connection,
    link: &str,
    to: &str,
    project: &str,
    tool: &str,
    native: &str,
    path: &str,
) -> Result<()> {
    let online:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM task_peer_cache WHERE link=? AND unixepoch()-seen BETWEEN 0 AND 15)",[link],|r|r.get(0))?;
    if !online
        || unmanaged(c, to)?
        || explicit_target(c, to)? != (project.into(), tool.into(), native.into(), path.into())
    {
        return Err(other("permission_denied: 个人互联授权或接收会话已变化"));
    }
    Ok(())
}
pub(crate) fn eligible(db: &Db, d: &Delivery) -> Result<bool> {
    let c = db.read();
    verify(&c, d, false)?;
    Ok(!unmanaged(&c, &d.target_session_id)?)
}

pub(crate) fn release_unwritten(db: &Db, id: &str) -> Result<()> {
    db.write().execute(
        "UPDATE dispatches SET delivery='queued',resumed=0,attempted_at=NULL,
 reason='发送前状态改变，等待就绪',updated_at=?2 WHERE id=?1 AND delivery='sending' AND active=1",
        params![id, now()],
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) fn fixture() -> (tempfile::TempDir, Db, Value) {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::workspace::home::NoEndingHome::new(
            dir.path().canonicalize().unwrap().to_str().unwrap(),
            None,
        )
        .unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        db.write().execute_batch("
 INSERT INTO projects(id,name,created_at,updated_at) VALUES('p','P','x','x'),('q','Q','x','x'),('a','A','x','x');
 INSERT INTO workspace_paths(id,canonical_path,project_id) VALUES('p','/p','p'),('q','/q','q'),('a','/a','a');
 INSERT INTO project_agents VALUES('021d65d2-77c4-4e86-81c9-b72f54fcb666','a','a');
 INSERT INTO sessions(id,agent_tool,root_native_session_id,workspace_path_id,source_kind,source_path)
 VALUES('s','codex','ns','a','test','/s'),('s2','codex','ns2','a','test','/s2'),
 ('x','codex','nx','p','test','/x'),('y','codex','ny','q','test','/y');
 INSERT INTO workstreams(id,title,created_at,updated_at,status,lead_session_id)
 VALUES('t','T','x','x','active','s');
 INSERT INTO workstream_projects VALUES('t','p');
 INSERT INTO task_items(id,task_id,title,created_at,updated_at) VALUES('i','t','I','x','x'),('j','t','J','x','x');
 ").unwrap();
        let archive = crate::agent::directory(&home).join("021d65d2-77c4-4e86-81c9-b72f54fcb666");
        std::fs::create_dir_all(&archive).unwrap();
        let path = archive.to_str().unwrap();
        let registered = crate::workspace::path_identity_of(path).unwrap();
        db.write()
            .execute(
                "UPDATE workspace_paths SET id=?,canonical_path=? WHERE id='a'",
                params![registered, path],
            )
            .unwrap();
        db.write()
            .execute(
                "UPDATE sessions SET workspace_path_id=?,cwd=? WHERE workspace_path_id='a'",
                params![registered, path],
            )
            .unwrap();
        let a = json!({"task_id":"t","item_id":"i","version":1,"revision":1,"workspace_id":db.get_setting("dispatch.workspace_id").unwrap().unwrap(),
 "target_session_id":"x","instruction":"核对 \"原文\"\n\n $ ' & | % 结束"});
        (dir, db, a)
    }
    fn create(db: &Db, a: &Value) -> Result<Value> {
        db.tx(|c| change(c, "s", "dispatch_create", a))
    }
    fn end(db: &Db, id: &str) {
        db.tx(|c| {
            change(
                c,
                "s",
                "dispatch_cancel",
                &json!({"task_id":"t","dispatch_id":id,"reason":"已复核回复","verified_stop":"核实原会话停止"}),
            )
        })
        .unwrap();
    }
    fn state(db: &Db, id: &str) -> (String, String) {
        db.read()
            .query_row(
                "SELECT delivery,feedback FROM dispatches WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }
    #[test]
    fn dispatch_atomic_freeze_target_rechecks_and_hidden_inbox() {
        let (_dir, db, a) = fixture();
        for (name, value) in [
            ("workspace_id", json!("other")),
            ("target_session_id", json!("s")),
            ("revision", json!(2)),
            ("version", json!(2)),
            ("instruction", json!("bad\u{1b}[201~")),
        ] {
            let mut b = a.clone();
            b[name] = value;
            assert!(create(&db, &b).is_err());
        }
        assert!(db
            .tx(|tx| {
                change(tx, "s", "dispatch_create", &a)?;
                Err::<(), _>(other("injected rollback"))
            })
            .is_err());
        assert!(pending(&db).unwrap().is_empty());
        assert_eq!(db.mailbox_frontier().unwrap(), 0);
        create(&db, &a).unwrap();
        assert!(create(&db, &a).is_err());
        let d = next(&db).unwrap().unwrap();
        assert!(
            !d.instruction.contains(a["instruction"].as_str().unwrap()) && d.instruction == "📩"
        );
        assert_eq!(db.mailbox_list("x", "all", None, 10).unwrap().total, 0);
        assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 0));
        assert!(db.mailbox_read("x", &d.message_id).is_err());
        assert!(db.mailbox_reply_local("x", &d.message_id, "early").is_err());
        assert!(db
            .write()
            .execute(
                "UPDATE mailbox_messages SET body='changed' WHERE id=?",
                [&d.message_id]
            )
            .is_err());
        assert!(db.mailbox_arrivals(0).unwrap().is_empty());
        assert!(eligible(&db, &d).unwrap());
        db.write()
            .execute("INSERT INTO dispatch_unmanaged VALUES('x')", [])
            .unwrap();
        assert!(!eligible(&db, &d).unwrap());
        assert!(claim(&db, &d, false).is_err());
        db.write()
            .execute("DELETE FROM dispatch_unmanaged", [])
            .unwrap();
        claim(&db, &d, true).unwrap();
        assert!(claim(&db, &d, true).is_err());
        assert!(next(&db).unwrap().is_none());
        release_unwritten(&db, &d.id).unwrap();
        assert!(!next(&db).unwrap().unwrap().resumed);
        for (query, restore) in [
            (
                "UPDATE sessions SET archived_at='x' WHERE id='x'",
                "UPDATE sessions SET archived_at=NULL",
            ),
            (
                "UPDATE sessions SET workspace_path_id='q' WHERE id='x'",
                "UPDATE sessions SET workspace_path_id='p' WHERE id='x'",
            ),
            (
                "UPDATE workspace_paths SET project_id='q' WHERE id='p'",
                "UPDATE workspace_paths SET project_id='p' WHERE id='p'",
            ),
        ] {
            let (_d, f, b) = fixture();
            create(&f, &b).unwrap();
            let old = next(&f).unwrap().unwrap();
            f.write().execute(query, []).unwrap();
            f.write().execute(restore, []).unwrap();
            assert!(claim(&f, &old, false).is_err());
            assert_eq!(state(&f, &old.id).0, "revoked");
            assert!(next(&f).unwrap().is_none());
        }
        for (query, restore) in [
            (
                "UPDATE workstreams SET status='paused'",
                "UPDATE workstreams SET status='active'",
            ),
            (
                "UPDATE workstreams SET lead_session_id='s2'",
                "UPDATE workstreams SET lead_session_id='s'",
            ),
        ] {
            db.write().execute(query, []).unwrap();
            assert!(claim(&db, &d, false).is_err());
            db.write().execute(restore, []).unwrap();
            assert!(eligible(&db, &d).unwrap());
        }
        end(&db, &d.id);
        assert!(claim(&db, &d, false).is_err());
        assert_eq!(state(&db, &d.id).0, "revoked");
    }

    #[test]
    fn dispatch_readiness_timeout_never_grants_input_or_retries_a_receipt() {
        let (_dir, db, a) = fixture();
        create(&db, &a).unwrap();
        let d = next(&db).unwrap().unwrap();
        reserve_native_resume(&db, &d).unwrap();
        assert!(reserve_native_resume(&db, &d).is_err());
        assert!(next(&db).unwrap().unwrap().resumed);
        assert!(!actionable(&db.read(), "x", &d.message_id).unwrap());
        assert!(db.mailbox_read("x", &d.message_id).is_err());
        let age = |id: &str| {
            db.write()
                .execute(
                    "UPDATE dispatches SET updated_at='2020-01-01T00:00:00Z' WHERE id=?",
                    [id],
                )
                .unwrap();
        };
        assert!(await_readiness(&db, &d.id).unwrap());
        assert!(!await_readiness(&db, &d.id).unwrap());
        assert!(waiting(&db, &d.id, "忙碌").unwrap());
        age(&d.id);
        assert!(await_readiness(&db, &d.id).unwrap());
        assert_eq!(state(&db, &d.id).0, "queued");
        age(&d.id);
        assert!(await_readiness(&db, &d.id).unwrap());
        assert_eq!(state(&db, &d.id).0, "failed");
        assert!(claim(&db, &d, false).is_err());
        assert!(next(&db).unwrap().is_none());

        create(&db, &a).unwrap();
        let d = next(&db).unwrap().unwrap();
        claim(&db, &d, false).unwrap();
        finish(&db, &d.id, "queued", "native queue").unwrap();
        assert!(!confirm(&db).unwrap());
        age(&d.id);
        assert!(!await_readiness(&db, &d.id).unwrap());
        assert!(confirm(&db).unwrap());
        assert_eq!(state(&db, &d.id).0, "uncertain");
        assert!(next(&db).unwrap().is_none());
        assert!(create(&db, &a).is_err());
        db.write().execute("INSERT INTO session_messages(id,session_id,sequence,source_identity_hash,role,content)
 SELECT ?1,'x',coalesce(max(sequence),0)+1,?1,'user',?2 FROM session_messages",params![new_id(),d.instruction]).unwrap();
        assert!(!confirm(&db).unwrap());
        assert_eq!(state(&db, &d.id).0, "uncertain");
        assert!(automatic::acknowledge(&db, "x", &d.message_id).unwrap());
        assert_eq!(state(&db, &d.id).0, "delivered");
    }

    #[test]
    fn dispatch_recovery_requires_the_addressed_session_not_a_wake_transcript() {
        let (dir, db, mut a) = fixture();
        create(&db, &a).unwrap();
        a["item_id"] = json!("j");
        create(&db, &a).unwrap();
        let d = next(&db).unwrap().unwrap();
        assert_eq!(pending(&db).unwrap().len(), 1);
        claim(&db, &d, false).unwrap();
        assert!(claim(&db, &d, false).is_err());
        release_unwritten(&db, &d.id).unwrap();
        claim(&db, &d, false).unwrap();
        drop(db);
        let home = crate::workspace::home::NoEndingHome::new(
            dir.path().canonicalize().unwrap().to_str().unwrap(),
            None,
        )
        .unwrap();
        let db = Db::open(&home.db_path).unwrap();
        recover(&db).unwrap();
        assert_eq!(state(&db, &d.id).0, "uncertain");
        assert!(next(&db).unwrap().is_none());
        for (session, role, input) in [
            ("y", "user", d.instruction.as_str()),
            ("x", "assistant", &d.instruction),
            ("x", "user", "unrelated"),
            ("x", "user", &d.instruction),
        ] {
            db.write().execute("INSERT INTO session_messages(id,session_id,sequence,source_identity_hash,role,content)
 SELECT ?1,?2,coalesce(max(sequence),0)+1,?1,?3,?4 FROM session_messages",params![new_id(),session,role,input]).unwrap();
            assert!(!confirm(&db).unwrap());
        }
        assert!(!automatic::acknowledge(&db, "y", &d.message_id).unwrap());
        assert!(automatic::acknowledge(&db, "x", &d.message_id).unwrap());
        assert_eq!(state(&db, &d.id).0, "delivered");
        assert!(db.mailbox_unread_ids("x").unwrap().is_empty());
        assert!(db.mailbox_arrivals(0).unwrap().is_empty());
        let second = next(&db).unwrap().unwrap();
        assert_ne!(d.id, second.id);
        claim(&db, &second, false).unwrap();
        finish(&db, &second.id, "queued", "native queue").unwrap();
        recover(&db).unwrap();
        assert!(next(&db).unwrap().is_none());
        assert_eq!(state(&db, &second.id).0, "queued");
        assert_eq!(db.mailbox_unread("x").unwrap(), 1);
    }

    fn check_feedback_inbox(db: &Db, d: &Delivery) {
        let all = db.mailbox_list("x", "all", None, 10).unwrap();
        assert_eq!((all.total, all.unread, all.items.len()), (1, 0, 1));
        assert_eq!(all.items[0].id, d.message_id);
        assert!(all.items[0].dispatch_answered);
        let headers =
            serde_json::to_value(db.mailbox_headers("x", "all", None, 10).unwrap()).unwrap();
        assert_eq!(headers["items"][0]["dispatch_answered"], true);
        let hits = crate::search::messages::mailbox(db, "x", &d.message_id).unwrap();
        assert_eq!(hits.items.len(), 1);
        assert_eq!(hits.items[0].id, d.message_id);
        assert!(db
            .mailbox_still_unread(&[d.message_id.clone()].into())
            .unwrap()
            .is_empty());
        let original = db.mailbox_read("x", &d.message_id).unwrap();
        assert_ne!(original.body, d.instruction);
        assert!(original.body.contains("核对 \"原文\""));
        assert!(original.dispatch_answered);
        assert_eq!((original.read_at, original.revision), (None, 1));
        assert!(db
            .mailbox_list("x", "read", None, 10)
            .unwrap()
            .items
            .is_empty());
        assert!(db
            .mailbox_headers("x", "unread", None, 10)
            .unwrap()
            .items
            .is_empty());
        assert!(db
            .mailbox_list_latest("x", "unread", None, 10)
            .unwrap()
            .items
            .is_empty());
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
        assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 0));
        assert!(db.mailbox_unread_ids("x").unwrap().is_empty());
        assert_eq!(poll_mail(db)["status"], "timeout");
    }

    fn poll_mail(db: &Db) -> Value {
        crate::mailbox::wait(
            db,
            "x",
            crate::mailbox::Wait {
                session: None,
                timeout_seconds: Some(0),
                limit: 1,
            },
            || Ok(()),
        )
        .unwrap()
    }

    #[test]
    fn dispatch_first_reply_retires_only_the_original_even_if_linking_is_pending() {
        for link_fails in [false, true] {
            let (_dir, db, a) = fixture();
            create(&db, &a).unwrap();
            let d = next(&db).unwrap().unwrap();
            claim(&db, &d, false).unwrap();
            finish(&db, &d.id, "delivered", "native input").unwrap();
            assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 1));
            assert!(
                !db.mailbox_read("x", &d.message_id)
                    .unwrap()
                    .dispatch_answered
            );
            if link_fails {
                db.write().execute_batch("CREATE TRIGGER fail_link BEFORE INSERT ON dispatch_replies BEGIN SELECT raise(ABORT,'temporary'); END;").unwrap();
            }
            let first = db
                .mailbox_reply_local("x", &d.message_id, "feedback")
                .unwrap();
            if link_fails {
                db.write().execute_batch("DROP TRIGGER fail_link").unwrap();
                assert_eq!(state(&db, &d.id).1, "none");
            }
            assert!(!first.dispatch_answered);
            check_feedback_inbox(&db, &d);
            assert_eq!(db.mailbox_unread_ids("s").unwrap(), [first.id.clone()]);
            assert_eq!(db.mailbox_wait_probe("s").unwrap(), (true, 1));

            let path = std::path::PathBuf::from(db.read().path().unwrap());
            drop(db);
            let db = Db::open(&path).unwrap();
            check_feedback_inbox(&db, &d);
            if link_fails {
                db.tx(|c| reconcile(c, "s", "t", &d.id, &first.id)).unwrap();
                check_feedback_inbox(&db, &d);
            }
            let marked = db.mailbox_mark("x", &d.message_id, 1, true).unwrap();
            assert!(marked.read_at.is_some());
            assert!(marked.dispatch_answered);
            assert_eq!(
                db.mailbox_list("x", "read", None, 1).unwrap().items.len(),
                1
            );
            db.mailbox_mark("x", &d.message_id, marked.revision, false)
                .unwrap();
            assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 0));
            let fresh = db.mailbox_send("x", Some("s"), "ordinary mail").unwrap();
            assert_eq!(db.mailbox_unread_ids("x").unwrap(), [fresh.id.clone()]);
            assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 1));
            let page = poll_mail(&db);
            assert_eq!(page["status"], "messages");
            assert_eq!(page["items"][0]["id"], fresh.id);
            assert!(page["items"][0].get("body").is_none());
            assert_eq!(page["items"][0]["dispatch_answered"], false);
            assert_eq!(
                (page["total"].as_i64(), page["unread"].as_i64()),
                (Some(2), Some(1))
            );
            assert!(page["next_cursor"].is_null());
            db.mailbox_mark("x", &fresh.id, 1, true).unwrap();
            let another = db
                .mailbox_reply_local("x", &d.message_id, "feedback")
                .unwrap();
            assert_ne!(first.id, another.id);
            assert_eq!(another.dispatch_id.as_ref(), Some(&d.id));
            assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 0));
            assert_eq!(db.mailbox_unread("s").unwrap(), 2);
        }
    }

    #[test]
    fn dispatch_replies_follow_original_even_after_handoff_and_link_failure() {
        let (_dir, db, a) = fixture();
        create(&db, &a).unwrap();
        let first = next(&db).unwrap().unwrap();
        claim(&db, &first, false).unwrap();
        finish(&db, &first.id, "queued", "native queue").unwrap();
        assert!(db
            .mailbox_reply_local("y", &first.message_id, "wrong")
            .is_err());
        assert!(db
            .mailbox_send("s", Some("x"), &first.instruction)
            .unwrap()
            .dispatch_id
            .is_none());
        assert_eq!(state(&db, &first.id).1, "none");
        let reply = |msg: &str| db.mailbox_reply_local("x", msg, "反馈").unwrap();
        for _ in 0..2 {
            let m = reply(&first.message_id);
            assert_eq!(m.dispatch_id.as_ref(), Some(&first.id));
            assert_eq!(m.reply_to.as_ref(), Some(&first.message_id));
            assert!(db.mailbox_delete("s", &m.id, 1).is_err());
        }
        assert!(db.mailbox_edit("x", &first.message_id, 1, "other").is_err());
        assert_eq!(
            state(&db, &first.id),
            ("delivered".into(), "replied".into())
        );
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
        assert!(db.mailbox_unread_ids("x").unwrap().is_empty());
        end(&db, &first.id);
        assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 0));
        // The first verified reply advanced the pending item once. A second
        // reply must not advance the revision again.
        assert!(create(&db, &a).is_err());
        let mut refreshed = a;
        refreshed["revision"] = json!(2);
        assert_eq!(create(&db, &refreshed).unwrap()["round"], 2);
        let second = next(&db).unwrap().unwrap();
        claim(&db, &second, false).unwrap();
        db.write()
            .execute("UPDATE workstreams SET lead_session_id='s2'", [])
            .unwrap();
        let late = reply(&first.message_id);
        assert_eq!(late.recipient_session_id, "s");
        assert_eq!(late.dispatch_id, Some(first.id));
        assert_eq!(state(&db, &second.id).1, "none");
        assert_eq!(
            db.read()
                .query_row(
                    "SELECT count(*) FROM dispatch_replies WHERE late=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        db.write().execute_batch("CREATE TRIGGER fail_link BEFORE INSERT ON dispatch_replies BEGIN SELECT raise(ABORT,'fail'); END;").unwrap();
        let unlinked = reply(&second.message_id);
        assert_eq!(db.mailbox_read("s", &unlinked.id).unwrap().body, "反馈");
        assert_eq!(
            db.read()
                .query_row(
                    "SELECT original_id FROM dispatch_reconcile WHERE message_id=?",
                    [&unlinked.id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            second.message_id
        );
        assert_eq!(state(&db, &second.id).1, "none");
        assert!(db.mailbox_delete("s", &unlinked.id, 1).is_err());
        let repair =
            |who: &str, round: &str| db.tx(|c| reconcile(c, who, "t", round, &unlinked.id));
        assert!(repair("s2", &second.id).is_err());
        db.write().execute_batch("DROP TRIGGER fail_link").unwrap();
        assert!(repair("s", &second.id).is_err());
        assert!(repair("s2", late.dispatch_id.as_ref().unwrap()).is_err());
        let frontier = db.mailbox_frontier().unwrap();
        repair("s2", &second.id).unwrap();
        repair("s2", &second.id).unwrap();
        assert_eq!(db.mailbox_frontier().unwrap(), frontier);
        assert_eq!(
            db.mailbox_read("s", &unlinked.id).unwrap().dispatch_id,
            Some(second.id.clone())
        );
        assert_eq!(state(&db, &second.id).1, "none");
        assert_eq!(
            db.read()
                .query_row("SELECT count(*) FROM dispatch_reconcile", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            db.read()
                .query_row("SELECT count(*) FROM dispatch_replies", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            4
        );
    }

    #[test]
    fn dispatch_delivered_then_archived_requires_verified_stop_even_after_restore() {
        let (_dir, db, a) = fixture();
        create(&db, &a).unwrap();
        let d = next(&db).unwrap().unwrap();
        claim(&db, &d, false).unwrap();
        verify_submission(&db, &d).unwrap();
        finish(&db, &d.id, "delivered", "native").unwrap();
        assert!(verify_submission(&db, &d).is_err());
        db.write().execute_batch("UPDATE sessions SET archived_at='x' WHERE id='x'; UPDATE sessions SET archived_at=NULL WHERE id='x';").unwrap();
        assert_eq!(state(&db, &d.id), ("delivered".into(), "superseded".into()));
        assert!(create(&db, &a).is_err());
        assert!(db
            .tx(|c| change(
                c,
                "s",
                "dispatch_cancel",
                &json!({"task_id":"t","dispatch_id":d.id})
            ))
            .is_err());
        end(&db, &d.id);
        assert_eq!(create(&db, &a).unwrap()["round"], 2);
    }

    #[test]
    fn dispatch_unverified_stop_blocks_new_work_even_after_handoff() {
        let (_dir, db, a) = fixture();
        create(&db, &a).unwrap();
        let d = next(&db).unwrap().unwrap();
        claim(&db, &d, false).unwrap();
        let cancel = |who: &str, proof: &str| {
            db.tx(|tx|change(tx,who,"dispatch_cancel",
 &json!({"task_id":"t","dispatch_id":d.id,"verified_stop":proof,"reason":"结束"})))
        };
        assert!(cancel("s", " ").is_err());
        finish(&db, &d.id, "queued", "external queue").unwrap();
        assert!(cancel("s", "").is_err());
        db.write()
            .execute(
                "UPDATE dispatches SET active=0,delivery='uncertain',feedback='superseded'",
                [],
            )
            .unwrap();
        assert!(create(&db, &a).is_err());
        db.mailbox_reply_local("x", &d.message_id, "迟到的信")
            .unwrap();
        assert!(create(&db, &a).is_err());
        assert!(cancel("s2", "错误会话").is_err());
        cancel("s", "检查了原会话，已停止").unwrap();
        assert!(cancel("s", "重复核实").is_err());
        let second = create(&db, &a).unwrap();
        assert_eq!(second["round"], 2);
        let d = next(&db).unwrap().unwrap();
        claim(&db, &d, false).unwrap();
        finish(&db, &d.id, "delivered", "native input").unwrap();
        let end = || {
            db.tx(|tx| {
                change(
                    tx,
                    "s",
                    "dispatch_cancel",
                    &json!({"dispatch_id":d.id,"task_id":"t"}),
                )
            })
        };
        assert!(end().is_err());
        db.mailbox_reply_local("x", &d.message_id, "完成").unwrap();
        assert!(end().is_err());
        assert!(db
            .tx(|tx| change(
                tx,
                "s",
                "dispatch_cancel",
                &json!({"dispatch_id":d.id,"task_id":"t","reason":"仅有回复"})
            ))
            .is_err());
        assert_eq!(
            db.read()
                .query_row("SELECT count(*) FROM dispatch_replies", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
    }
    #[test]
    fn dispatch_deleting_task_cannot_expose_pending_instruction() {
        let (_dir, db, a) = fixture();
        create(&db, &a).unwrap();
        let d = next(&db).unwrap().unwrap();
        db.write()
            .execute("DELETE FROM workstreams WHERE id='t'", [])
            .unwrap();
        assert!(db.mailbox_read("x", &d.message_id).is_err());
        assert!(db.mailbox_reply_local("x", &d.message_id, "late").is_err());
        assert_eq!(
            db.read()
                .query_row(
                    "SELECT count(*) FROM mailbox_messages WHERE id=?",
                    [&d.message_id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
        assert!(db.mailbox_unread_ids("x").unwrap().is_empty());
        assert!(db.mailbox_arrivals(0).unwrap().is_empty());
    }
}
