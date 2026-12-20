//! Session ↔ WorkspacePath. Project membership is derived at read time.

use rusqlite::{params, Connection};

use crate::error::Result;

use super::Db;

impl Db {
    /// Archive state does not change a Session’s workspace path.
    pub fn list_sessions_for_workspace_path(
        &self,
        path_id: &str,
    ) -> Result<Vec<crate::domain::Session>> {
        Self::sessions_for_path_conn(&self.read(), path_id)
    }

    pub(crate) fn sessions_for_path_conn(
        conn: &Connection,
        path_id: &str,
    ) -> Result<Vec<crate::domain::Session>> {
        let mut st = conn.prepare(&format!(
            "{} WHERE workspace_path_id = ?1
              ORDER BY COALESCE(last_activity_at, started_at) DESC, id",
            super::SESSION_SELECT
        ))?;
        let mapped = st.query_map(params![path_id], super::row_session)?;
        Ok(mapped.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

/// Point a Session at a WorkspacePath. Its Project follows the path at read time.
pub fn attach_session_workspace_path_conn(
    conn: &Connection,
    session_id: &str,
    workspace_path_id: Option<&str>,
) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE sessions SET workspace_path_id = ?2 WHERE id = ?1",
        params![session_id, workspace_path_id],
    )? == 1;
    if changed {
        super::index_session_conn(conn, session_id)?;
    }
    Ok(changed)
}
