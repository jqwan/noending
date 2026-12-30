//! List-specific projections: select only the fields displayed or filtered by
//! the UI. Full entities remain available through get_session for detail/runtime.
use super::{Db, SessionFilter};
use crate::domain::{AgentTool, SessionListItem, SessionListScope};
use crate::error::Result;
use rusqlite::{Connection, OptionalExtension, Row};
use std::collections::HashMap;

// 按 dispatch_pending 倒序取该会话已接单的最新有效派工，仅限可见任务。
// 互联接单镜像没有本地事项，不从私信推断。送验即结束执行，不等验收。
const LIST_SELECT: &str = "SELECT sessions.id,agent_tool,root_native_session_id,
    COALESCE(custom_title,title) AS title,custom_title,cwd,
    workspace_path_id,started_at,last_activity_at,last_conversation_at,archived_at,
    source_kind,latest_message_seq,
    (SELECT m.project_id FROM project_session_membership m WHERE m.session_id=sessions.id) AS project_id,
    (SELECT i.title FROM dispatches d
     JOIN task_items i ON i.id=d.item_id AND i.task_id=d.task_id
     JOIN workstreams w ON w.id=d.task_id AND w.lead_session_id=d.sender_session_id
     WHERE d.target_session_id=sessions.id AND sessions.archived_at IS NULL
       AND d.active=1 AND d.stop_verified=0
       AND d.closure IS NULL AND d.delivery='delivered' AND d.accepted_at IS NOT NULL
       AND w.visibility='normal' AND w.status='active' AND i.status='active'
       AND NOT EXISTS (SELECT 1 FROM mailbox_messages r WHERE r.reply_to=d.message_id
                       AND r.dispatch_late=0 AND r.feedback='review')
     ORDER BY d.created_at DESC,d.rowid DESC LIMIT 1) AS current_item_title
    FROM sessions";

