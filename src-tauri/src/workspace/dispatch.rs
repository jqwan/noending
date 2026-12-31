//! Local, addressed work orders. Each order references one immutable letter, even before assignment.
//! Only the runtime may claim a pending order, immediately before touching the writer.
pub(crate) mod alerts;
pub(crate) mod automatic;
pub(crate) mod issue;
use crate::{
    error::{other, Result},
    storage::{new_id, now, Db},
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Mutex};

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
 closure TEXT CHECK(closure IN ('ended','superseded') OR (task_id IS NULL AND closure='withdrawn')),
 active INTEGER NOT NULL DEFAULT 1 CHECK(active IN (0,1)),
 review_reply_id TEXT REFERENCES mailbox_messages(id) ON DELETE RESTRICT,
 accepted_revision INTEGER,
 approved INTEGER GENERATED ALWAYS AS (
   CASE WHEN review_reply_id IS NOT NULL THEN accepted_revision IS NOT NULL END
 ) VIRTUAL,
 verified_stop TEXT NOT NULL DEFAULT '',
 stop_verified INTEGER GENERATED ALWAYS AS (review_reply_id IS NOT NULL OR verified_stop!='') VIRTUAL,
 reason TEXT NOT NULL DEFAULT '', proof TEXT NOT NULL DEFAULT '',
 created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
 attempted_at TEXT, confirmed_at TEXT, resumed INTEGER NOT NULL DEFAULT 0, selection TEXT
 CHECK(selection IS NULL OR json_type(selection)='object'), attempt INTEGER NOT NULL DEFAULT 1
 CHECK(attempt IN (1,2)), accepted_at TEXT, issue TEXT NOT NULL DEFAULT '', notified TEXT NOT NULL DEFAULT '[]'
 CHECK(json_type(notified)='array'), terminal_id TEXT, model TEXT NOT NULL DEFAULT '', last_progress TEXT, last_seq INTEGER NOT NULL DEFAULT -1,
 CHECK((task_id IS NOT NULL AND item_id IS NOT NULL) OR
       (task_id IS NULL AND item_id IS NULL AND sender_session_id LIKE 'peer:%')),
 CHECK(accepted_revision IS NULL OR (review_reply_id IS NOT NULL AND typeof(accepted_revision)='integer' AND accepted_revision>0)),
 CHECK(review_reply_id IS NULL OR (task_id IS NOT NULL AND active=0 AND closure IS 'ended' AND delivery='delivered')),
 UNIQUE(item_id,round)
);
-- Retain the selection, attempts and acceptance history. A verified stop
-- releases live state even if a cold launch reports its terminal ID late.
CREATE TRIGGER IF NOT EXISTS dispatch_release_runtime
 AFTER UPDATE OF active,verified_stop,review_reply_id,terminal_id ON dispatches
 WHEN new.active=0 AND new.stop_verified=1 AND
 (old.active=1 OR old.stop_verified=0 OR new.terminal_id IS NOT NULL) BEGIN
 UPDATE dispatches SET notified='[]',terminal_id=NULL,model='',last_progress=NULL,last_seq=-1
 WHERE id=new.id;
END;
CREATE TABLE IF NOT EXISTS dispatch_exclusions (
 scope TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('session','model','tool')),
 subject TEXT NOT NULL, expires INTEGER, PRIMARY KEY(scope,kind,subject)
);
CREATE UNIQUE INDEX IF NOT EXISTS dispatch_active ON dispatches(item_id) WHERE active=1;
CREATE UNIQUE INDEX IF NOT EXISTS dispatch_review_reply ON dispatches(review_reply_id) WHERE review_reply_id IS NOT NULL;
-- Reopening an item starts a new revision without erasing any earlier verdict.
CREATE UNIQUE INDEX IF NOT EXISTS dispatch_acceptance ON dispatches(item_id,accepted_revision) WHERE accepted_revision IS NOT NULL;
CREATE INDEX IF NOT EXISTS dispatch_task ON dispatches(task_id,created_at);
CREATE INDEX IF NOT EXISTS dispatch_pending ON dispatches(target_session_id,created_at) WHERE active=1;
CREATE INDEX IF NOT EXISTS dispatch_confirmation ON dispatches(updated_at)
 WHERE attempted_at IS NOT NULL AND confirmed_at IS NULL AND delivery IN ('queued','uncertain');
-- Resolve the latest verified reply before checking its address. Never fall
-- back to an older reply when the target has since changed.
CREATE VIEW IF NOT EXISTS dispatch_review_candidate AS
 SELECT d.id,d.task_id,d.item_id,d.sender_session_id,d.target_session_id,i.revision,m.id AS reply_id
 FROM dispatches d JOIN task_items i ON i.task_id=d.task_id AND i.id=d.item_id
 JOIN workstreams t ON t.id=d.task_id AND t.lead_session_id=d.sender_session_id
 JOIN mailbox_messages original ON original.id=d.message_id AND original.reply_to IS NULL
 JOIN mailbox_messages m ON m.id=(SELECT id FROM mailbox_messages
   WHERE reply_to=d.message_id AND dispatch_late=0 ORDER BY seq DESC LIMIT 1)
 WHERE d.active=1 AND d.closure IS NULL AND d.stop_verified=0
 AND d.delivery='delivered' AND d.attempted_at IS NOT NULL
 AND d.workspace_id=(SELECT value FROM settings WHERE key='dispatch.workspace_id')
 AND t.status='active' AND t.visibility='normal' AND i.status='active'
 AND original.sender_session_id=d.sender_session_id AND original.reply_required=1
 AND m.sender_session_id=d.target_session_id AND m.recipient_session_id=d.sender_session_id;
