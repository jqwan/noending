//! The task summary uses a complete snapshot of shared state. Never copy mail,
//! dispatch instructions or arbitrary activity payloads into the extractor.
use super::*;
use crate::storage::context_repo::{
    commit_workstream_summary_conn, get_workstream_context_state_conn,
};
use crate::workspace::task_space;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Snapshot {
    id: String,
    session: Option<String>,
    fingerprint: String,
    revision: i64,
    input_revision: i64,
    through: i64,
    regenerate: bool,
}

fn records(conn: &Connection, id: &str) -> Result<Vec<Value>> {
    let task = task_space::shared_conn(conn, id)?;
    let mut header = json!({"type":"task","task_id":id});
    for field in [
        "title",
        "description",
        "goal",
        "scope",
        "criteria",
        "owner_name",
        "status",
        "priority",
        "due_at",
        "version",
        "conclusion",
        "updated_at",
    ] {
        header[field] = task[field].clone();
    }
    let mut projects = conn.prepare(
        "SELECT wp.project_id FROM workstream_projects wp
            WHERE wp.workstream_id=?1 AND NOT EXISTS (
              SELECT 1 FROM project_agents a WHERE a.project_id=wp.project_id)
            ORDER BY wp.project_id",
    )?;
    header["projects"] = json!(projects
        .query_map([id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?);
    let mut rows = vec![header];
    for (kind, collection, fields) in [
        (
            "item",
            "items",
            &[
                "id",
                "title",
                "description",
                "revision",
                "criteria",
                "status",
                "progress",
                "blocker",
                "next_step",
                "result_version",
                "evidence",
                "review",
            ][..],
        ),
        (
            "dispatch",
            "dispatches",
            &[
                "id",
                "item_id",
                "round",
                "delivery",
                "feedback",
                "active",
                "created_at",
                "updated_at",
            ][..],
        ),
    ] {
        for item in task[collection].as_array().ok_or_else(stale)? {
            let mut record = json!({"type":kind});
            for &field in fields {
                record[field] = item[field].clone();
            }
            rows.push(record);
        }
    }
    rows.push(json!({"type":"end","marker":"END_OF_TASK_INPUT"}));
    Ok(rows)
}

fn fingerprint(rows: &[Value]) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(rows)?)))
}

// A task-local counter avoids exposing the workspace-wide activity sequence.
fn activity_count(conn: &Connection, id: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM task_activities WHERE task_id=?1",
        [id],
        |r| r.get(0),
    )?)
}

impl Snapshot {
    pub(super) fn read(conn: &Connection, id: &str, regenerate: bool) -> Result<Self> {
        let state = query::task_state(conn, id)?;
        Ok(Self {
            id: id.into(),
            session: None,
            fingerprint: fingerprint(&records(conn, id)?)?,
            revision: state.context_revision,
            input_revision: state.input_revision,
            through: activity_count(conn, id)?,
            regenerate,
        })
    }

    pub(super) fn matches(&self, id: &str, session: Option<&str>) -> bool {
        self.id == id && self.session.as_deref() == session
    }

    pub(super) fn readable_by(&self, conn: &Connection, session: &str) -> Result<bool> {
        task_space::can_read_task_conn(conn, session, &self.id)
    }

    pub(super) fn authorize_session(&mut self, conn: &Connection, session: &str) -> Result<()> {
        if !self.readable_by(conn, session)? {
            return Err(other("permission_denied: 无权读取任务摘要"));
        }
        self.session = Some(session.to_owned());
        Ok(())
    }

