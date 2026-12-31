use super::super::{
    dispatch,
    item_worktrees::{
        tests::{git_at, setup},
        SERIAL,
    },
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
    assert!(read(&db, "t")["cleanup_issue"].is_null());
    assert!(db.mailbox_unread_ids("s").unwrap().is_empty());
    assert!(tick(&db, &registry).unwrap());
    assert_eq!(
        read(&db, "t")["development"][0]["cleanup_status"],
        "residual"
    );
    assert!(!tick(&db, &registry).unwrap());
    let alerts = crate::mailbox::receive::batch(&db, "s", "cleanup").unwrap();
    assert_eq!(alerts["items"].as_array().unwrap().len(), 1, "{alerts}");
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
        let hint = page["hint"].as_str().unwrap();
        assert!(hint.contains(if isolated {
            "只暂存"
        } else {
            "负责人统一暂存"
        }));
        let here = &page["items"][0]["worktree"];
        assert_eq!(here["path"] == tree["path"], !isolated, "{page}");
        let current = Path::new(here["path"].as_str().unwrap());
        if isolated {
            std::fs::write(current.join("result"), "new").unwrap();
            git_at(current, &["add", "result"]);
        } else {
            std::fs::write(current.join("shared"), "draft").unwrap();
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
            verdict["target_head"] = json!("0".repeat(40));
            assert!(task_space::write(&db, Some("s"), "task_review", &verdict, &new_id()).is_err());
            assert!(!path.join("result").exists());
            assert_eq!(git::inspect(current).unwrap().0, child["head"]);
            // No explicit merge or revision arguments are needed on the managed route.
            verdict = json!({"task_id":"t","item_id":item,"reply_id":reply.id,"approved":true});
        }
        let rid = new_id();
        let accept = || task_space::write(&db, Some("s"), "task_review", &verdict, &rid).unwrap();
        let accepted = accept();
        assert_eq!(accepted, accept());
        if isolated {
            assert!(accepted["committed_head"].is_string(), "{accepted}");
            assert_eq!(accepted["committed_head"], accepted["merged_commit"]);
        } else {
            assert!(git::dirty(current).unwrap());
            assert_eq!(git::inspect(current).unwrap().0, tree["head"]);
            std::fs::remove_file(current.join("shared")).unwrap();
        }
    }
    assert!(path.join("result").exists());
    assert!(!repo.join("result").exists());
}