CREATE TRIGGER IF NOT EXISTS dispatch_no_initial_review BEFORE INSERT ON dispatches
 WHEN new.review_reply_id IS NOT NULL BEGIN
 SELECT RAISE(ABORT,'派工须在收到回信后验收');
END;
CREATE TRIGGER IF NOT EXISTS dispatch_validate_review BEFORE UPDATE OF review_reply_id,accepted_revision ON dispatches
 WHEN old.review_reply_id IS NOT NULL OR (new.review_reply_id IS NOT NULL AND NOT EXISTS(
   SELECT 1 FROM dispatch_review_candidate r WHERE r.id=old.id AND r.reply_id=new.review_reply_id
    AND (new.accepted_revision IS NULL OR new.accepted_revision=r.revision+1)
 )) BEGIN
 SELECT RAISE(ABORT,'验收依据与本轮有效回信不符');
END;
CREATE TRIGGER IF NOT EXISTS dispatch_review_immutable BEFORE UPDATE OF
 id,task_id,item_id,round,workspace_id,message_id,sender_session_id,target_session_id ON dispatches
 WHEN old.review_reply_id IS NOT NULL OR new.review_reply_id IS NOT NULL BEGIN
 SELECT RAISE(ABORT,'已验收轮次的依据不可更改');
END;
CREATE TRIGGER IF NOT EXISTS dispatch_review_retained BEFORE DELETE ON dispatches
 WHEN old.review_reply_id IS NOT NULL AND EXISTS(SELECT 1 FROM workstreams WHERE id=old.task_id) BEGIN
 SELECT RAISE(ABORT,'任务仍引用该验收轮次');
END;
CREATE TRIGGER IF NOT EXISTS dispatch_reply_immutable BEFORE UPDATE OF
 seq,id,body,reply_to,dispatch_late,feedback,sender_session_id,recipient_session_id,
 peer_id,remote_id,remote_epoch,remote_seq,created_at ON mailbox_messages
 WHEN EXISTS(SELECT 1 FROM dispatches WHERE review_reply_id=old.id) BEGIN
 SELECT RAISE(ABORT,'验收回信不可更改');
END;
CREATE TRIGGER IF NOT EXISTS dispatch_letter_retained BEFORE DELETE ON mailbox_messages
 WHEN EXISTS(SELECT 1 FROM dispatches WHERE message_id=old.id OR review_reply_id=old.id) BEGIN
 SELECT RAISE(ABORT,'任务仍引用该工作信或验收回信，无法删除');
END;
CREATE TRIGGER IF NOT EXISTS dispatch_lost_session AFTER UPDATE OF archived_at,workspace_path_id,root_native_session_id,agent_tool ON sessions
 WHEN new.archived_at IS NOT old.archived_at OR new.workspace_path_id IS NOT old.workspace_path_id
 OR new.agent_tool!=old.agent_tool OR new.root_native_session_id!=old.root_native_session_id BEGIN
 UPDATE dispatches SET active=0,closure='superseded',reason='会话归属或可用性变化',
 updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
 delivery=CASE WHEN delivery='delivered' THEN delivery WHEN attempted_at IS NULL THEN 'revoked' ELSE 'uncertain' END
 WHERE active=1 AND (target_session_id=old.id OR sender_session_id=old.id);
END;
CREATE TRIGGER IF NOT EXISTS dispatch_lost_project AFTER UPDATE OF project_id ON workspace_paths
 WHEN new.project_id!=old.project_id BEGIN
 UPDATE dispatches SET active=0,closure='superseded',reason='目标项目已变化',
 updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
 delivery=CASE WHEN delivery='delivered' THEN delivery WHEN attempted_at IS NULL THEN 'revoked' ELSE 'uncertain' END
 WHERE active=1 AND (path_id=old.id OR sender_session_id IN (SELECT id FROM sessions WHERE workspace_path_id=old.id));
END;
-- A peer worker needs a delivery receipt. The task owner needs a verified
-- reply to this exact letter, received while the round was still open.
CREATE VIEW IF NOT EXISTS dispatch_state AS
 SELECT d.*,
   coalesce(d.task_id, 'peer:'||d.workspace_id||':'||json_extract(d.selection,'$.remote_task_id'), '') AS exclusion_scope,
   CASE
   -- A withdrawal and its reply receipt may arrive in the same sync, in
   -- either order. Neither receipt alone proves the worker has stopped.
   WHEN d.closure='withdrawn' THEN CASE WHEN m.remote_reply_id IS NULL THEN 'superseded' ELSE 'ended' END
   WHEN d.closure IS NOT NULL THEN d.closure
   WHEN m.remote_reply_id IS NOT NULL OR EXISTS(
      SELECT 1 FROM mailbox_messages r WHERE r.reply_to=d.message_id AND r.dispatch_late=0
   ) THEN 'replied' ELSE 'none' END AS feedback
 FROM dispatches d LEFT JOIN mailbox_messages m ON m.id=d.message_id;
CREATE TRIGGER IF NOT EXISTS instruction_immutable BEFORE UPDATE OF id,body,reply_to,sender_session_id,reply_required ON mailbox_messages
 WHEN EXISTS(SELECT 1 FROM dispatches WHERE message_id=old.id) BEGIN
 SELECT RAISE(ABORT,'immutable instruction');