    fn checked_rows(&self, conn: &Connection) -> Result<Vec<Value>> {
        if let Some(owner) = &self.session {
            if !self.readable_by(conn, owner)? {
                return Err(other("permission_denied: 无权读取任务摘要"));
            }
        }
        let state = query::task_state(conn, &self.id)?;
        if self.revision != state.context_revision
            || self.input_revision != state.input_revision
            || self.through != activity_count(conn, &self.id)?
        {
            return Err(stale());
        }
        let rows = records(conn, &self.id)?;
        if self.fingerprint != fingerprint(&rows)? {
            return Err(stale());
        }
        Ok(rows)
    }
    pub(super) fn validate(&self, conn: &Connection) -> Result<()> {
        self.checked_rows(conn).map(|_| ())
    }
    pub(super) fn count(&self, conn: &Connection) -> Result<usize> {
        Ok(self.checked_rows(conn)?.len())
    }
    pub(super) fn page(
        &self,
        conn: &Connection,
        cursor: usize,
        limit: usize,
        search: Option<&str>,
    ) -> Result<Value> {
        let mut rows = self.checked_rows(conn)?;
        let total = rows.len();
        if cursor > total {
            return Err(other("游标超出输入范围"));
        }
        if cursor == 0 && search.is_none() {
            let previous = query::target_summary(conn, "task", &self.id, self.revision)?;
            rows[0]["item_identities"] = json!(previous
                .as_ref()
                .map(|s| s.identities())
                .unwrap_or_default());
            rows[0]["current_summary"] = if self.regenerate {
                Value::Null
            } else {
                json!(previous)
            };
        }
        let mut page = rows
            .into_iter()
            .enumerate()
            .skip(cursor)
            .filter(|(_, row)| {
                search.is_none_or(|s| row["type"] != "end" && row.to_string().contains(s))
            })
            .take(limit + 1)
            .map(|(index, row)| json!({"cursor":index,"record":row}))
            .collect::<Vec<_>>();
        let next = if page.len() > limit {
            page.pop().map(|next| next["cursor"].clone())
        } else {
            None
        };
        Ok(json!({"records":page,"next_cursor":next,"end":next.is_none(),"total_records":total}))
    }
    pub(super) fn revision(&self) -> i64 {
        self.revision
    }
}