pub(super) fn query_sessions<T>(
    conn: &Connection,
    select: &str,
    filter: &SessionFilter,
    limit: Option<usize>,
    offset: usize,
    row: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut sql = format!("{select} WHERE 1=1");
    let mut values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
    if let Some(project) = &filter.project_id {
        values.push(Box::new(project.clone()));
        sql.push_str(&format!(
            " AND sessions.id IN (SELECT session_id FROM project_session_membership WHERE project_id=?{})",
            values.len()
        ));
    }
    if let Some(agent) = filter.agent {
        values.push(Box::new(agent.as_str().to_string()));
        sql.push_str(&format!(" AND agent_tool=?{}", values.len()));
    }
    match filter.scope {
        SessionListScope::Unarchived => sql.push_str(" AND archived_at IS NULL"),
        SessionListScope::Archived => sql.push_str(" AND archived_at IS NOT NULL"),
        SessionListScope::All => {}
    }
    sql.push_str(" ORDER BY COALESCE(last_conversation_at,last_activity_at,started_at) DESC,id");
    // A caller may request a bounded preview. Browsing/filtering consumers
    // receive all lightweight rows, never a silently truncated result.
    if let Some(limit) = limit {
        values.push(Box::new(limit as i64));
        sql.push_str(&format!(" LIMIT ?{}", values.len()));
        if offset > 0 {
            values.push(Box::new(offset as i64));
            sql.push_str(&format!(" OFFSET ?{}", values.len()));
        }
    }
    let mut statement = conn.prepare(&sql)?;
    let refs: Vec<&dyn rusqlite::types::ToSql> = values.iter().map(|v| v.as_ref()).collect();
    let rows = statement.query_map(refs.as_slice(), row)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

impl Db {
    pub fn current_item_title(&self, session_id: &str) -> Result<Option<String>> {
        let sql = format!("SELECT current_item_title FROM ({LIST_SELECT}) WHERE id=?1");
        Ok(self
            .read()
            .query_row(&sql, [session_id], |row| row.get::<_, Option<String>>(0))
            .optional()?
            .flatten())
    }

    pub(crate) fn project_session_items(&self, project_id: &str) -> Result<Vec<SessionListItem>> {
        let conn = self.read();
        let mut statement = conn.prepare(&format!(
            "{LIST_SELECT} WHERE sessions.id IN (SELECT session_id FROM project_session_membership WHERE project_id=?1)
             ORDER BY COALESCE(last_conversation_at,last_activity_at,started_at) DESC,id"
        ))?;
        let rows = statement.query_map([project_id], row_list_item)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn list_session_items(
        &self,
        filter: SessionFilter,
        limit: Option<usize>,
    ) -> Result<Vec<SessionListItem>> {
        self.session_items_page(filter, limit, 0)
    }

    pub(crate) fn session_items_page(
        &self,
        filter: SessionFilter,
        limit: Option<usize>,
        offset: usize,
    ) -> Result<Vec<SessionListItem>> {
        query_sessions(
            &self.read(),
            LIST_SELECT,
            &filter,
            limit,
            offset,
            row_list_item,
        )
    }

    /// Counts used by agent tool cards. No session bodies/metadata/associations are
    /// loaded, and counts have no preview limit.
    pub fn session_counts_by_agent(&self) -> Result<HashMap<String, i64>> {
        let conn = self.read();
        let mut statement = conn.prepare(
            "SELECT agent_tool,COUNT(*) FROM sessions WHERE archived_at IS NULL GROUP BY agent_tool",
        )?;
        let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<HashMap<_, _>, _>>()?)
    }

    /// Latest session activity timestamp per agent for sorting in the agent tool board.
    pub fn agent_latest_activities(&self) -> Result<HashMap<String, String>> {
        let conn = self.read();
        let mut statement = conn.prepare(
            "SELECT agent_tool, MAX(COALESCE(last_conversation_at, last_activity_at, started_at))
             FROM sessions
             WHERE archived_at IS NULL
             GROUP BY agent_tool",
        )?;
        let rows = statement.query_map([], |r| {
            let agent: String = r.get(0)?;
            let max_time: Option<String> = r.get(1)?;
            Ok((agent, max_time))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (agent, max_time) = row?;
            if let Some(t) = max_time {
                map.insert(agent, t);
            }
        }
        Ok(map)
    }
}

pub(super) fn row_list_item(r: &Row<'_>) -> rusqlite::Result<SessionListItem> {
    Ok(SessionListItem {
        id: r.get("id")?,
        agent: AgentTool::parse(&r.get::<_, String>("agent_tool")?).unwrap_or(AgentTool::Codex),
        root_native_session_id: r.get("root_native_session_id")?,
        title: r.get("title")?,
        custom_title: r.get("custom_title")?,
        current_item_title: r.get("current_item_title")?,
        cwd: r.get("cwd")?,
        workspace_path_id: r.get("workspace_path_id")?,
        project_id: r.get("project_id")?,
        started_at: r.get("started_at")?,
        last_activity_at: r.get("last_activity_at")?,
        last_conversation_at: r.get("last_conversation_at")?,
        archived_at: r.get("archived_at")?,
        source_kind: r.get("source_kind")?,
        latest_message_seq: r.get("latest_message_seq")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_subtitle_tracks_the_latest_accepted_assignment_until_submission() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("sessions.db")).unwrap();
        db.write().execute_batch(
            "INSERT INTO sessions(id,agent_tool,root_native_session_id,title,custom_title,source_kind,source_path)
             VALUES('worker','codex','native','原名','别名','test','test'),
                   ('lead','codex','lead-native','负责人',NULL,'test','test');
             INSERT INTO workstreams(id,title,lead_session_id,status,created_at,updated_at)
             VALUES('task','任务','lead','active','1','1');
             INSERT INTO task_items(id,task_id,title,status,created_at,updated_at)
             VALUES('a','task','旧事项','active','1','1'),('b','task','新事项','active','2','2');
             INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,target_session_id,
                 project_id,native_id,tool,path_id,message_id,delivery,accepted_at,created_at,updated_at)
             VALUES('first','task','a',1,'local','lead','worker','','native','codex','','first-mail','delivered','1','1','1'),
                   ('second','task','b',1,'local','lead','worker','','native','codex','','00000000-0000-4000-8000-000000000002','delivered',NULL,'2','2'),
                   ('mirror',NULL,NULL,1,'peer','peer:peer:lead','worker','','native','codex','','remote-mail','delivered','3','3','3');",
        ).unwrap();
        let check = |expected: Option<&str>| {
            let rows = db
                .list_session_items(SessionFilter::default(), None)
                .unwrap();
            let lead = rows.iter().find(|row| row.id == "lead").unwrap();
            assert_eq!(lead.title.as_deref(), Some("负责人"));
            assert!(lead.custom_title.is_none());
            let worker = rows.iter().find(|row| row.id == "worker").unwrap();
            assert_eq!(worker.title.as_deref(), Some("别名"));
            assert_eq!(worker.custom_title.as_deref(), Some("别名"));
            assert_eq!(worker.current_item_title.as_deref(), expected);
            assert_eq!(
                db.current_item_title("worker").unwrap().as_deref(),
                expected
            );
        };
        assert_eq!(db.current_item_title("lead").unwrap(), None);
        check(Some("旧事项"));
        db.write()
            .execute(
                "UPDATE dispatches SET accepted_at='2' WHERE id='second'",
                [],
            )
            .unwrap();
        check(Some("新事项"));
        db.write()
            .execute("UPDATE task_items SET title='改名后' WHERE id='b'", [])
            .unwrap();
        check(Some("改名后"));
        db.write().execute_batch(
            "INSERT INTO mailbox_messages(id,recipient_session_id,sender_session_id,body,feedback,reply_to,dispatch_late,created_at)
             VALUES('00000000-0000-4000-8000-000000000003','lead','worker','成果','review','00000000-0000-4000-8000-000000000002',0,'3');",
        ).unwrap();
        check(Some("旧事项"));
        db.write()
            .execute("UPDATE dispatches SET active=0 WHERE id='first'", [])
            .unwrap();
        check(None);
    }
}
