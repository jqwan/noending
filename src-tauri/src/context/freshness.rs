//! Read-only synchronization status for visible sources and sessions.
use crate::error::{other, Result};
use crate::storage::{freshness as repo, Db};
use rusqlite::params;
use serde::Serialize;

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
}

pub fn view(db: &Db, kind: Option<&str>, id: Option<&str>) -> Result<FreshnessView> {
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    let scope = match (kind,id) {
        (None,None) => "1=1",
        (Some("session"),Some(_)) => "s.id=?1",
        (Some("project"),Some(_)) => "EXISTS(SELECT 1 FROM project_session_membership m WHERE m.session_id=s.id AND m.project_id=?1)",
        _ => return Err(other("kind 与 id 必须同时提供，kind 为 session/project")),
    };
    if let (Some(kind), Some(id)) = (kind, id) {
        let table = match kind {
            "session" => "sessions",
            _ => "projects",
        };
        let exists: bool = tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id=?1)"),
            [id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(other("同步目标不存在"));
        }
    }
    let mut stats = SessionChecks::default();
    let mut source_paths = Vec::new();
    {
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
    };
    drop(stmt);
    tx.commit()?;
    Ok(result)
}
