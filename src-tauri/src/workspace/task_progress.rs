//! Volatile work notes, never task events, mailbox content or durable receipts.
//! Lock order is always connection -> registry. Callers must authorize the
//! task before attaching a projection; a note never grants access to a task.
use super::{dispatch, linked_tasks};
use crate::{
    error::{other, Result},
    storage::{now, Db},
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Progress {
    pub message: String,
    pub updated_at: String,
}
#[derive(Clone)]
struct Note {
    target: String,
    progress: Progress,
}
#[derive(Default)]
struct Registry {
    notes: BTreeMap<String, Note>,
    requests: BTreeMap<(String, String), (String, String, Value)>,
}
static NOTES: OnceLock<Mutex<BTreeMap<String, Registry>>> = OnceLock::new();
fn registry() -> &'static Mutex<BTreeMap<String, Registry>> {
    NOTES.get_or_init(Default::default)
}
fn scope(c: &Connection) -> String {
    c.path().unwrap_or_default().to_owned()
}
fn valid_text(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 500 && !s.chars().any(char::is_control)
}

fn eligible(c: &Connection, id: &str, target: &str) -> Result<bool> {
    let Some((mid, actual)) = c
        .query_row(
            "SELECT d.message_id,d.target_session_id FROM dispatch_state d
        WHERE d.id=? AND d.active=1 AND d.accepted_at IS NOT NULL
          AND NOT EXISTS(SELECT 1 FROM item_worktrees w WHERE w.message_id=d.message_id
            AND w.state NOT IN ('ready','remote'))",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(false);
    };
    if actual != target {
        return Ok(false);
    }
    if dispatch::submitted(c, &mid)? {
        return Ok(false);
    }
    if let Some((link, _)) = target.strip_prefix("peer:").and_then(|v| v.split_once(':')) {
        return linked_tasks::current_round(c, link, &mid);
    }
    dispatch::current_instruction(c, target, &mid, true)
}

/// Fail closed on validation errors. Safe inside an existing lifecycle tx.
pub(crate) fn clear_conn(c: &Connection) {
    let mut all = registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(store) = all.get_mut(&scope(c)) else {
        return;
    };
    store
        .notes
        .retain(|id, note| eligible(c, id, &note.target).unwrap_or(false));
    store
        .requests
        .retain(|_, (id, _, _)| store.notes.contains_key(id));
}

pub(crate) fn update(
    db: &Db,
    session: &str,
    dispatch_id: &str,
    message: &str,
    request_id: &str,
) -> Result<Value> {
    let message = message.trim();
    if !valid_text(message)
        || request_id.is_empty()
        || request_id.len() > 128
        || request_id.chars().any(char::is_control)
    {
        return Err(other(
            "invalid_arguments: 进度须为不超过500字的单行短文本，并提供请求编号",
        ));
    }
    let c = db.read();
    clear_conn(&c);
    if !eligible(&c, dispatch_id, session)? {
        return Err(other(
            "invalid_state: 仅当前已接单且未交付的执行会话可更新进度",
        ));
    }
    let mut all = registry().lock().unwrap_or_else(|e| e.into_inner());
    let store = all.entry(scope(&c)).or_default();
    let key = (session.into(), request_id.into());
    let digest = format!("{:x}", Sha256::digest(message.as_bytes()));
    if let Some((id, old, result)) = store.requests.get(&key) {
        return if id == dispatch_id && old == &digest {
            Ok(result.clone())
        } else {
            Err(other("request_conflict: 请求编号已用于其他进度"))
        };
    }
    let progress = Progress {
        message: message.into(),
        updated_at: now(),
    };
    let result = json!({"dispatch_id":dispatch_id,"updated_at":progress.updated_at});
    store.notes.insert(
        dispatch_id.into(),
        Note {
            target: session.into(),
            progress,
        },
    );
    store
        .requests
        .insert(key, (dispatch_id.into(), digest, result.clone()));
    Ok(result)
}

pub(crate) fn get_conn(c: &Connection, id: &str) -> Option<Progress> {
    let note = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&scope(c))?
        .notes
        .get(id)?
        .clone();
    eligible(c, id, &note.target).ok()?.then_some(note.progress)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteProgress {
    session: String,
    round: i64,
    progress: Progress,
}

pub(crate) fn export_conn(c: &Connection, link: &str) -> Result<BTreeMap<String, RemoteProgress>> {
    clear_conn(c);
    let mut out = BTreeMap::new();
    let mut q=c.prepare("SELECT id,message_id,target_session_id,round FROM dispatches WHERE task_id IS NULL AND workspace_id=? AND active=1")?;
    for row in q.query_map([link], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })? {
        let (id, mid, session, round) = row?;
        if let Some(progress) = get_conn(c, &id) {
            out.insert(
                mid,
                RemoteProgress {
                    session,
                    round,
                    progress,
                },
            );
        }
    }
    Ok(out)
}

/// This lives outside the persistent directory/snapshot and never changes the
/// task's revision, event stream or remote activity return value.
pub(crate) fn accept_conn(
    c: &Connection,
    link: &str,
    notes: BTreeMap<String, RemoteProgress>,
) -> Result<()> {
    let mut accepted = BTreeMap::new();
    for (mid, note) in notes {
        if !valid_text(&note.progress.message)
            || chrono::DateTime::parse_from_rfc3339(&note.progress.updated_at).is_err()
        {
            return Err(other("invalid_arguments: 对端进度无效"));
        }
        let target = format!("peer:{link}:{}", note.session);
        let id=c.query_row("SELECT id FROM dispatches WHERE message_id=? AND target_session_id=? AND round=? AND task_id IS NOT NULL",params![mid,target,note.round],|r|r.get::<_,String>(0)).optional()?;
        if let Some(id) = id.filter(|id| eligible(c, id, &target).unwrap_or(false)) {
            accepted.insert(
                id,
                Note {
                    target,
                    progress: note.progress,
                },
            );
        }
    }
    clear_conn(c);
    let mut all = registry().lock().unwrap_or_else(|e| e.into_inner());
    let store = all.entry(scope(c)).or_default();
    // Omission is withdrawal, including an old peer without this capability.
    let prefix = format!("peer:{link}:");
    store
        .notes
        .retain(|id, note| !note.target.starts_with(&prefix) || accepted.contains_key(id));
    for (id, note) in accepted {
        let older = store.notes.get(&id).is_some_and(|old| {
            chrono::DateTime::parse_from_rfc3339(&old.progress.updated_at).ok()
                > chrono::DateTime::parse_from_rfc3339(&note.progress.updated_at).ok()
        });
        if !older {
            store.notes.insert(id, note);
        }
    }
    Ok(())
}

pub(crate) fn forget_link(c: &Connection, link: &str) {
    let mut all = registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(store) = all.get_mut(&scope(c)) {
        let prefix = format!("peer:{link}:");
        store
            .notes
            .retain(|_, note| !note.target.starts_with(&prefix));
    }
}

#[cfg(test)]
mod tests;
