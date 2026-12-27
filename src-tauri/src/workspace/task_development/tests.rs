use super::super::{
    dispatch,
    item_worktrees::tests::{git_at, setup},
    task_space,
};
use super::*;

fn write(db: &Db, op: &str, a: Value) -> Value {
    task_space::write(db, Some("s"), op, &a, &new_id()).unwrap()
}
fn read(db: &Db, id: &str) -> Value {
    task_space::read(db, Some("s"), "task_get", &json!({"task_id":id})).unwrap()
}
fn close(db: &Db, id: &str) {
    let t = read(db, id);
    for i in t["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["status"] != "completed")
    {
        write(
            db,
            "item_update",
            json!({"task_id":id,"item_id":i["id"],"revision":i["revision"],"status":"completed"}),
        );
    }
    write(
        db,
        "task_close",
        json!({"task_id":id,"version":t["version"],"conclusion":"done"}),
    );
}
fn commit(p: &Path) {
    std::fs::write(p.join("result"), "new").unwrap();
    git_at(p, &["add", "result"]);
    git_at(p, &["commit", "-m", "work"]);
}
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[test]
fn reopen_share_merge_reclaim_and_restart() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    let registry = TerminalRegistry::new(None);
    let args = json!({"task_id":"t","version":1,"development":[{"project_id":"p","branch":"feature/shared"}]});
    let request = new_id();
    let configure = || task_space::write(&db, Some("s"), "task_update", &args, &request).unwrap();
    let a = configure();
    assert_eq!(a, configure());
    let tree = &a["development"][0];
    assert_eq!(tree["state"], "ready", "{tree}");
    let path = Path::new(tree["path"].as_str().unwrap());
    commit(path);
    close(&db, "t");
    assert!(!tick(&db, &registry).unwrap());
    let reopen = || {
        write(
            &db,
            "task_update",
            json!({"task_id":"t","version":read(&db,"t")["version"],"status":"active"}),
        )
    };
    assert_eq!(reopen()["development"][0]["root_id"], tree["root_id"]);
    let second = write(
        &db,
        "task_create",
        json!({"title":"shared","project_ids":["p"],"items":[{"title":"test"}],"development":[{"project_id":"p","reuse_task_id":"t"}]}),
    );
    assert_eq!(second["development"][0]["root_id"], tree["root_id"]);
    close(&db, "t");
    let t = read(&db, "t");
    let dev = &t["development"][0];
    assert_eq!(dev["state"], "pending_merge");
    let board = task_space::read(&db, None, "task_list", &json!({})).unwrap();
    let card = board["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "t")
        .unwrap();
    assert_eq!(card["development"][0]["state"], "pending_merge");
    assert_eq!(card["development"][0]["root_id"], tree["root_id"]);
    let request = json!({"task_id":"t","version":t["version"],"head":dev["head"],"target_head":dev["target_head"]});
    let merge = |s, a: &Value| task_space::write(&db, Some(s), "task_merge", a, &new_id());
    assert!(merge("s", &request).is_err());
    close(&db, second["id"].as_str().unwrap());
    assert!(merge("s2", &request).is_err());
    std::fs::write(path.join("scratch"), "keep").unwrap();
    assert!(merge("s", &request).is_err());
    std::fs::remove_file(path.join("scratch")).unwrap();
    // The registered project has since switched away from the task target.
    git_at(&repo, &["switch", "-c", "personal"]);
    std::fs::write(repo.join("draft"), "keep").unwrap();
    let result = merge("s", &request).unwrap();
    assert_eq!(result["merged_commit"], dev["head"]);
    assert!(result.get("cleanup_warning").is_none());
    assert_eq!(git::branch_tip(&repo, "main").unwrap(), dev["head"]);
    assert_eq!(git::inspect(&repo).unwrap().1, "personal");
    assert!(!repo.join("result").exists());
    assert_eq!(std::fs::read(repo.join("draft")).unwrap(), b"keep");
    std::fs::write(path.join("scratch"), "keep").unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert!(path.exists());
    assert_eq!(
        read(&db, "t")["development"][0]["cleanup_status"],
        "residual"
    );
    assert!(!tick(&db, &registry).unwrap());
    let alerts = crate::mailbox::receive::batch(&db, "s", "cleanup").unwrap();
    assert_eq!(alerts["items"].as_array().unwrap().len(), 2, "{alerts}");
    std::fs::remove_file(path.join("scratch")).unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert!(!path.exists());
    let new = reopen();
    assert_ne!(new["development"][0]["branch"], tree["branch"]);
    assert_eq!(new["development"][0]["head"], dev["head"]);
}

#[test]
fn default_inherits_isolated_review_merges_only_into_task() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    let registry = TerminalRegistry::new(None);
    let task = write(
        &db,
        "task_update",
        json!({"task_id":"t","version":1,"development":true}),
    );
    let tree = &task["development"][0];
    assert_eq!(tree["state"], "ready", "{tree}");
    let path = Path::new(tree["path"].as_str().unwrap());
    for (item, isolated) in [("i", false), ("j", true)] {
        let mut assignment = json!({"item_id":item,"session_id":"x","instruction":"开发"});
        if isolated {
            assignment["isolated"] = true.into();
        }
        let result = write(
            &db,
            "task_assign",
            json!({"task_id":"t","assignments":[assignment]}),
        );
        if isolated {
            assert!(items::tick(&db, &registry).unwrap(), "{result}");
        }
        let d = dispatch::next(&db)
            .unwrap()
            .unwrap_or_else(|| panic!("{result}"));
        dispatch::claim(&db, &d, false).unwrap();
        dispatch::finish(&db, &d.id, "delivered", "ack").unwrap();
        let page = crate::mailbox::receive::batch(&db, "x", &d.id).unwrap();
        let here = &page["items"][0]["worktree"];
        assert_eq!(here["path"] == tree["path"], !isolated, "{page}");
        if isolated {
            commit(Path::new(here["path"].as_str().unwrap()));
        }
        let reply = db
            .report_for_test("x", &d.message_id, "done", crate::mailbox::Feedback::Review)
            .unwrap();
        let mut verdict = json!({"task_id":"t","item_id":item,"reply_id":reply.id,"approved":true});
        if isolated {
            let t = read(&db, "t");
            let child = &t["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["id"] == item)
                .unwrap()["worktree"];
            verdict["merge"] = true.into();
            verdict["head"] = child["head"].clone();
            verdict["target_head"] = child["head"].clone();
            assert!(task_space::write(&db, Some("s"), "task_review", &verdict, &new_id()).is_err());
            assert!(!path.join("result").exists());
            verdict["target_head"] = child["target_head"].clone();
        }
        write(&db, "task_review", verdict);
    }
    assert!(path.join("result").exists());
    assert!(!repo.join("result").exists());
}

#[test]
fn a_borrowed_checkout_is_never_removed_or_used_after_a_branch_switch() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    let path = repo.parent().unwrap().join("user-checkout");
    git_at(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "personal",
            path.to_str().unwrap(),
            "main",
        ],
    );
    let root = paths::insert_workspace_path_conn(&db.write(), path.to_str().unwrap(), "p").unwrap();
    let task = write(
        &db,
        "task_update",
        json!({"task_id":"t","version":1,"development":[{"project_id":"p","root_id":root,"base":"main"}]}),
    );
    assert_eq!(task["development"][0]["owned"], false);
    git_at(&path, &["switch", "-c", "unrelated"]);
    let blocked = read(&db, "t");
    assert_eq!(blocked["development"][0]["state"], "blocked");
    assert!(blocked["development"][0]["path"].is_null());
    assert!(parent(&db.read(), "t", "p").is_err());
    git_at(&path, &["switch", "personal"]);
    commit(&path);
    close(&db, "t");
    git_at(&repo, &["merge", "--ff-only", "personal"]);
    let terminals = TerminalRegistry::new(None);
    assert!(!tick(&db, &terminals).unwrap());
    assert!(cleanup(&db, &terminals, "p", &root).is_err());
    assert!(path.join("result").is_file());
}

