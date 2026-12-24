use noending_lib::{storage::Db, workspace::workstream};

#[test]
fn permanent_task_deletion_removes_its_work_items_but_not_other_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("db")).unwrap();
    db.write()
        .execute(
            "INSERT INTO projects(id,name,created_at,updated_at) VALUES('p','Project','1','1')",
            [],
        )
        .unwrap();
    let create = |name| {
        let task = workstream::create_workstream(&db, name, "", &["p".into()]).unwrap();
        db.write().execute(
            "INSERT INTO task_items(id,task_id,title,created_at,updated_at) VALUES(?1,?2,?1,?3,?3)",
            rusqlite::params![name,task.id,task.created_at],
        ).unwrap();
        task.id
    };
    let a = create("a");
    let b = create("b");
    let items = |task: &str| {
        db.read()
            .query_row(
                "SELECT count(*) FROM task_items WHERE task_id=?",
                [task],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    workstream::archive_workstream(&db, &a).unwrap();
    assert_eq!(items(&a), 1);
    workstream::delete_workstream_permanently(&db, &a).unwrap();
    assert_eq!(items(&a), 0);
    assert_eq!(items(&b), 1);
}
