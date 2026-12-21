//! Read-only memory coverage. Counts refer to ingested user/assistant messages
//! or task-local activity, never to unseen bytes or private correspondence.
use crate::error::{other, Result};
use crate::storage::{freshness as repo, Db};
use rusqlite::{params, Connection};
use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
pub struct SummaryFreshness {
    pub refreshed_at: Option<String>,
    /// None when a rewrite or an unknown consumed frontier prevents an exact count.
    pub pending_messages: Option<i64>,
    pub history_rewritten_sessions: usize,
    pub unknown_coverage_sessions: usize,
    pub scope_changed: bool,
    pub pending: bool,
}

pub fn summary(conn: &Connection, kind: &str, id: &str) -> Result<SummaryFreshness> {
    if kind == "task" {
        return super::task::freshness(conn, id);
    }
    if kind != "session" {
        return Err(other("无效的记忆范围"));
    }
    let mut result = SummaryFreshness::default();
    let (generation,latest,consumed,through,exists,refreshed) = conn.query_row(
        "SELECT s.fact_generation,s.latest_message_seq,c.ingest_generation,c.processed_through_seq,c.session_id IS NOT NULL,c.refreshed_at
         FROM sessions s LEFT JOIN session_contexts c ON c.session_id=s.id WHERE s.id=?1",
        [id],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,Option<i64>>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,bool>(4)?,r.get(5)?)))?;
    result.refreshed_at = refreshed;
    result.pending_messages = match (exists, consumed, through) {
        (false, ..) => Some(latest),
        (true, Some(g), Some(n)) if g == generation && n <= latest => Some(latest - n),
        (true, Some(_), Some(_)) => {
            result.history_rewritten_sessions = 1;
            None
        }
        _ => {
            result.unknown_coverage_sessions = 1;
            None
        }
    };
    result.pending = result.pending_messages != Some(0);
    Ok(result)
}

#[derive(Serialize)]
pub struct SourceCheck {
    pub id: String,
    pub agent: crate::domain::AgentTool,
    pub path: String,
    pub check: repo::SyncCheck,
}
#[derive(Default, Serialize)]
pub struct SessionChecks {
    pub total: usize,
    pub checked: usize,
    pub unknown: usize,
    pub failed: usize,
    pub missing: usize,
    pub oldest_checked_at: Option<String>,
    pub latest_checked_at: Option<String>,
}
#[derive(Serialize)]
pub struct FreshnessView {
    pub kind: Option<String>,
    pub id: Option<String>,
    pub all_sources: repo::SyncCheck,
    pub sources: Vec<SourceCheck>,
    pub sessions: SessionChecks,
    pub session_check: Option<repo::SyncCheck>,
    pub summary: Option<SummaryFreshness>,
}

pub fn view(db: &Db, kind: Option<&str>, id: Option<&str>) -> Result<FreshnessView> {
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    let scope = match (kind,id) {
        (None,None) => Some("1=1"),
        (Some("session"),Some(_)) => Some("s.id=?1"),
        (Some("task"),Some(_)) => None,
        (Some("project"),Some(_)) => Some("EXISTS(SELECT 1 FROM project_session_membership m WHERE m.session_id=s.id AND m.project_id=?1)"),
        _ => return Err(other("kind 与 id 必须同时提供，kind 为 session/task/project")),
    };
    if let (Some(kind), Some(id)) = (kind, id) {
        let table = match kind {
            "session" => "sessions",
            "task" => "workstreams",
            _ => "projects",
        };
        let exists: bool = tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id=?1)"),
            [id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(other("记忆目标不存在"));
        }
    }
    let mut stats = SessionChecks::default();
    let mut source_paths = Vec::new();
    if let Some(scope) = scope {
        let sql = format!("SELECT s.agent_tool,s.source_path,c.started_at,c.finished_at,c.outcome,c.checked_at FROM sessions s LEFT JOIN sync_checks c ON c.scope='session' AND c.target_id=s.id WHERE {scope}");
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = if kind.is_some() {
            stmt.query(params![id])?
        } else {
            stmt.query([])?
        };
        while let Some(r) = rows.next()? {
            stats.total += 1;
            let check = repo::SyncCheck {
                started_at: r.get(2)?,
                finished_at: r.get(3)?,
                outcome: r.get(4)?,
                checked_at: r.get(5)?,
            };
            if let Some(at) = &check.checked_at {
                stats.checked += 1;
                if stats.oldest_checked_at.as_ref().is_none_or(|old| at < old) {
                    stats.oldest_checked_at = Some(at.clone());
                }
                if stats.latest_checked_at.as_ref().is_none_or(|old| at > old) {
                    stats.latest_checked_at = Some(at.clone());
                }
            } else {
                stats.unknown += 1;
            }
            match check.outcome.as_deref() {
                Some("missing") => stats.missing += 1,
                Some("failed" | "partial" | "cancelled") => stats.failed += 1,
                _ => {}
            }
            source_paths.push((r.get::<_, String>(0)?, r.get::<_, String>(1)?));
        }
    }
    let mut stmt =
        tx.prepare("SELECT id,agent_tool,path,origin FROM ingest_sources ORDER BY id")?;
    let sources = stmt
        .query_map([], |r| {
            Ok(crate::domain::IngestSource {
                id: r.get(0)?,
                agent: crate::domain::AgentTool::parse(&r.get::<_, String>(1)?)
                    .ok_or_else(|| rusqlite::Error::InvalidQuery)?,
                path: r.get(2)?,
                origin: r.get(3)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut relevant = Vec::new();
    for source in sources {
        let roots = crate::adapters::source_discovery_roots(&source);
        if kind.is_none()
            || kind == Some("project")
            || source_paths.iter().any(|(agent, path)| {
                agent == source.agent.as_str()
                    && roots
                        .iter()
                        .any(|root| crate::workspace::is_within(path, &root.to_string_lossy()))
            })
        {
            let check = repo::check(&tx, "source", &source.id)?;
            relevant.push(SourceCheck {
                id: source.id,
                agent: source.agent,
                path: source.path,
                check,
            });
        }
    }
    let result = FreshnessView {
        kind: kind.map(str::to_owned),
        id: id.map(str::to_owned),
        all_sources: repo::check(&tx, "all", "")?,
        sources: relevant,
        sessions: stats,
        session_check: if kind == Some("session") {
            Some(repo::check(&tx, "session", id.unwrap())?)
        } else {
            None
        },
        summary: kind
            .filter(|k| *k != "project")
            .zip(id)
            .map(|(kind, id)| summary(&tx, kind, id))
            .transpose()?,
    };
    drop(stmt);
    tx.commit()?;
    Ok(result)
}
