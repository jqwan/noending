use super::*;
use crate::workspace::task_space;
pub(in crate::workspace) fn git_at(path: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=unused",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub(in crate::workspace) fn setup() -> (tempfile::TempDir, Db, PathBuf) {
    let (dir, db, _) = dispatch::tests::fixture();
    let repo = dir.path().join("测试 项目");
    std::fs::create_dir(&repo).unwrap();
    let repo = super::super::resolver::physical_directory(repo.to_str().unwrap()).unwrap();
    let id = paths::insert_workspace_path_conn(&db.write(), &repo, "p").unwrap();
    db.write()
        .execute("UPDATE sessions SET workspace_path_id=? WHERE id='x'", [id])
        .unwrap();
    let p = PathBuf::from(repo);
    git_at(&p, &["init", "-b", "main"]);
    git_at(&p, &["config", "user.name", "Test"]);
    git_at(&p, &["config", "user.email", "test@example.invalid"]);
    git_at(&p, &["commit", "--allow-empty", "-m", "start"]);
    (dir, db, p)
}
fn assign(db: &Db) -> Value {
    task_space::write(db,Some("s"),"task_assign",&json!({"task_id":"t","assignments":[{"item_id":"i","session_id":"x","instruction":"开发","isolated":true}]}),&new_id()).unwrap()["assignments"][0].clone()
}

#[test]
fn rework_preserves_checkout_and_maintenance_retries_after_integration() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, db, p) = setup();
    let terminals = TerminalRegistry::new(None);
    git_at(&p, &["switch", "-c", "original"]);
    let first = assign(&db);
    assert_eq!(first["round"], 1, "{first}");
    let mut location = Value::Null;
    for round in 1..=2 {
        assert!(dispatch::next(&db).unwrap().is_none());
        assert!(tick(&db, &terminals).unwrap());
        let d = dispatch::next(&db).unwrap().unwrap();
        let here = info(&db.read(), &d.message_id).unwrap().unwrap();
        let path = Path::new(here["path"].as_str().unwrap());
        if round == 1 {
            location = here.clone()
        } else {
            assert_eq!(here, location)
        }
        assert_ne!(path, p);
        assert!(cleanup(&db, &terminals, "p", here["root_id"].as_str().unwrap()).is_err());
        dispatch::claim(&db, &d, false).unwrap();
        // A late check must not mark a possibly delivered order as safe to retry.
        assert!(!fail_unattempted(&db, &d.message_id, "stale preflight").unwrap());
        dispatch::finish(&db, &d.id, "delivered", "ack").unwrap();
        let page = crate::mailbox::receive::batch(&db, "x", &d.id).unwrap();
        assert_eq!(page["items"][0]["worktree"]["path"], here["path"], "{page}");
        if round == 1 {
            use crate::mailbox::Feedback;
            git_at(path, &["switch", "--detach"]);
            assert!(db
                .reply_feedback("s2", &d.message_id, "wrong worker", Some(Feedback::Blocked))
                .is_err());
            assert!(db
                .reply_feedback("x", &d.message_id, "wrong branch", Some(Feedback::Review))
                .is_err());
            let question = db
                .reply_feedback(
                    "x",
                    &d.message_id,
                    "checkout changed",
                    Some(Feedback::Blocked),
                )
                .unwrap();
            git_at(path, &["switch", here["branch"].as_str().unwrap()]);
            task_space::write(
                &db,
                Some("s"),
                "task_append",
                &json!({"reply_to":question.id,"instruction":"restored"}),
                &new_id(),
            )
            .unwrap();
            let answer = crate::mailbox::receive::batch(&db, "x", "restored").unwrap();
            assert_eq!(answer["items"][0]["worktree"]["path"], here["path"]);
            std::fs::write(path.join("result"), "work").unwrap();
        } else {
            git_at(path, &["add", "result"]);
            git_at(path, &["commit", "-m", "result"]);
        }
        let reply = db
            .report_for_test("x", &d.message_id, "done", crate::mailbox::Feedback::Review)
            .unwrap();
        task_space::write(&db,Some("s"),"task_review",&json!({"task_id":"t","item_id":"i","reply_id":reply.id,"approved":round==2,"text":(round!=2).then_some("retest")}),&new_id()).unwrap();
    }
    assert!(!p.join("result").exists());
    assert!(tick(&db, &terminals).unwrap());
    let rows = list(&db, "p").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["cleanup_status"], "pending_merge");
    assert!(!tick(&db, &terminals).unwrap());
    let root = location["root_id"].as_str().unwrap();
    let path = Path::new(location["path"].as_str().unwrap());
    let branch = location["branch"].as_str().unwrap();
    git_at(&p, &["branch", "integration", branch]);
    assert!(!retry_retained(&db, &terminals).unwrap());
    assert!(path.exists());
    // A branch called main alone is not evidence of the default branch.
    git_at(&p, &["branch", "-f", "main", "integration"]);
    assert!(!retry_retained(&db, &terminals).unwrap());
    assert!(path.exists());
    git_at(&p, &["update-ref", "refs/remotes/origin/main", "main"]);
    git_at(
        &p,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    assert!(cleanup(&db, &terminals, "q", root).is_err());
    let before = db.mailbox_unread_ids("s").unwrap();
    std::fs::write(path.join("scratch"), "keep").unwrap();
    assert!(retry_retained(&db, &terminals).unwrap());
    assert!(list(&db, "p").unwrap()[0]["cleanup_status"].is_null());
    assert!(retry_retained(&db, &terminals).unwrap());
    assert_eq!(list(&db, "p").unwrap()[0]["cleanup_status"], "residual");
    let notices: Vec<_> = db
        .mailbox_unread_ids("s")
        .unwrap()
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();
    assert_eq!(notices.len(), 1);
    assert!(incidents::pending(&db.read(), Some("s"))
        .unwrap()
        .contains_key("t"));
    assert!(!retry_retained(&db, &terminals).unwrap());
    assert_eq!(
        std::fs::read_to_string(path.join("scratch")).unwrap(),
        "keep"
    );
    std::fs::remove_file(path.join("scratch")).unwrap();
    assert!(retry_retained(&db, &terminals).unwrap());
    assert!(!path.exists());
    assert_eq!(db.mailbox_unread_ids("s").unwrap(), before);
    assert!(!crate::terminal::notifications::allows_cold_wake(
        &db, None, "s", &notices
    ));
    assert!(incidents::pending(&db.read(), Some("s"))
        .unwrap()
        .is_empty());
    assert_eq!(git::inspect(&p).unwrap().1, "original");
    assert!(git::branch_tip(&p, branch).is_err());
    git_at(&p, &["switch", "main"]);
    assert!(list(&db, "p").unwrap().is_empty());
    assert!(p.join("result").exists());
}