#[test]
fn interrupted_preparation_preserves_foreign_files_and_notifies_once() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    let config = json!({"development":[{"project_id":"p","branch":"feature/blocked"}]});
    db.tx(|c| configure_task(c, "t", "task_update", &config))
        .unwrap();
    let destination = git::task_path(&repo, "feature/blocked").unwrap();
    std::fs::create_dir_all(&destination).unwrap();
    std::fs::write(destination.join("keep"), "personal").unwrap();
    assert!(prepare_pending(&db, None).unwrap());
    assert!(!prepare_pending(&db, None).unwrap());
    let alert = crate::mailbox::receive::batch(&db, "s", "alert").unwrap();
    assert_eq!(alert["items"].as_array().unwrap().len(), 1);
    assert_eq!(alert["items"][0]["type"], "task_notice");
    assert_eq!(alert["items"][0]["refs"][0]["id"], "t");
    assert_eq!(read(&db, "t")["development"][0]["state"], "blocked");
    assert!(destination.join("keep").is_file());
    assert!(parent(&db.read(), "t", "p").is_err());
}

#[test]
fn finished_task_can_land_on_a_different_default_without_overwriting_the_original() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    git_at(&repo, &["switch", "-c", "topic"]);
    let registry = TerminalRegistry::new(None);
    let task = write(
        &db,
        "task_update",
        json!({"task_id":"t","version":1,"development":true}),
    );
    let dev = &task["development"][0];
    let path = Path::new(dev["path"].as_str().unwrap());
    let branch = dev["branch"].as_str().unwrap();
    commit(path);
    git_at(&repo, &["branch", "trunk", branch]);
    git_at(&repo, &["update-ref", "refs/remotes/origin/trunk", "trunk"]);
    git_at(
        &repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    assert!(!tick(&db, &registry).unwrap());
    assert!(path.exists());
    close(&db, "t");
    let task = read(&db, "t");
    assert_eq!(task["development"][0]["merged_into"], "trunk");
    assert_eq!(task["development"][0]["target"], "topic");
    assert_eq!(task["development"][0]["state"], "merged");
    std::fs::write(path.join("result"), "uncommitted").unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert_eq!(
        read(&db, "t")["development"][0]["cleanup_status"],
        "modified"
    );
    assert!(path.is_dir());
    std::fs::write(path.join("result"), "new").unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert!(!path.exists());
    assert_eq!(git::inspect(&repo).unwrap().1, "topic");
    assert!(!repo.join("result").exists());
    assert!(git::branch_tip(&repo, branch).is_err());
    let after = read(&db, "t");
    assert_eq!(after["development"][0]["state"], "merged");
    assert_eq!(after["development"][0]["target"], "trunk");
    let reopened = write(
        &db,
        "task_update",
        json!({"task_id":"t","version":after["version"],"status":"active"}),
    );
    assert!(
        Path::new(reopened["development"][0]["path"].as_str().unwrap())
            .join("result")
            .exists()
    );
}