END;
CREATE TRIGGER IF NOT EXISTS dispatch_delete_letter AFTER DELETE ON dispatches BEGIN
 DELETE FROM mailbox_messages WHERE id=old.message_id AND reply_to IS NULL;
END;
CREATE TRIGGER IF NOT EXISTS dispatch_detach_session BEFORE DELETE ON sessions BEGIN
 UPDATE mailbox_messages SET recipient_session_id=NULL WHERE recipient_session_id=old.id AND reply_to IS NULL
 AND EXISTS(SELECT 1 FROM dispatches WHERE message_id=mailbox_messages.id);
END;
CREATE TRIGGER IF NOT EXISTS dispatch_remove_unsent AFTER UPDATE OF delivery ON dispatches
 WHEN new.delivery IN ('failed','revoked') AND new.attempted_at IS NULL AND new.confirmed_at IS NULL
 AND new.accepted_at IS NULL
 AND NOT EXISTS(SELECT 1 FROM mailbox_messages WHERE reply_to=new.message_id AND dispatch_late IS NOT NULL)
 BEGIN
 UPDATE mailbox_messages SET recipient_session_id=NULL WHERE id=new.message_id AND recipient_session_id=new.target_session_id
 AND read_at IS NULL AND reply_to IS NULL;
 END;
