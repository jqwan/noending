//! Observable task membership, tracking and project lifecycle contracts.
mod support;
use noending::storage::{
    workspace::{insert_workspace_path_conn, reassign_workspace_path_project_conn},
    workstream_projects as relations,
};
use noending::{
    domain::AgentTool,
    storage::{new_id, Db},
    workspace::{project, workstream},
};
use noending_lib as noending;
struct Fixture {
    db: Option<Db>,
    root: std::path::PathBuf,
    sid: String,
    path: String,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ne-tracking-{}", new_id()));
        let db = Db::open(&root.join("db.sqlite")).unwrap();
        db.upsert_project(&support::project("a".into(), "A"))
            .unwrap();
        let mut b = support::project("b".into(), "B");
        b.name_customized = true;
        db.upsert_project(&b).unwrap();
        let path =
            insert_workspace_path_conn(&db.write(), &root.join("work").to_string_lossy(), "a")
                .unwrap();
        let (sid, _) = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "native",
                Some("Discussion"),
                Some("/work"),
                Some(&path),
                None,
                None,
                None,
            )
            .unwrap();
        Self {
            db: Some(db),
            root,
            sid,
            path,
        }
    }
    fn db(&self) -> &Db {
        self.db.as_ref().unwrap()
    }
    fn task(&self, title: &str, projects: &[&str]) -> String {
        workstream::create_workstream(
            self.db(),
            title,
            "Goal",
            &projects.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .unwrap()
        .id
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.db.take());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[test]
fn associated_projects_are_newest_first_without_changing_membership() {
    let f = Fixture::new();
    let task = f.task("Project order", &["a", "b"]);
    let mut a = f.db().get_project("a").unwrap().unwrap();
    let mut b = f.db().get_project("b").unwrap().unwrap();
    a.updated_at = "2026-10-01T00:00:00Z".into();
    b.updated_at = "2026-10-29T00:00:00Z".into();
    f.db().upsert_project(&a).unwrap();
    f.db().upsert_project(&b).unwrap();
    let ordered = workstream::projects_for_workstream(f.db(), &task).unwrap();
    assert_eq!(
        ordered.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["b", "a"]
    );
    assert_eq!(
        relations::project_ids_for_workstream(&f.db().read(), &task).unwrap(),
        ["a", "b"]
    );
}

#[test]
fn directory_reassignment_moves_session_and_preserves_explicit_task_projects() {
    let f = Fixture::new();
    let task = f.task("Keep scope", &["a"]);
    reassign_workspace_path_project_conn(&f.db().write(), &f.path, "b").unwrap();
    assert_eq!(
        f.db()
            .get_session(&f.sid)
            .unwrap()
            .unwrap()
            .project_id
            .as_deref(),
        Some("b")
    );
    assert_eq!(
        relations::project_ids_for_workstream(&f.db().read(), &task).unwrap(),
        vec!["a"]
    );
}
#[test]
fn followup_uses_public_id_across_archive_and_project_changes_until_agent_removal() {
    let f = Fixture::new();
    let agent_id = uuid::Uuid::new_v4();
    f.db()
        .write()
        .execute(
            "INSERT INTO project_agents(project_id,workspace_path_id,agent_id) VALUES('a',?1,?2)",
            [&f.path, &agent_id.to_string()],
        )
        .unwrap();
    let task = f.task("Check results", &[]);
    let edit = f.db().get_workstream(&task).unwrap().unwrap();
    workstream::update_with_associations(f.db(), &edit, None, &[agent_id], &[]).unwrap();
    let stored: String = f
        .db()
        .read()
        .query_row(
            "SELECT agent_id FROM workstream_agents WHERE workstream_id=?1",
            [&task],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, agent_id.to_string());
    reassign_workspace_path_project_conn(&f.db().write(), &f.path, "b").unwrap();
    let conn = f.db().write();
    let new_path = insert_workspace_path_conn(
        &conn,
        &f.root
            .join("moved")
            .join(agent_id.to_string())
            .to_string_lossy(),
        "b",
    )
    .unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE project_agents SET workspace_path_id=?1 WHERE agent_id=?2",
            [&new_path, &agent_id.to_string()]
        )
        .unwrap(),
        1
    );
    assert_eq!(
        relations::workstreams_for_agent(&conn, agent_id).unwrap()[0].id,
        task
    );
    assert!(relations::project_ids_for_workstream(&conn, &task)
        .unwrap()
        .is_empty());
    conn.execute("DELETE FROM project_agents WHERE project_id='b'", [])
        .unwrap();
    assert!(relations::workstreams_for_agent(&conn, agent_id)
        .unwrap()
        .is_empty());
    drop(conn);
    assert!(f.db().get_workstream(&task).unwrap().is_some());
}