#[test]
fn delivery_commits_only_reviewed_changes_before_closing_and_stays_quiet_until_merged() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    let registry = TerminalRegistry::new(None);
    let task = write(
        &db,
        "task_update",
        json!({"task_id":"t","version":1,"development":true}),
    );
    let dev = &task["development"][0];
    let path = Path::new(dev["path"].as_str().unwrap());
    let base = git::inspect(&repo).unwrap().0;
    let args = json!({"task_id":"t","version":task["version"],"conclusion":"verified"});
    let id = new_id();
    let deliver = || task_space::write(&db, Some("s"), "task_close", &args, &id);
    std::fs::write(path.join("feature"), "one").unwrap();
    git_at(path, &["add", "feature"]);
    assert!(deliver().is_err(), "unfinished items");
    assert_eq!(git::inspect(path).unwrap().0, base);
    for item in ["i", "j"] {
        write(
            &db,
            "item_update",
            json!({"task_id":"t","item_id":item,"status":"completed","revision":1}),
        );
    }
    std::fs::write(path.join("draft"), "private").unwrap();
    assert!(deliver().unwrap_err().to_string().contains("未跟踪"));
    assert_eq!(read(&db, "t")["status"], "active");
    assert!(!tick(&db, &registry).unwrap());
    assert_eq!(std::fs::read(path.join("draft")).unwrap(), b"private");
    std::fs::remove_file(path.join("draft")).unwrap();
    std::fs::write(path.join("feature"), "two").unwrap();
    assert!(deliver().is_err(), "partially staged");
    assert_eq!(git::inspect(path).unwrap().0, base);
    git_at(path, &["add", "feature"]);
    let done = deliver().unwrap();
    assert_eq!(done, deliver().unwrap());
    let head = git::inspect(path).unwrap().0;
    assert_ne!(head, base);
    assert_eq!(done["commits"][0]["head"], head);
    assert!(!git::dirty(path).unwrap());
    assert_eq!(git::inspect(&repo).unwrap().0, base);
    assert!(!tick(&db, &registry).unwrap());
    assert!(read(&db, "t")["cleanup_issue"].is_null());
    assert!(
        crate::mailbox::receive::batch(&db, "s", "pending").unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let follow = |who: &str| {
        task_space::read(&db, Some(who), "task_list", &json!({"scope":"leading"})).unwrap()["items"]
            .clone()
    };
    let pending = follow("s");
    assert_eq!(pending.as_array().unwrap().len(), 1);
    assert_eq!(pending[0]["id"], "t");
    assert_eq!(pending[0]["status"], "completed");
    assert_eq!(pending[0]["pending_merge"], true);
    assert!(pending[0].get("development").is_none());
    assert!(pending[0].get("path").is_none());
    assert!(!pending.to_string().contains(&dev["path"].to_string()));
    assert_eq!(follow("s2"), json!([]));
    std::fs::write(path.join("scratch"), "not part of the delivery").unwrap();
    assert!(!tick(&db, &registry).unwrap());
    assert!(read(&db, "t")["cleanup_issue"].is_null());
    std::fs::remove_file(path.join("scratch")).unwrap();
    // A late edit or a legacy close without a commit needs delivery, not cleanup.
    std::fs::write(path.join("feature"), "later").unwrap();
    assert!(tick(&db, &registry).unwrap());
    let note = crate::mailbox::receive::batch(&db, "s", "late").unwrap();
    let body = note["items"][0]["body"].as_str().unwrap();
    assert!(body.contains("交付不完整") && !body.contains("清理受阻"));
    assert_eq!(read(&db, "t")["delivery_incomplete"], true);
    assert_eq!(follow("s")[0]["delivery_incomplete"], true);
    assert!(!tick(&db, &registry).unwrap());
    std::fs::write(path.join("feature"), "two").unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert!(read(&db, "t")["cleanup_issue"].is_null());
    // Resolving the late edit still leaves the delivered commit to merge.
    let restored = follow("s");
    assert!(restored[0]["delivery_incomplete"].is_null());
    assert_eq!(restored[0]["pending_merge"], true);
    git_at(
        &repo,
        &["merge", "--ff-only", dev["branch"].as_str().unwrap()],
    );
    assert_eq!(git::inspect(&repo).unwrap().0, head);
    // A Git merge alone must suffice, even before the next cleanup tick.
    assert_eq!(follow("s"), json!([]));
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
    let retry_preparation = || {
        db.tx(|c| retry(c, &get(c, "t", "p")?.unwrap())).unwrap();
        assert!(prepare_pending(&db, None).unwrap());
    };
    retry_preparation();
    let pending = db.mailbox_unread_ids("s").unwrap();
    assert_eq!(pending.len(), 1);
    std::fs::remove_file(destination.join("keep")).unwrap();
    std::fs::remove_dir(&destination).unwrap();
    retry_preparation();
    assert_eq!(read(&db, "t")["development"][0]["state"], "ready");
    assert!(!crate::terminal::notifications::allows_cold_wake(
        &db, None, "s", &pending
    ));
    assert_eq!(
        alert,
        crate::mailbox::receive::batch(&db, "s", "alert").unwrap()
    );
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
    let pending = db.mailbox_unread_ids("s").unwrap();
    assert_eq!(pending.len(), 1);
    std::fs::write(path.join("result"), "new").unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert!(!path.exists());
    assert!(!crate::terminal::notifications::allows_cold_wake(
        &db, None, "s", &pending
    ));
    assert!(
        crate::mailbox::receive::batch(&db, "s", "after-cleanup").unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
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

fn ready_to_collect(db: &Db, via_app: bool) -> Value {
    let work = write(
        db,
        "task_update",
        json!({"task_id":"t","version":1,"development":true}),
    );
    commit(Path::new(work["development"][0]["path"].as_str().unwrap()));
    close(db, "t");
    let t = read(db, "t");
    let row = &t["development"][0];
    if via_app {
        write(
            db,
            "task_merge",
            json!({"task_id":"t","version":t["version"],"head":row["head"],"target_head":row["target_head"]}),
        );
    }
    row.clone()
}

#[test]
fn externally_removed_is_not_a_merge_without_this_rounds_receipt() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for verified in [true, false] {
        let (_dir, db, repo) = setup();
        let registry = TerminalRegistry::new(None);
        let row = ready_to_collect(&db, verified);
        let path = row["path"].as_str().unwrap();
        let branch = row["branch"].as_str().unwrap();
        git_at(&repo, &["worktree", "remove", path]);
        assert!(tick(&db, &registry).unwrap());
        assert_eq!(
            read(&db, "t")["development"][0]["cleanup_status"],
            "blocked"
        );
        assert!(git::branch_tip(&repo, branch).is_ok());
        git_at(&repo, &["branch", "-D", branch]);
        assert!(tick(&db, &registry).unwrap());
        assert!(!tick(&db, &registry).unwrap());
        let t = read(&db, "t");
        let released = &t["development"][0];
        assert_eq!(released["external_removed"], true, "{released}");
        assert_eq!(
            released["state"],
            if verified { "merged" } else { "removed" }
        );
        if verified {
            assert_eq!(released["merged_head"], row["head"]);
        }
        assert!(released["root_id"].is_null() && t["cleanup_issue"].is_null());
        assert!(!Path::new(path).exists());
        let next = write(
            &db,
            "task_update",
            json!({"task_id":"t","version":t["version"],"status":"active"}),
        );
        assert_ne!(next["development"][0]["branch"], branch);
        assert!(next["development"][0]["merged_head"].is_null());
    }
}

#[test]
fn a_later_tip_invalidates_the_previous_merge_receipt() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    let registry = TerminalRegistry::new(None);
    let row = ready_to_collect(&db, true);
    let path = row["path"].as_str().unwrap();
    let branch = row["branch"].as_str().unwrap();
    git_at(
        Path::new(path),
        &["commit", "--allow-empty", "-m", "another change"],
    );
    git_at(&repo, &["worktree", "remove", path]);
    assert!(tick(&db, &registry).unwrap());
    git_at(&repo, &["branch", "-D", branch]);
    assert!(tick(&db, &registry).unwrap());
    let t = read(&db, "t");
    assert_eq!(t["development"][0]["state"], "removed");
    assert!(t["development"][0]["merged_head"].is_null());
}