CREATE TABLE IF NOT EXISTS mailbox_delivery_receipts (
 k TEXT PRIMARY KEY,sequence_key TEXT UNIQUE,message_id TEXT NOT NULL,digest TEXT NOT NULL,created_at TEXT NOT NULL,
 recipient_session_id TEXT
);
CREATE VIEW IF NOT EXISTS visible_mailbox_messages AS
 SELECT m.*,coalesce(d.id,r.id) AS dispatch_id,
   (m.remote_reply_id IS NOT NULL OR
    EXISTS(SELECT 1 FROM mailbox_messages a WHERE a.reply_to=m.id
           AND (a.dispatch_late IS NOT NULL OR (a.peer_id IS NULL
             AND a.sender_session_id=m.recipient_session_id AND a.recipient_session_id=m.sender_session_id)))) AS replied
 FROM mailbox_messages m LEFT JOIN dispatches d ON d.message_id=m.id
 LEFT JOIN dispatches r ON m.dispatch_late IS NOT NULL AND r.message_id=m.reply_to
 WHERE m.recipient_session_id IS NOT NULL AND (d.id IS NULL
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

// One eligibility check for the picker, peer inventory, MCP permissions and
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
    let filter = match scope {
        Explicit(_) => "s.id=?1",
        Peer => "1",
        Local { .. } => "s.id!=?1 AND (?2 IS NULL OR p.id=?2)",
        Linked { .. } => "s.id!=?1 AND EXISTS(SELECT 1 FROM workstream_projects l WHERE l.workstream_id=?2 AND l.project_id=p.id)",
    };
    let mut stmt = c.prepare_cached(&format!(
        "SELECT s.*,p.id AS project_id,a.agent_id IS NOT NULL AS is_profile
        FROM sessions s LEFT JOIN workspace_paths w ON w.id=s.workspace_path_id
        LEFT JOIN projects p ON p.id=w.project_id LEFT JOIN project_agents a ON a.project_id=p.id
        WHERE s.archived_at IS NULL AND trim(s.root_native_session_id)!=''
        AND (s.workspace_path_id IS NULL OR (p.id!='noending-system' AND p.visibility='normal'))
        AND NOT EXISTS(SELECT 1 FROM item_worktrees WHERE root_id=w.id) AND NOT EXISTS(SELECT 1 FROM task_worktrees WHERE root_id=w.id AND owned=1)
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
        if matches!(scope, Peer) && unmanaged(c, &row.id) {
            continue;
        }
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
                && super::task_space::agent_project_for_session(c, &row.id)?.is_none())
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
    subject: Option<&str>,
) -> Result<()> {
    crate::storage::mailbox::insert_order(c, id, to, from, body, link, subject)
}

// Freeze the subject when the order is issued. A renamed item must not
// change a previously received letter or invalidate a receipt replay.
pub(super) fn title_label(s: &str) -> String {
    let mut chars = s.chars().filter(|c| !c.is_control());
    let mut label: String = chars.by_ref().take(256).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    label.trim().to_owned()
}
fn subject(task: &str, item: &str) -> String {
    format!("{} · {}", title_label(task), title_label(item))
}

pub(crate) fn valid_body(text: &str) -> bool {
    text.len() <= 65536
        && !text.trim().is_empty()
        && !text
            .replace("\r\n", "\n")
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

// The envelope and dispatch row carry identity and round data. Never
// interpolate titles, identifiers, previous instructions or reply guidance.
fn letter(args: &Value) -> Result<&str> {
    let text = field(args, "instruction")?;
    if !valid_body(text) {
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
            "SELECT delivery,feedback,attempted_at IS NOT NULL FROM dispatch_state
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
        let changed=tx.execute("UPDATE dispatches SET active=0,closure='ended',reason=?3,updated_at=?4,verified_stop=?5,
 delivery=CASE WHEN delivery='sending' OR (delivery='queued' AND attempted_at IS NOT NULL) THEN 'uncertain'
 WHEN delivery='queued' THEN 'revoked' ELSE delivery END WHERE task_id=?1 AND id=?2",
 params![task,id,reason,at,proof])?;
        if changed == 0 {
            return Err(other("invalid_state: 当前轮次已失效"));
        }
        exclude_unaccepted_stop(tx, id)?;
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
    let selection = auto
        .map(|project| {
            automatic::selection(
                tx,
                task,
                item,
                session,
                project,
                args["tool"].as_str(),
                args["independent_review"].as_bool().unwrap_or(false),
            )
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
    let (version, revision, round, active, task_title, item_title): (i64, i64, i64, bool, String, String) = tx.query_row(
        "SELECT t.version,i.revision,
 (SELECT coalesce(max(round),0)+1 FROM dispatches WHERE item_id=i.id),
 EXISTS(SELECT 1 FROM dispatches WHERE item_id=i.id AND (active=1 OR (delivery IN ('uncertain','delivered') AND stop_verified=0))),
 t.title,i.title FROM workstreams t JOIN task_items i ON t.id=i.task_id WHERE t.id=? AND i.id=?",
        params![task, item],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    )?;
    if args["version"] != version || args["revision"] != revision {
        return Err(other("version_conflict: 请刷新任务与事项"));
    }
    if active {
        return Err(other("invalid_state: 请先核对并结束原调度"));
    }
    let id = new_id();
    let mid = new_id();
    let input = letter(args)?;
    // An unassigned order or an outgoing peer order has no local inbox yet.
    let recipient = (auto.is_none() && !to.starts_with("peer:")).then_some(to);
    let header = subject(&task_title, &item_title);
    insert_instruction(tx, &mid, recipient, session, input, None, Some(&header))?;
    let selection = selection.map(|s| s.encode()).transpose()?;
    tx.execute("INSERT INTO dispatches(id,task_id,item_id,round,sender_session_id,target_session_id,project_id,message_id,created_at,updated_at,workspace_id,tool,native_id,path_id,selection)
 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?9,?10,?11,?12,?13,?14)",
 params![id,task,item,round,session,to,project,mid,at,workspace,tool,native,path,selection])?;
    super::item_worktrees::reserve(
        tx,
        item,
        &mid,
        &project,
        session,
        args["isolated"].as_bool(),
    )?;
    Ok(
        json!({"automatic":auto.is_some(),"dispatch_id":id,"item_id":item,"message_id":mid,"round":round,"target_session_id":to,"delivery":"queued","feedback":"none","active":true}),
    )
}

/// A verified stop of a suspicious, unaccepted delivery excludes this worker
/// from automatic selection on this device for one day. Explicit acceptance
/// clears it; a normal reviewed completion never enters this path.
pub(super) fn exclude_unaccepted_stop(c: &Connection, id: &str) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO dispatch_exclusions(scope,kind,subject,expires)
         SELECT '','session',d.target_session_id,unixepoch()+86400
         FROM dispatches d
         WHERE d.id=?1 AND d.active=0 AND d.stop_verified=1 AND d.accepted_at IS NULL
           AND d.target_session_id!='' AND d.target_session_id NOT LIKE 'peer:%'
           AND (d.delivery IN ('sending','uncertain','failed') OR d.issue!='')
           AND NOT EXISTS(SELECT 1 FROM mailbox_messages m WHERE m.reply_to=d.message_id AND m.dispatch_late=0)",
        [id],
    )?;
    Ok(())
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
    /// Codex and Pi can resume without entering a user turn. Both automatic
    /// and addressed work wait for a verified event channel before claiming.
    pub(crate) fn resume_without_prompt(&self) -> bool {
        cfg!(any(target_os = "macos", windows)) && matches!(self.tool.as_str(), "codex" | "pi")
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
    let mut st=c.prepare("SELECT d.id,d.target_session_id,d.message_id,d.native_id,d.tool,d.resumed,d.selection IS NOT NULL
 FROM dispatches d
 WHERE d.active=1 AND d.target_session_id!='' AND d.target_session_id NOT LIKE 'peer:%'
 AND NOT EXISTS (SELECT 1 FROM item_worktrees wt WHERE wt.message_id=d.message_id AND wt.state!='ready')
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

fn verify(c: &Connection, d: &Delivery, sending: bool) -> Result<()> {
    super::item_worktrees::check(c, &d.message_id)?;
    if d.instruction != prompt() {
        return Err(other("invalid_state: 工作指令已变化"));
    }
    let (task,item,sender,workspace,project,path,automatic):(Option<String>,String,String,String,String,String,bool)=c.query_row(
 "SELECT task_id,coalesce(item_id,''),sender_session_id,workspace_id,project_id,path_id,selection IS NOT NULL FROM dispatches
 WHERE id=?1 AND message_id=?2 AND target_session_id=?3 AND active=1
 AND ((?4 AND delivery='sending' AND attempted_at IS NOT NULL) OR (NOT ?4 AND delivery='queued' AND attempted_at IS NULL))
 AND EXISTS(SELECT 1 FROM mailbox_messages m WHERE m.id=?2 AND m.recipient_session_id=?3 AND m.reply_to IS NULL AND m.sender_session_id=dispatches.sender_session_id)",
 params![d.id,d.message_id,d.target_session_id,sending],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?.ok_or_else(||other("permission_denied: 原信或关联已失效"))?;
    if automatic {
        automatic::check_bound_session(c, task.as_deref(), &project, &d.target_session_id)?;
    }
    let Some(task) = task else {
        return inbound(
            c,
            &workspace,
            &d.target_session_id,
            &project,
            &d.tool,
            &d.native_id,
            &path,
        );
    };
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
    if unmanaged(&tx, &d.target_session_id) {
        return Err(other("用户已退出托管"));
    }
    Ok(())
}

// Check the persisted choice in the same transaction as the claim. A
// preference edit may have landed after selection but before this write.
fn verify_claim(c: &Connection, d: &Delivery) -> Result<()> {
    verify(c, d, false)?;
    if unmanaged(c, &d.target_session_id) {
        return Err(other("用户已退出托管"));
    }
    if d.automatic {
        automatic::models::verify_choice(c, d)?;
    }
    Ok(())
}

/// Reserve the launch only. Without an attempted_at the order remains
/// invisible to inbox_receive until the original terminal is ready.
pub(crate) fn reserve_native_resume(db: &Db, d: &Delivery) -> Result<()> {
    db.tx(|c| {
        verify_claim(c, d)?;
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
 verify_claim(c,d)?;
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
 reason='原终端未就绪',
 proof='连续 60 秒未能确认首发条件，未写入'
 WHERE id=?1 AND reason=?2 AND active=1 AND delivery='queued' AND attempted_at IS NULL
 AND julianday(updated_at)<=julianday(?3,'-60 seconds') RETURNING id",
            params![id, WAIT, now()],
        )
    })
}

pub(super) fn record(c: &Connection, id: &str, kind: &str) -> Result<()> {
    let (task, item): (Option<String>, Option<String>) = c.query_row(
        "SELECT task_id,item_id FROM dispatches WHERE id=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (Some(task), Some(item)) = (task, item) else {
        return Ok(());
    };
    // A verified reply may arrive before a peer's acceptance receipt.
    // Do not advance unaccepted deliveries, superseded rounds or closed items.
    if matches!(
        kind,
        "dispatch_accepted" | "dispatch_progress" | "dispatch_feedback"
    ) {
        c.execute(
            "UPDATE task_items SET status='active',revision=revision+1,updated_at=?1
             WHERE task_id=?2 AND id=?3 AND status='pending' AND EXISTS(
                SELECT 1 FROM dispatch_state d
                JOIN workstreams w ON w.id=d.task_id
                WHERE d.id=?4 AND d.active=1 AND w.status='active' AND w.visibility='normal'
                  AND w.lead_session_id=d.sender_session_id
                  AND (d.accepted_at IS NOT NULL OR d.feedback='replied'))",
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
 reason=CASE ?2 WHEN 'uncertain' THEN '终端写入结果不明'
 WHEN 'failed' THEN CASE WHEN ?3 LIKE 'unsupported_target:%' THEN '会话不支持终端续接' ELSE '无法向会话提交指令' END
 WHEN 'revoked' THEN '发前复核未通过' WHEN 'queued' THEN '已提交，等待查收原信或回信' ELSE '' END,
 confirmed_at=CASE WHEN ?2='delivered' THEN ?4 END,
 active=CASE WHEN ?2 IN ('failed','revoked') THEN 0 ELSE active END
 WHERE id=?1 AND active=1 AND (delivery='sending' OR (delivery='queued' AND attempted_at IS NULL AND ?2 IN ('failed','revoked'))) RETURNING id",
 params![id,state,proof,now()]))?;
    Ok(())
}

pub(crate) fn recover(db: &Db) -> Result<()> {
    db.write().execute("UPDATE item_worktrees SET state='retained',reason='上次清理中断，请核实工作树' WHERE state='removing'",[])?;
    db.tx(|c|transitions(c,"UPDATE dispatches SET delivery='uncertain',reason='上次写入中断',updated_at=? WHERE delivery='sending' RETURNING id",[now()]))?;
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
                reason='两分钟内未收到送达确认'
             WHERE active=1 AND delivery='queued' AND attempted_at IS NOT NULL AND confirmed_at IS NULL
             AND NOT (proof='peer_waiting' AND EXISTS(SELECT 1 FROM task_peer_cache p WHERE dispatches.project_id LIKE 'peer:'||p.link||':%' AND unixepoch()-p.seen BETWEEN 0 AND 15))
             AND julianday(updated_at)<=julianday(?1,'-120 seconds') RETURNING id",
            [&ts],
        )?;
        Ok(expired)
    })
}

// Both local and peer delivery call this inside the inbox write transaction.
// A failed task update rolls back the letter and deduplication receipt too.
pub(crate) fn link_reply(
    c: &Connection,
    original: &str,
    reply: &str,
    sender: &str,
    recipient: &str,
) -> Result<()> {
    let Some(id) = c
        .query_row(
            "SELECT id FROM dispatches WHERE message_id=?",
            [original],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    let changed = c.execute("UPDATE mailbox_messages AS m SET dispatch_late=NOT (
        d.active=1 AND t.status='active' AND t.visibility='normal'
        AND t.lead_session_id IS d.sender_session_id AND i.status IN ('pending','active'))
      FROM dispatches d JOIN workstreams t ON t.id=d.task_id
        JOIN task_items i ON i.id=d.item_id AND i.task_id=t.id
      WHERE d.id=?1 AND d.attempted_at IS NOT NULL
        AND d.workspace_id=(SELECT value FROM settings WHERE key='dispatch.workspace_id')
        AND m.id=?2 AND m.reply_to=d.message_id AND m.dispatch_late IS NULL
        AND m.sender_session_id=?3 AND d.target_session_id=?3
        AND m.recipient_session_id=?4 AND d.sender_session_id=?4
        AND (m.peer_id IS NULL OR (d.target_session_id LIKE 'peer:'||m.peer_id||':%' AND m.remote_id IS NOT NULL))",
        params![id,reply,sender,recipient])?;
    if changed != 1 {
        return Err(other("invalid_state: 回信与原调度不匹配"));
    }
    c.execute("UPDATE dispatches SET
      delivery=CASE WHEN delivery='uncertain' AND active=0 AND stop_verified=0 THEN delivery ELSE 'delivered' END,
      confirmed_at=coalesce(confirmed_at,?2),updated_at=?2,
      reason=CASE WHEN active=0 THEN reason ELSE '' END,
      proof=CASE WHEN delivery='delivered' THEN proof ELSE '原收件会话已按原信回复' END
      WHERE id=?1",params![id,now()])?;
    record(c, &id, "dispatch_feedback")
}

// Peer discovery and dispatch claims run inside database transactions. They
// cannot lock terminal records (the input path can hold them while reading
// the database). Keep only explicit takeovers, owned by the live binding.
static TAKEOVERS: Mutex<BTreeMap<String, (String, String)>> = Mutex::new(BTreeMap::new());

pub(crate) struct Takeover(String);

impl Takeover {
    pub(crate) fn new(workspace: String, terminal: &str, session: Option<&str>) -> Self {
        TAKEOVERS.lock().unwrap().insert(
            terminal.to_owned(),
            (workspace, session.unwrap_or_default().to_owned()),
        );
        Self(terminal.to_owned())
    }

    // A user can take over during login, before the first session is bound.
    pub(crate) fn bind(&self, session: &str) {
        if let Some((_, id)) = TAKEOVERS.lock().unwrap().get_mut(&self.0) {
            session.clone_into(id);
        }
    }
}

impl Drop for Takeover {
    fn drop(&mut self) {
        TAKEOVERS.lock().unwrap().remove(&self.0);
    }
}

pub(crate) fn unmanaged(c: &Connection, session: &str) -> bool {
    let workspace = c.path().unwrap_or_default();
    TAKEOVERS
        .lock()
        .unwrap()
        .values()
        .any(|(path, id)| id == session && path == workspace)
}

// Only the addressed, attempted, still-authorized round
// can be opened early. An authenticated read or receive acknowledges it.
pub(crate) fn actionable(c: &Connection, session: &str, message: &str) -> Result<bool> {
    valid_instruction(c, session, message, false)
}

/// Further progress and delivery are allowed after an earlier reply, but
/// never after the owner has ended the round or its authority has changed.
/// Local submissions and queued cross-device submissions both close the
/// writer. A rejected remote attempt (e.g. an unseen supplement) does not.
pub(crate) fn submitted(c: &Connection, message: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM mailbox_messages
          WHERE reply_to=?1 AND dispatch_late=0 AND feedback='review')
        OR EXISTS(SELECT 1 FROM mailbox_messages o JOIN remote_mail_sent s
          ON s.namespace='personal-mail' AND s.peer_id=o.peer_id AND s.actor=o.recipient_session_id
          WHERE o.id=?1 AND json_extract(s.payload,'$.target_epoch')=o.remote_epoch
            AND json_extract(s.payload,'$.reply_to')=o.remote_id
            AND json_extract(s.payload,'$.feedback')='review'
            AND json_extract(s.payload,'$.status') IN ('queued','delivered','read'))",
        [message],
        |r| r.get(0),
    )?)
}