#[test]
fn task_project_edits_are_atomic() {
    let f = Fixture::new();
    let task = f.task("Scope", &["a", "a"]);
    let mut edit = f.db().get_workstream(&task).unwrap().unwrap();
    edit.title = "Edited".into();
    assert!(workstream::update_with_associations(
        f.db(),
        &edit,
        Some(&["b".into()]),
        &[uuid::Uuid::new_v4()],
        &[]
    )
    .is_err());
    assert_eq!(
        f.db().get_workstream(&task).unwrap().unwrap().title,
        "Scope"
    );
    assert_eq!(
        relations::project_ids_for_workstream(&f.db().read(), &task).unwrap(),
        vec!["a"]
    );
    assert!(
        workstream::set_workstream_projects(f.db(), &task, &["b".into(), "missing".into()])
            .is_err()
    );
    assert_eq!(
        relations::project_ids_for_workstream(&f.db().read(), &task).unwrap(),
        vec!["a"]
    );
    assert!(workstream::create_workstream(f.db(), "Failed", "", &["missing".into()]).is_err());
    assert_eq!(f.db().list_workstreams(None).unwrap().len(), 1);
}
#[test]
fn archived_task_deletion_preserves_other_tasks_and_sessions() {
    let f = Fixture::new();
    let a = f.task("One", &["a"]);
    let b = f.task("Two", &["a"]);
    assert!(workstream::delete_workstream_permanently(f.db(), &a).is_err());
    workstream::archive_workstream(f.db(), &a).unwrap();
    workstream::delete_workstream_permanently(f.db(), &a).unwrap();
    assert!(f.db().get_workstream(&b).unwrap().is_some());
    assert!(f.db().get_session(&f.sid).unwrap().is_some());
    assert!(f.db().get_workspace_path(&f.path).unwrap().is_some());
}
#[test]
fn project_merge_folds_task_links_and_keeps_surviving_summary() {
    let f = Fixture::new();
    let task = f.task("Shared", &["a", "b"]);
    f.db()
        .tx(|tx| {
            noending::storage::project_context_repo::commit(
                tx,
                "a",
                "old",
                &noending_lib::domain::Summary::single("A summary"),
                &[],
            )?;
            noending::storage::project_context_repo::commit(
                tx,
                "b",
                "old",
                &noending_lib::domain::Summary::single("B summary"),
                &[],
            )?;
            Ok(())
        })
        .unwrap();
    let revision_before =
        noending::storage::get_workstream_context_state_conn(&f.db().read(), &task)
            .unwrap()
            .input_revision;
    let expected_summary = noending::storage::project_context_repo::state(&f.db().read(), "b")
        .unwrap()
        .summary;
    let merged = project::merge_projects(f.db(), "a", "b").unwrap();
    assert_eq!(merged.survivor, "b");
    assert!(
        noending::storage::get_workstream_context_state_conn(&f.db().read(), &task)
            .unwrap()
            .input_revision
            > revision_before
    );
    assert_eq!(
        relations::project_ids_for_workstream(&f.db().read(), &task).unwrap(),
        vec!["b"]
    );
    assert_eq!(
        noending::storage::project_context_repo::state(&f.db().read(), "b")
            .unwrap()
            .summary,
        expected_summary
    );
    assert_eq!(
        f.db()
            .get_session(&f.sid)
            .unwrap()
            .unwrap()
            .project_id
            .as_deref(),
        Some("b")
    );
}
#[test]
fn project_merge_adopts_a_summary_only_when_b_has_none() {
    let f = Fixture::new();
    f.db()
        .tx(|tx| {
            noending::storage::project_context_repo::commit(
                tx,
                "a",
                "old",
                &noending_lib::domain::Summary::single("A summary"),
                &[],
            )
        })
        .unwrap();
    let expected_summary = noending::storage::project_context_repo::state(&f.db().read(), "a")
        .unwrap()
        .summary;
    project::merge_projects(f.db(), "a", "b").unwrap();
    assert_eq!(
        noending::storage::project_context_repo::state(&f.db().read(), "b")
            .unwrap()
            .summary,
        expected_summary
    );
    assert!(
        noending::context::project_context_view(f.db(), "b")
            .unwrap()
            .pending
    );
}

#[test]
fn archive_restore_and_stale_object_edits_preserve_task_memberships_and_summary() {
    let f = Fixture::new();
    let task = f.task("Lifecycle", &["a"]);
    let expected_summary = noending_lib::domain::Summary::single("Retained summary");
    f.db()
        .write()
        .execute(
            "UPDATE workstream_context_state SET summary=?2 WHERE workstream_id=?1",
            rusqlite::params![&task, &expected_summary],
        )
        .unwrap();
    let stale = f.db().get_workstream(&task).unwrap().unwrap();
    workstream::archive_workstream(f.db(), &task).unwrap();
    workstream::archive_workstream(f.db(), &task).unwrap();
    assert!(workstream::update_with_associations(f.db(), &stale, None, &[], &[]).is_err());
    let restored = workstream::restore_workstream(f.db(), &task).unwrap();
    assert_eq!(restored.visibility, "normal");
    assert_eq!(
        relations::project_ids_for_workstream(&f.db().read(), &task).unwrap(),
        vec!["a"]
    );
    assert_eq!(
        noending::storage::get_workstream_context_state_conn(&f.db().read(), &task)
            .unwrap()
            .summary,
        expected_summary
    );
    assert!(workstream::create_workstream(f.db(), " ", "", &[]).is_err());
}