#[test]
fn cleanup_survives_read_review_and_overview_limit_and_renotifies_transitions() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    let registry = TerminalRegistry::new(None);
    let row = ready_to_collect(&db, true);
    let path = Path::new(row["path"].as_str().unwrap());
    std::fs::write(path.join("scratch"), "preserve").unwrap();
    for _ in 0..6 {
        let new = write(
            &db,
            "task_create",
            json!({"title":"later","project_ids":["p"],"items":[{"title":"later"}]}),
        );
        close(&db, new["id"].as_str().unwrap());
    }
    let notice = |id| {
        crate::mailbox::receive::batch(&db, "s", id).unwrap()["items"]
            .as_array()
            .unwrap()
            .len()
    };
    assert!(tick(&db, &registry).unwrap());
    assert_eq!(notice("transient"), 0);
    assert!(tick(&db, &registry).unwrap());
    assert_eq!(notice("first"), 1);
    assert!(!tick(&db, &registry).unwrap());
    assert_eq!(notice("quiet"), 0);
    db.write()
        .execute(
            "UPDATE workstreams SET reviewed_through=change_seq WHERE id='t'",
            [],
        )
        .unwrap();
    let pending = || {
        task_space::read(
            &db,
            Some("s"),
            "task_list",
            &json!({"mine":true,"pending_changes":true}),
        )
        .unwrap()
    };
    let overview =
        || task_space::read(&db, None, "task_list", &json!({"scope":"overview"})).unwrap();
    let has = |p: Value| {
        p["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "t" && t["cleanup_issue"].is_string())
    };
    assert!(has(overview()) && has(pending()));
    assert!(read(&db, "t")["hint"].as_str().unwrap().contains("清理"));
    std::fs::write(path.join("result"), "changed").unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert_eq!(notice("changed"), 1);
    std::fs::write(path.join("result"), "new").unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert_eq!(notice("recheck"), 0);
    assert!(tick(&db, &registry).unwrap());
    assert_eq!(notice("back"), 1);
    assert_eq!(std::fs::read(path.join("scratch")).unwrap(), b"preserve");
    std::fs::remove_file(path.join("scratch")).unwrap();
    git_at(path, &["commit", "--allow-empty", "-m", "followup"]);
    assert!(tick(&db, &registry).unwrap());
    assert!(!has(overview()) && !has(pending()));
    let r = read(&db, "t");
    assert_eq!(r["development"][0]["state"], "pending_merge");
    assert!(r["development"][0]["cleanup_status"].is_null());
    git_at(
        &repo,
        &["merge", "--ff-only", row["branch"].as_str().unwrap()],
    );
    assert!(tick(&db, &registry).unwrap());
    assert!(!path.exists());
    assert_eq!(notice("done"), 0);
}