/// A help letter stays in the reply history after the worker reads the
/// answer. Use the current question, never a read receipt from an older one.
pub(super) fn should_monitor(c: &Connection, id: &str, feedback: &str) -> Result<bool> {
    match feedback {
        "none" => return Ok(true),
        "replied" => (),
        _ => return Ok(false),
    }
    let sql = format!(
        "SELECT CASE WHEN d.task_id IS NOT NULL THEN EXISTS (
        SELECT 1 FROM {} i WHERE i.id=d.item_id AND i.task_id=d.task_id
          AND i.status='active' AND NOT i.blocked
    ) ELSE EXISTS (
        SELECT 1 FROM mailbox_messages a WHERE a.peer_id=d.workspace_id
          AND a.recipient_session_id=d.target_session_id AND a.sender_session_id=d.sender_session_id
          AND a.read_at IS NOT NULL AND json_extract(a.headers,'$.supplement_to')=d.message_id
          AND json_extract(a.headers,'$.answer_to')=(
            SELECT s.message_id FROM remote_mail_sent s WHERE s.namespace='personal-mail'
              AND s.peer_id=o.peer_id AND s.actor=d.target_session_id
              AND json_extract(s.payload,'$.target_epoch')=o.remote_epoch
              AND json_extract(s.payload,'$.reply_to')=o.remote_id
              AND json_extract(s.payload,'$.status') IN ('queued','delivered','read')
            ORDER BY s.seq DESC LIMIT 1)
    ) END FROM dispatches d JOIN mailbox_messages o ON o.id=d.message_id
      WHERE d.id=? AND d.active=1 AND d.accepted_at IS NOT NULL",
        super::task_flow::ITEMS
    );
    Ok(c.prepare_cached(&sql)?
        .query_row([id], |r| r.get(0))
        .optional()?
        .unwrap_or(false))
}

