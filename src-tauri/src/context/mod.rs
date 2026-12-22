//! Session summaries are read from storage and updated by explicit, snapshot-guarded submissions.
pub(crate) mod delegation;
pub mod freshness;
pub(crate) mod interactive;
pub mod items;
pub mod prompts;
mod query;
pub mod summary;
use crate::domain::{ContextUpdateError, ContextUpdateStatus, Session, SessionContextFields};
use crate::error::{AppError, Result};
use crate::storage::context_repo::commit_session_context_conn;
use crate::storage::Db;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use summary::SessionReply;

#[derive(Debug, Clone, Serialize)]
pub struct SessionContextView {
    pub session_id: String,
    pub fields: Option<SessionContextFields>,
    pub revision: i64,
    pub ingest_generation: i64,
    pub processed_through_seq: i64,
    pub latest_message_seq: i64,
    pub updated_at: Option<String>,
    pub pending: bool,
    pub freshness: freshness::SummaryFreshness,
}

#[derive(Serialize)]
struct SessionUpdateOutcome {
    session_id: String,
    status: ContextUpdateStatus,
    revision: i64,
}

#[derive(Serialize, Deserialize)]
struct SessionSnapshot {
    session: Session,
    revision: i64,
    summary_generation: Option<i64>,
    generation: i64,
    latest: i64,
    from: i64,
    summary_through_at: Option<String>,
    last_message_at: Option<String>,
}
impl SessionSnapshot {
    fn read(db: &Db, session: Session, regenerate: bool) -> Result<Self> {
        let conn = db.read();
        let tx = conn.unchecked_transaction()?;
        let existing: Option<(i64, i64, i64)> = tx.query_row(
            "SELECT revision,ingest_generation,processed_through_seq FROM session_contexts WHERE session_id=?1",
            [&session.id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).optional()?;
        let (generation, latest) =
            crate::storage::context_repo::get_ingest_state_conn(&tx, &session.id)?;
        let from = existing
            .filter(|c| !regenerate && c.1 == generation)
            .map_or(0, |c| c.2);
        let summary_through_at = query::message_time(&tx, &session.id, from)?;
        let last_message_at = query::message_time(&tx, &session.id, latest)?;
        tx.commit()?;
        Ok(Self {
            session,
            revision: existing.map_or(0, |c| c.0),
            summary_generation: existing.map(|c| c.1),
            generation,
            latest,
            from,
            summary_through_at,
            last_message_at,
        })
    }
    fn last_message_at(&self) -> Option<&str> {
        self.last_message_at.as_deref()
    }
    fn revision(&self) -> i64 {
        self.revision
    }
    fn pending(&self) -> bool {
        self.latest > self.from
            || self
                .summary_generation
                .is_some_and(|g| g != self.generation)
    }
    fn validate(&self, conn: &rusqlite::Connection) -> Result<()> {
        let identity: Option<(i64,i64,Option<String>,i64)>=conn.query_row(
            "SELECT fact_generation,COALESCE((SELECT revision FROM session_contexts WHERE session_id=sessions.id),0),(SELECT project_id FROM workspace_paths WHERE id=sessions.workspace_path_id),latest_message_seq FROM sessions WHERE id=?1",
            [&self.session.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        if identity.as_ref().is_none_or(|i| {
            i.0 != self.generation
                || i.1 != self.revision()
                || i.2 != self.session.project_id
                || i.3 < self.latest
        }) {
            return Err(stale());
        }
        Ok(())
    }

    fn commit(&self, tx: &rusqlite::Connection, fields: &SessionContextFields) -> Result<i64> {
        self.validate(tx)?;
        let revision = commit_session_context_conn(
            tx,
            &self.session.id,
            fields,
            self.revision,
            self.generation,
            self.latest,
        )?;
        crate::storage::freshness::mark_refreshed(tx, &self.session.id)?;
        Ok(revision)
    }
}

fn stale() -> AppError {
    AppError::context(ContextUpdateError::ConcurrencyConflict(
        "内容已变化，请重新更新".into(),
    ))
}
fn invalid(error: impl std::fmt::Display) -> AppError {
    AppError::context(ContextUpdateError::InvalidOutput(error.to_string()))
}
pub fn session_context_view(db: &Db, id: &str) -> Result<SessionContextView> {
    let ctx = db.get_session_context(id)?;
    let (generation, latest) = db.get_session_ingest_state(id)?;
    let from = ctx
        .as_ref()
        .filter(|c| c.ingest_generation == generation)
        .map(|c| c.processed_through_seq)
        .unwrap_or(0);
    Ok(SessionContextView {
        session_id: id.into(),
        fields: ctx
            .as_ref()
            .filter(|c| !c.fields.summary.is_empty())
            .map(|c| c.fields.clone()),
        revision: ctx.as_ref().map(|c| c.revision).unwrap_or(0),
        ingest_generation: generation,
        processed_through_seq: from,
        latest_message_seq: latest,
        updated_at: ctx.as_ref().map(|c| c.updated_at.clone()),
        freshness: freshness::summary(&db.read(), id)?,
        pending: latest > from
            || ctx
                .as_ref()
                .is_some_and(|c| c.ingest_generation != generation),
    })
}

#[cfg(test)]
mod tests;