#[test]
fn stale_registration_and_recreated_checkout_do_not_authorize_deletion() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, repo) = setup();
    let registry = TerminalRegistry::new(None);
    let row = ready_to_collect(&db, true);
    let path = Path::new(row["path"].as_str().unwrap());
    let moved = repo.parent().unwrap().join("old");
    std::fs::rename(path, &moved).unwrap();
    assert!(tick(&db, &registry).unwrap());
    assert_eq!(
        read(&db, "t")["development"][0]["cleanup_status"],
        "blocked"
    );
    git_at(&repo, &["worktree", "prune", "--expire=now"]);
    git_at(
        &repo,
        &[
            "worktree",
            "add",
            path.to_str().unwrap(),
            row["branch"].as_str().unwrap(),
        ],
    );
    tick(&db, &registry).unwrap();
    assert!(path.exists() && moved.exists());
    assert_eq!(
        read(&db, "t")["development"][0]["cleanup_status"],
        "blocked"
    );
}

#[test]
fn transient_occupation_is_quiet_and_a_persistent_one_escalates_once() {
    let (_dir, db, _repo) = setup();
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let row = ready_to_collect(&db, true);
    let root = row["root_id"].as_str().unwrap();
    let observe = |reason| db.tx(|c| incidents::task_reason(c, root, reason)).unwrap();
    let pending = || {
        !incidents::pending(&db.read(), Some("s"))
            .unwrap()
            .is_empty()
    };
    let count = |key| {
        crate::mailbox::receive::batch(&db, "s", key).unwrap()["items"]
            .as_array()
            .unwrap()
            .len()
    };
    observe(Some(git::IN_USE));
    assert!(!pending());
    observe(None);
    assert_eq!(count("short"), 0);
    observe(Some(git::IN_USE));
    observe(Some(git::IN_USE));
    assert!(pending());
    let read = db.mailbox_unread_ids("s").unwrap().pop().unwrap();
    assert_eq!(count("long"), 1);
    observe(Some(git::IN_USE));
    assert_eq!(count("again"), 0);
    observe(None);
    assert!(!pending());
    assert!(db.mailbox_read("s", &read).unwrap().read_at.is_some());
    observe(Some(git::IN_USE));
    observe(Some(git::IN_USE));
    let stale = db.mailbox_unread_ids("s").unwrap();
    assert_eq!(stale.len(), 1);
    observe(Some(git::DIRTY));
    let current = db.mailbox_unread_ids("s").unwrap();
    assert_eq!(current.len(), 1);
    assert_ne!(current, stale);
    observe(None);
    assert_eq!(count("resolved"), 0);
}