#[test]
fn collision_never_adopts_an_existing_directory_or_delivers_on_main() {
    let (_dir, db, repo) = setup();
    let assignment = assign(&db);
    let mid = assignment["message_id"].as_str().unwrap();
    let w = info(&db.read(), mid).unwrap().unwrap();
    let dir = location(&repo, w["branch"].as_str().unwrap()).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("keep"), "user").unwrap();
    assert!(tick(&db, &TerminalRegistry::new(None)).unwrap());
    assert!(dir.join("keep").exists());
    assert!(dispatch::next(&db).unwrap().is_none());
    assert!(check(&db.read(), mid).is_err());
    assert!(db.read().query_row("SELECT NOT active AND delivery='failed' AND reason!='' FROM dispatches WHERE message_id=?",[mid],|r|r.get::<_,bool>(0)).unwrap());
}

#[test]
fn branch_change_before_delivery_retires_only_the_unwritten_order() {
    let (_dir, db, _) = setup();
    let order = assign(&db);
    let mid = order["message_id"].as_str().unwrap();
    tick(&db, &TerminalRegistry::new(None)).unwrap();
    let delivery = dispatch::next(&db).unwrap().unwrap();
    let here = info(&db.read(), mid).unwrap().unwrap();
    let path = Path::new(here["path"].as_str().unwrap());
    git_at(path, &["switch", "-c", "user-branch"]);
    std::fs::write(path.join("draft"), "keep").unwrap();
    let Err(AppError::WorktreeUnavailable(reason)) = dispatch::eligible(&db, &delivery) else {
        panic!("invalid checkout must be distinguished from worker failure")
    };
    assert!(fail_unattempted(&db, mid, &reason).unwrap());
    assert!(!fail_unattempted(&db, mid, "duplicate").unwrap());
    assert!(dispatch::next(&db).unwrap().is_none());
    assert!(db
        .read()
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM dispatch_exclusions WHERE subject='x')",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap());
    assert!(list(&db, "p").unwrap()[0]["reason"]
        .as_str()
        .is_some_and(|s| s.contains(&reason)));
    assert_eq!(std::fs::read_to_string(path.join("draft")).unwrap(), "keep");
}