pub(super) fn freshness(conn: &Connection, id: &str) -> Result<freshness::SummaryFreshness> {
    if crate::storage::get_workstream_conn(conn, id)?.is_none() {
        return Err(stale());
    }
    let state = query::task_state(conn, id)?;
    let pending_messages = (activity_count(conn, id)? - state.through_seq).max(0);
    let refreshed_at = conn
        .query_row(
            "SELECT refreshed_at FROM workstream_context_state WHERE workstream_id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let scope_changed = state.input_revision != state.consumed_input_revision;
    Ok(freshness::SummaryFreshness {
        refreshed_at,
        pending_messages: Some(pending_messages),
        scope_changed,
        pending: state.context_revision == 0 || scope_changed || pending_messages > 0,
        ..Default::default()
    })
}
pub(super) fn view(db: &Db, id: &str) -> Result<WorkstreamContextView> {
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    let state = get_workstream_context_state_conn(&tx, id)?;
    let freshness = freshness(&tx, id)?;
    let view = WorkstreamContextView {
        workstream_id: id.into(),
        summary: (!state.summary.is_empty()).then_some(state.summary),
        context_revision: state.context_revision,
        updated_at: state.updated_at,
        pending: freshness.pending,
        pending_messages: freshness.pending_messages.unwrap_or(0),
        processed_through_seq: state.processed_through_seq,
        freshness,
    };
    tx.commit()?;
    Ok(view)
}

impl Snapshot {
    pub(super) fn needs_update(&self, db: &Db) -> Result<bool> {
        Ok(self.regenerate || freshness(&db.read(), &self.id)?.pending)
    }

    pub(super) fn commit(
        &self,
        db: &Db,
        summary: &crate::domain::Summary,
        status: ContextUpdateStatus,
    ) -> Result<WorkstreamUpdateOutcome> {
        let revision = db.tx(|tx| {
            self.validate(tx)?;
            if let Some(session) = &self.session {
                if !task_space::can_manage_task_conn(tx, session, &self.id)? {
                    return Err(other("permission_denied: 仅当前负责会话可以保存任务摘要"));
                }
            }
            if !crate::storage::get_workstream_conn(tx, &self.id)?
                .is_some_and(|task| task.visibility == "normal")
            {
                return Err(other("invalid_state: 已归档任务只读"));
            }
            commit_workstream_summary_conn(tx, &self.id, summary, self.through)
        })?;
        let after = view(db, &self.id)?;
        Ok(WorkstreamUpdateOutcome {
            workstream_id: self.id.clone(),
            status,
            context_revision: revision,
            processed_through_seq: self.through,
            remaining_pending: after.pending_messages,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::tests::{project_fixture, submit_result, ServiceFixture};
    use crate::workspace::workstream::{create_workstream, set_workstream_projects};
    use std::path::Path;

    fn summary(title: &str) -> Value {
        json!({"summary":{"items":[{"title":title,"description":"","details":[]}]}})
    }

    #[test]
    fn task_extraction_consumes_only_shared_state_and_preserves_previous_summary_on_conflict() {
        let f = ServiceFixture::new();
        let db = f.db();
        let id = create_workstream(db, "当前目标", "范围与验收", &[])
            .unwrap()
            .id;
        create_workstream(db, "其他任务", "其他任务的私有背景", &[]).unwrap();
        let mut run = |_: &CliExtractor, _: &str, dir: &Path| {
            let rows = tools::read_input(&dir.join(format!("task-{id}.jsonl")));
            assert_eq!(rows[0]["type"], "task");
            assert_eq!(rows[0]["title"], "当前目标");
            assert_eq!(rows[1]["marker"], "END_OF_TASK_INPUT");
            assert!(!json!(rows).to_string().contains("其他任务"));
            submit_result(dir, "task", &id, summary("保留结论"), false).unwrap();
            Ok(())
        };
        let out = extract_task(db, &id, Some(&f.home()), false, &mut run).unwrap();
        assert_eq!(out.processed_through_seq, 1);
        assert_eq!(out.remaining_pending, 0);
        let filter = items::SummaryFilter {
            kind: Some("task".into()),
            project: None,
            scope: "all".into(),
        };
        let allowed = json!({"task":[id]}).to_string();
        let scoped =
            |scope: &str| items::search_page(&db.read(), "保留结论", scope, &filter, 0, 8).unwrap();
        assert_eq!(scoped(&allowed)[0].id, id);
        assert!(scoped(r#"{"task":[]}"#).is_empty());
        let mut never = |_: &CliExtractor, _: &str, _: &Path| panic!("无新内容时不应调用模型");
        assert_eq!(
            extract_task(db, &id, Some(&f.home()), false, &mut never)
                .unwrap()
                .status,
            ContextUpdateStatus::NoChange
        );
        let record = || {
            db.tx(|tx| {
                crate::workspace::task_flow::record(
                    tx,
                    &id,
                    None,
                    None,
                    "task_update",
                    &json!({"note":"不可导出的内部数据"}),
                )?;
                Ok(())
            })
            .unwrap()
        };
        record();
        let mut run = |_: &CliExtractor, _: &str, dir: &Path| {
            let rows = tools::read_input(&dir.join(format!("task-{id}.jsonl")));
            assert_eq!(rows[0]["current_summary"]["items"][0]["title"], "保留结论");
            assert!(!json!(rows).to_string().contains("内部数据"));
            record();
            assert_eq!(
                submit_result(dir, "task", &id, summary("旧快照"), false)
                    .unwrap_err()
                    .code,
                "stale_result"
            );
            Ok(())
        };
        assert!(extract_task(db, &id, Some(&f.home()), false, &mut run).is_err());
        let previous = view(db, &id).unwrap();
        assert_eq!(previous.processed_through_seq, 1);
        assert_eq!(previous.pending_messages, 2);
        assert_eq!(previous.summary.unwrap().items[0].title, "保留结论");
        let mut regenerate = |_: &CliExtractor, _: &str, dir: &Path| {
            let rows = tools::read_input(&dir.join(format!("task-{id}.jsonl")));
            assert!(rows[0]["current_summary"].is_null());
            submit_result(dir, "task", &id, summary("重建成功"), false).unwrap();
            Ok(())
        };
        assert_eq!(
            extract_task(db, &id, Some(&f.home()), true, &mut regenerate)
                .unwrap()
                .processed_through_seq,
            3
        );
    }

    #[test]
    fn related_project_reads_shared_items_but_cannot_save_or_continue_after_unlink() {
        let f = ServiceFixture::new();
        let db = f.db();
        let caller = f.add_session(1, 20);
        let other = f.add_session(1, 20);
        let (p, _) = project_fixture(&f, "project-p", &[&caller]);
        let (q, _) = project_fixture(&f, "project-q", &[&other]);
        let task = create_workstream(db, "共享目标", "范围", &[p.id, q.id.clone()])
            .unwrap()
            .id;
        db.write()
            .execute(
                "INSERT INTO task_items(id,task_id,title,status,blocker,created_at,updated_at)
            VALUES('i',?1,'验收事项','blocked','硬件缺失',?2,?2)",
                rusqlite::params![task, crate::storage::now()],
            )
            .unwrap();
        let mut snapshot = Snapshot::read(&db.read(), &task, false).unwrap();
        snapshot.authorize_session(&db.read(), &caller).unwrap();
        let read = || snapshot.page(&db.read(), 0, 5, Some("硬件缺失"));
        let page = read().unwrap();
        assert_eq!(page["records"][0]["record"]["type"], "item");
        assert_eq!(page["records"][0]["record"]["status"], "blocked");
        assert_eq!(page["records"][0]["cursor"], 1);
        assert!(snapshot
            .commit(
                db,
                &crate::domain::Summary::single("无权改写"),
                ContextUpdateStatus::Updated
            )
            .is_err());
        assert!(view(db, &task).unwrap().summary.is_none());
        set_workstream_projects(db, &task, &[q.id]).unwrap();
        assert!(!snapshot.readable_by(&db.read(), &caller).unwrap());
        assert!(read().is_err());
        assert!(snapshot.readable_by(&db.read(), &other).unwrap());
    }

    #[test]
    fn task_extractor_and_mail_search_keep_private_dispatch_data_out_of_shared_results() {
        let f = ServiceFixture::new();
        let db = f.db();
        let target = f.add_session(1, 10);
        let id = create_workstream(db, "任务", "范围", &[]).unwrap().id;
        let mail = db.mailbox_send(&target, None, "指令原文").unwrap();
        db.write()
            .execute(
                "INSERT INTO task_items(id,task_id,title,created_at,updated_at)
            VALUES('i',?1,'投递测试',?2,?2)",
                rusqlite::params![id, crate::storage::now()],
            )
            .unwrap();
        db.write().execute("INSERT INTO dispatches(id,task_id,item_id,round,workspace_id,sender_session_id,target_session_id,
            project_id,task_version,native_id,tool,path_id,instruction,message_id,proof,created_at,updated_at)
            VALUES('d',?1,'i',1,'local','sender',?2,'p',1,'native','codex','path','指令原文',?3,'投递凭证',?4,?4)",
            rusqlite::params![id,target,mail.id,crate::storage::now()]).unwrap();
        let search = || {
            crate::search::messages::mailbox(db, &target, "指令原文")
                .unwrap()
                .items
        };
        assert!(search().is_empty());
        let snapshot = Snapshot::read(&db.read(), &id, false).unwrap();
        let page = snapshot.page(&db.read(), 2, 1, None).unwrap();
        assert_eq!(page["records"][0]["record"]["delivery"], "queued");
        assert_eq!(page["next_cursor"], 3);
        for s in ["指令原文", "投递凭证", &mail.id] {
            assert!(!page.to_string().contains(s));
        }
        db.write()
            .execute(
                "UPDATE dispatches SET delivery='delivered' WHERE id='d'",
                [],
            )
            .unwrap();
        assert!(snapshot.validate(&db.read()).is_err());
        assert_eq!(search()[0].id, mail.id);
    }
}