/// An accepted worker must be able to report a missing checkout. Keep all
/// session, grant, round and submission checks; only help needs no Git access.
pub(crate) fn can_send_feedback(
    c: &Connection,
    session: &str,
    message: &str,
    kind: crate::mailbox::Feedback,
) -> Result<bool> {
    match kind {
        crate::mailbox::Feedback::Blocked => {
            Ok(current_instruction(c, session, message, true)? && !submitted(c, message)?)
        }
        crate::mailbox::Feedback::Review => can_report(c, session, message),
    }
}

pub(crate) fn can_report(c: &Connection, session: &str, message: &str) -> Result<bool> {
    Ok(valid_instruction(c, session, message, true)? && !submitted(c, message)?)
}

pub(super) fn valid_instruction(
    c: &Connection,
    session: &str,
    message: &str,
    follow_up: bool,
) -> Result<bool> {
    Ok(current_instruction(c, session, message, follow_up)?
        && super::item_worktrees::check(c, message).is_ok())
}

// A progress snapshot grants no right to write. Recheck the dispatch and
// project identity without spawning Git for each note on every peer poll.
pub(super) fn current_instruction(
    c: &Connection,
    session: &str,
    message: &str,
    follow_up: bool,
) -> Result<bool> {
    let round=c.query_row(
        "SELECT d.task_id,coalesce(d.item_id,''),d.sender_session_id,d.workspace_id,d.project_id,d.tool,d.native_id,d.path_id,d.selection IS NOT NULL
         FROM dispatch_state d JOIN mailbox_messages m ON m.id=d.message_id
         WHERE d.message_id=?1 AND d.target_session_id=?2 AND d.active=1 AND d.attempted_at IS NOT NULL
         AND d.delivery IN ('sending','queued','uncertain','delivered') AND (d.feedback='none' OR (?3 AND d.feedback='replied'))
         AND m.reply_to IS NULL AND m.recipient_session_id=?2 AND m.sender_session_id=d.sender_session_id",
         params![message,session,follow_up], |r|Ok((r.get::<_,Option<String>>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,
            (r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?),r.get::<_,bool>(8)?))).optional()?;
    let Some((task, item, sender, workspace, dest, automatic)) = round else {
        return Ok(false);
    };
    if automatic && automatic::check_bound_session(c, task.as_deref(), &dest.0, session).is_err() {
        return Ok(false);
    }
    let Some(task) = task else {
        return Ok(inbound(c, &workspace, session, &dest.0, &dest.1, &dest.2, &dest.3).is_ok());
    };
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
        || unmanaged(c, to)
        || explicit_target(c, to)? != (project.into(), tool.into(), native.into(), path.into())
    {
        return Err(other("permission_denied: 个人互联授权或接收会话已变化"));
    }
    Ok(())
}
pub(crate) fn eligible(db: &Db, d: &Delivery) -> Result<bool> {
    let c = db.read();
    verify(&c, d, false)?;
    Ok(!unmanaged(&c, &d.target_session_id))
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
    use crate::domain::{ParsedSessionMessage, SessionMessageRole, SourceCursorUpdate};

    fn append_turn(db: &Db, session: &str, role: SessionMessageRole, input: &str) {
        let cursor = db.get_session(session).unwrap().unwrap().source_cursor();
        let end = cursor.byte_offset + input.len() as u64;
        let written = db
            .commit_ingest(
                session,
                &[ParsedSessionMessage {
                    source_message_id: Some(new_id()),
                    ts: None,
                    role,
                    content: input.into(),
                }],
                &SourceCursorUpdate {
                    file_identity: cursor.source_file_identity,
                    generation: cursor.generation,
                    start_byte_offset: cursor.byte_offset,
                    byte_offset: end,
                    last_seen_size: end,
                    mtime: None,
                    prefix_hash: String::new(),
                },
            )
            .unwrap();
        assert_eq!(written.len(), 1);
    }

    pub(crate) fn peer_visible(db: &Db, session: &str) -> bool {
        let mut found = false;
        visit_targets(&db.read(), TargetScope::Peer, |r| {
            found |= r.id == session;
            !found
        })
        .unwrap();
        found
    }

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
                "SELECT delivery,feedback FROM dispatch_state WHERE id=?",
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
            ("instruction", json!("bad\rcontrol")),
            ("instruction", json!(" \n ")),
            ("instruction", Value::Null),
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
        {
            let _takeover =
                Takeover::new(db.read().path().unwrap().to_owned(), &new_id(), Some("x"));
            assert!(!eligible(&db, &d).unwrap());
            assert!(claim(&db, &d, false).is_err());
        }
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
        append_turn(&db, "x", SessionMessageRole::User, &d.instruction);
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
        use SessionMessageRole::{Assistant, User};
        for (session, role, input) in [
            ("y", User, d.instruction.as_str()),
            ("x", Assistant, &d.instruction),
            ("x", User, "unrelated"),
            ("x", User, &d.instruction),
        ] {
            append_turn(&db, session, role, input);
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
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
    }

    fn check_feedback_inbox(db: &Db, d: &Delivery) {
        let all = db.mailbox_list("x", "all", None, 10).unwrap();
        assert_eq!((all.total, all.unread, all.items.len()), (0, 0, 0));
        assert!(db
            .mailbox_headers("x", "all", None, 10)
            .unwrap()
            .items
            .is_empty());
        assert_eq!(
            crate::search::messages::mailbox(db, "x", &d.message_id)
                .unwrap()
                .items
                .len(),
            1
        );
        let card = db.mailbox_card_detail("x", &d.message_id).unwrap();
        assert_eq!(card.kind, "assignment");
        assert!(db.mailbox_card_detail("y", &d.message_id).is_err());
        assert!(db.mailbox_read_with_sender("x", &d.message_id).is_err());
        let original = db.mailbox_read("x", &d.message_id).unwrap();
        assert_ne!(original.body, d.instruction);
        assert!(original.body.contains("核对 \"原文\""));
        assert!(original.replied);
        assert_eq!((original.read_at, original.revision), (None, 1));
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
    fn dispatch_first_reply_retires_only_the_original_across_reopen() {
        let (_dir, db, a) = fixture();
        create(&db, &a).unwrap();
        let d = next(&db).unwrap().unwrap();
        claim(&db, &d, false).unwrap();
        finish(&db, &d.id, "delivered", "native input").unwrap();
        assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 0));
        assert!(!db.mailbox_read("x", &d.message_id).unwrap().replied);
        let first = db
            .report_for_test(
                "x",
                &d.message_id,
                "feedback",
                crate::mailbox::Feedback::Blocked,
            )
            .unwrap();
        assert!(!first.replied);
        check_feedback_inbox(&db, &d);
        assert_eq!(db.mailbox_unread_ids("s").unwrap(), [first.id.clone()]);
        assert_eq!(db.mailbox_wait_probe("s").unwrap(), (true, 0));

        let path = std::path::PathBuf::from(db.read().path().unwrap());
        drop(db);
        let db = Db::open(&path).unwrap();
        check_feedback_inbox(&db, &d);
        let fresh = db.mailbox_send("x", Some("s"), "ordinary mail").unwrap();
        assert_eq!(db.mailbox_unread_ids("x").unwrap(), [fresh.id.clone()]);
        assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 1));
        let page = poll_mail(&db);
        assert_eq!(page["status"], "messages");
        assert_eq!(page["items"][0]["id"], fresh.id);
        assert!(page["items"][0].get("body").is_none());
        assert_eq!(page["items"][0]["replied"], false);
        assert_eq!(
            (page["total"].as_i64(), page["unread"].as_i64()),
            (Some(1), Some(1))
        );
        assert!(page["next_cursor"].is_null());
        db.mailbox_mark("x", &fresh.id, 1, true).unwrap();
        let another = db
            .report_for_test(
                "x",
                &d.message_id,
                "feedback",
                crate::mailbox::Feedback::Review,
            )
            .unwrap();
        assert_ne!(first.id, another.id);
        assert_eq!(another.dispatch_id.as_ref(), Some(&d.id));
        assert_eq!(db.mailbox_wait_probe("x").unwrap(), (true, 0));
        assert_eq!(db.mailbox_unread("s").unwrap(), 0);
    }

    #[test]
    fn stale_worker_cannot_submit_after_handoff() {
        let (_dir, db, a) = fixture();
        create(&db, &a).unwrap();
        let first = next(&db).unwrap().unwrap();
        claim(&db, &first, false).unwrap();
        finish(&db, &first.id, "delivered", "verified").unwrap();
        assert!(automatic::acknowledge(&db, "x", &first.message_id).unwrap());
        db.write()
            .execute("UPDATE workstreams SET lead_session_id='s2'", [])
            .unwrap();
        assert!(db
            .reply_feedback(
                "x",
                &first.message_id,
                "late",
                Some(crate::mailbox::Feedback::Review)
            )
            .is_err());
        assert!(db
            .mailbox_reply_local("x", &first.message_id, "late")
            .is_err());
        assert_eq!(state(&db, &first.id).1, "none");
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
                "UPDATE dispatches SET active=0,delivery='uncertain',closure='superseded'",
                [],
            )
            .unwrap();
        assert!(create(&db, &a).is_err());
        assert!(db
            .mailbox_reply_local("x", &d.message_id, "迟到的信")
            .is_err());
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
        db.report_for_test("x", &d.message_id, "完成", crate::mailbox::Feedback::Review)
            .unwrap();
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
                .query_row(
                    "SELECT count(*) FROM mailbox_messages WHERE dispatch_late IS NOT NULL",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
    }
    #[test]
    fn verified_unaccepted_failure_blocks_auto_selection_across_tasks_until_explicit_acceptance() {
        let (_dir, db, args) = fixture();
        create(&db, &args).unwrap();
        let first = next(&db).unwrap().unwrap();
        claim(&db, &first, false).unwrap();
        finish(&db, &first.id, "uncertain", "写入结果不明").unwrap();
        db.tx(|c| {
            change(
                c,
                "s",
                "dispatch_cancel",
                &json!({
                    "task_id":"t","dispatch_id":first.id,"verified_stop":"已核实原终端停止"
                }),
            )
        })
        .unwrap();
        let expiry: i64 = db.read().query_row(
            "SELECT expires-unixepoch() FROM dispatch_exclusions WHERE scope='' AND kind='session' AND subject='x'",
            [], |r| r.get(0),
        ).unwrap();
        assert!(expiry > 0 && expiry <= 86400);
        let mut second_args = args;
        second_args["item_id"] = json!("j");
        create(&db, &second_args).unwrap();
        let second = next(&db).unwrap().unwrap();
        claim(&db, &second, false).unwrap();
        finish(&db, &second.id, "delivered", "原生投递").unwrap();
        assert!(automatic::acknowledge(&db, "x", &second.message_id).unwrap());
        assert_eq!(db.read().query_row(
            "SELECT count(*) FROM dispatch_exclusions WHERE scope='' AND kind='session' AND subject='x'",
            [], |r| r.get::<_,i64>(0),
        ).unwrap(), 0);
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
