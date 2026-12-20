mod support;
struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        let p =
            std::env::temp_dir().join(format!("ne-task-items-{}", noending_lib::storage::new_id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
use noending_lib::{
    domain::Workstream,
    storage::{new_id, Db},
    workspace::task_items::{self, CreateItem},
};

fn task(db: &Db, title: &str) -> Workstream {
    let task = Workstream {
        id: new_id(),
        title: title.into(),
        description: "goal".into(),
        visibility: "normal".into(),
        created_at: "2026-10-25T00:00:00Z".into(),
        updated_at: "2026-10-25T00:00:00Z".into(),
    };
    db.upsert_workstream(&task).unwrap();
    task
}
fn create(db: &Db, task: &str) -> task_items::TaskItem {
    task_items::create(
        db,
        task,
        CreateItem {
            title: " 实现并验证 ".into(),
            description: Some("验收目标".into()),
        },
    )
    .unwrap()
}
#[test]
fn permanent_task_deletion_removes_its_work_items_but_not_other_tasks() {
    let dir = TempDir::new();
    let db = Db::open(&dir.path().join("db")).unwrap();
    let a = task(&db, "a");
    let b = task(&db, "b");
    let first = create(&db, &a.id);
    let second = create(&db, &b.id);
    noending_lib::workspace::workstream::archive_workstream(&db, &a.id).unwrap();
    assert_eq!(task_items::list(&db, &a.id).unwrap(), vec![first]);
    noending_lib::workspace::workstream::delete_workstream_permanently(&db, &a.id).unwrap();
    assert!(task_items::list(&db, &a.id).is_err());
    assert_eq!(task_items::list(&db, &b.id).unwrap(), vec![second]);
    drop(db);
}
