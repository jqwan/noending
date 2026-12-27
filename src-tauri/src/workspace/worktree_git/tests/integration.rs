use super::*;

const TASK: &str = "noending/task-ccc07a94-9a8d-4f6b-8608-27846e569171";

fn default_task_path(f: &Fixture) -> PathBuf {
    f.tree
        .with_file_name(TASK.strip_prefix("noending/").unwrap())
}

fn commit_file(path: &Path, name: &str, contents: &str) -> String {
    fs::write(path.join(name), contents).unwrap();
    git(path, &["add", "--", name]);
    git(path, &["commit", "-m", "fixture"]);
    inspect(path).unwrap().0
}

#[test]
fn task_checkout_attach_keeps_existing_tip_and_never_takes_over_a_checkout() {
    let f = Fixture::new();
    let path = default_task_path(&f);
    let attach_task = || attach(&f.repo, &path, TASK, &f.base);
    assert!(attach_task().is_err());
    assert!(!path.exists());
    create(&f.repo, &path, TASK, &f.base).unwrap();
    let head = commit_file(&path, "result", "ready");
    verify(&f.repo, &path, TASK, &f.base).unwrap();
    let elsewhere = f.repo.with_file_name("已登记的功能目录");
    git(
        &f.repo,
        &[
            "worktree",
            "move",
            utf8(&path).unwrap(),
            utf8(&elsewhere).unwrap(),
        ],
    );
    verify_root(&f.repo, &elsewhere, TASK, &f.base).unwrap();
    verify_root(&elsewhere, &f.repo, "main", &f.base).unwrap();
    verify_root(&f.repo, &f.repo, "main", &f.base).unwrap();
    assert!(verify(&f.repo, &elsewhere, TASK, &f.base).is_err());
    assert!(verify_root(&f.repo, &elsewhere, "main", &f.base).is_err());
    assert!(verify_root(&f.repo, &elsewhere, TASK, "HEAD").is_err());
    assert!(attach_task().is_err());
    assert!(!path.exists());
    assert_eq!(
        inspect(&elsewhere).unwrap(),
        (head.clone(), TASK.to_owned())
    );
    git(&f.repo, &["worktree", "remove", utf8(&elsewhere).unwrap()]);
    let other = commit_file(&f.repo, "different", "not an ancestor");
    assert!(attach(&f.repo, &path, TASK, &other).is_err());
    assert!(!path.exists());
    fs::create_dir(&path).unwrap();
    fs::write(path.join("mine"), "keep").unwrap();
    assert!(attach_task().is_err());
    assert_eq!(fs::read_to_string(path.join("mine")).unwrap(), "keep");
    fs::remove_file(path.join("mine")).unwrap();
    assert!(attach_task().is_err());
    fs::remove_dir(&path).unwrap();
    attach_task().unwrap();
    assert_eq!(inspect(&path).unwrap(), (head, TASK.to_owned()));
    assert_eq!(fs::read_to_string(path.join("result")).unwrap(), "ready");
    git(&f.repo, &["merge", "--no-edit", TASK]);
    cleanup(&f.repo, &path, TASK, &f.base, "main").unwrap();
    assert!(!path.exists());
    assert!(branch_tip(&f.repo, TASK).is_err());
}

#[test]
fn only_direct_local_branch_names_and_registered_repository_match() {
    let f = Fixture::new();
    let branch = "feature/功能";
    git(&f.repo, &["branch", branch]);
    git(&f.repo, &["tag", "tag-only"]);
    git(
        &f.repo,
        &["symbolic-ref", "refs/heads/alias", "refs/heads/main"],
    );
    assert_eq!(branch_tip(&f.repo, branch).unwrap(), f.base);
    for name in [
        "alias", "tag-only", "HEAD", "--help", "main~0", "main@{0}", "feature", "main\n", "../main",
    ] {
        assert!(branch_tip(&f.repo, name).is_err(), "{name}");
    }
    git(&f.repo, &["switch", branch]);
    verify_root(&f.repo, &f.repo, branch, &f.base).unwrap();
    let foreign = Fixture::new();
    assert!(verify_root(&foreign.repo, &f.repo, branch, &f.base).is_err());
    git(&f.repo, &["switch", "--detach"]);
    assert_eq!(branch_tip(&f.repo, branch).unwrap(), f.base);
    assert!(verify_root(&f.repo, &f.repo, branch, &f.base).is_err());
    assert!(merge(&f.repo, branch, "main", &f.base, &f.base).is_err());
}

#[test]
fn fast_forward_requires_the_clean_target_and_both_reviewed_tips() {
    let f = Fixture::new();
    f.create();
    let head = commit_file(&f.tree, "feature", "done");
    let c: Comparison = compare(&f.repo, BRANCH, "main", true).unwrap();
    assert_eq!((c.ahead, c.behind, c.conflict), (1, 0, false));
    assert_eq!(c.head, head);
    assert_eq!(c.target_head, f.base);
    let apply = || merge(&f.repo, BRANCH, "main", &c.head, &c.target_head);
    for (a, b) in [(&f.base, &f.base), (&head, &head)] {
        assert!(merge(&f.repo, BRANCH, "main", a, b).is_err());
    }
    git(&f.repo, &["switch", "-c", "other"]);
    assert!(apply().is_err());
    git(&f.repo, &["switch", "main"]);
    for state in ["CHERRY_PICK_HEAD", "refs/heads/main.lock"] {
        let lock = f.repo.join(".git").join(state);
        fs::write(&lock, &head).unwrap();
        assert!(apply().is_err());
        assert!(!f.repo.join("feature").exists());
        fs::remove_file(lock).unwrap();
    }
    let pending = f.repo.join("new");
    fs::write(&pending, "unsaved").unwrap();
    assert!(dirty(&f.repo).unwrap());
    assert!(apply().is_err());
    git(&f.repo, &["add", "new"]);
    assert!(dirty(&f.repo).unwrap());
    assert!(apply().is_err());
    git(&f.repo, &["restore", "--staged", "new"]);
    assert_eq!(fs::read_to_string(&pending).unwrap(), "unsaved");
    fs::remove_file(pending).unwrap();
    let tracked = f.repo.join("测试 文件");
    fs::write(&tracked, "edit").unwrap();
    assert!(dirty(&f.repo).unwrap());
    assert!(apply().is_err());
    git(&f.repo, &["restore", "--", "测试 文件"]);
    let collision = f.repo.join("feature");
    fs::create_dir_all(f.repo.join(".git/info")).unwrap();
    fs::write(f.repo.join(".git/info/exclude"), "feature\n").unwrap();
    fs::write(&collision, "local").unwrap();
    assert!(!dirty(&f.repo).unwrap());
    assert!(apply().is_err());
    assert_eq!(fs::read_to_string(&collision).unwrap(), "local");
    fs::remove_file(collision).unwrap();
    fs::write(f.repo.join("local.tmp"), "ignored").unwrap();
    assert!(!dirty(&f.repo).unwrap());
    assert_eq!(inspect(&f.repo).unwrap().0, f.base);
    assert_eq!(apply().unwrap(), head);
    assert_eq!(fs::read_to_string(f.repo.join("feature")).unwrap(), "done");
    assert_eq!(
        fs::read_to_string(f.repo.join("local.tmp")).unwrap(),
        "ignored"
    );
    assert!(apply().is_err());
    assert_eq!(merge(&f.repo, BRANCH, "main", &head, &head).unwrap(), head);
}

#[test]
fn divergence_creates_an_ordered_merge_commit_and_keeps_both_histories() {
    let f = Fixture::new();
    f.create();
    let head = commit_file(&f.tree, "feature", "feature");
    let target = commit_file(&f.repo, "local", "local");
    git(&f.repo, &["config", "user.name", "Fixture"]);
    git(
        &f.repo,
        &["config", "user.email", "fixture@example.invalid"],
    );
    let c = compare(&f.repo, BRANCH, "main", true).unwrap();
    assert_eq!((c.ahead, c.behind, c.conflict), (1, 1, false));
    let merged = merge(&f.repo, BRANCH, "main", &head, &target).unwrap();
    assert_eq!(inspect(&f.repo).unwrap(), (merged.clone(), "main".into()));
    assert_eq!(branch_tip(&f.repo, BRANCH).unwrap(), head);
    let git = Git::locate().unwrap();
    assert_eq!(
        git.text(&f.repo, &["show", "-s", "--format=%P", "HEAD"], "parents")
            .unwrap(),
        format!("{target} {head}")
    );
    assert_eq!(
        fs::read_to_string(f.repo.join("feature")).unwrap(),
        "feature"
    );
    assert_eq!(fs::read_to_string(f.repo.join("local")).unwrap(), "local");
    assert!(!dirty(&f.repo).unwrap());
    let c = compare(&f.repo, BRANCH, "main", true).unwrap();
    assert_eq!((c.ahead, c.behind, c.conflict), (0, 2, false));
    assert_eq!(
        merge(&f.repo, BRANCH, "main", &head, &merged).unwrap(),
        merged
    );
}

#[test]
fn conflict_preflight_leaves_index_files_refs_and_objects_alone() {
    let f = Fixture::new();
    f.create();
    let head = commit_file(&f.tree, "测试 文件", "feature\n");
    let target = commit_file(&f.repo, "测试 文件", "target\n");
    let client = Git::locate().unwrap();
    let objects = || {
        client
            .text(&f.repo, &["count-objects", "-v"], "object count")
            .unwrap()
    };
    let before = objects();
    let index = fs::read(f.repo.join(".git/index")).unwrap();
    assert!(!compare(&f.repo, BRANCH, "main", false).unwrap().conflict);
    let c = compare(&f.repo, BRANCH, "main", true).unwrap();
    assert_eq!((c.ahead, c.behind, c.conflict), (1, 1, true));
    assert!(merge(&f.repo, BRANCH, "main", &head, &target)
        .unwrap_err()
        .to_string()
        .contains("冲突"));
    assert_eq!(before, objects());
    assert_eq!(index, fs::read(f.repo.join(".git/index")).unwrap());
    assert!(!f.repo.join(".git/MERGE_HEAD").exists());
    assert_eq!(inspect(&f.repo).unwrap().0, target);
    assert_eq!(inspect(&f.tree).unwrap().0, head);
    assert_eq!(
        fs::read_to_string(f.repo.join("测试 文件")).unwrap(),
        "target\n"
    );
    assert!(!dirty(&f.repo).unwrap());
    git(&f.repo, &["config", "merge.external.driver", "echo unsafe"]);
    verify(&f.repo, &f.tree, BRANCH, &f.base).unwrap();
    assert!(compare(&f.repo, BRANCH, "main", true).is_err());
}

#[test]
fn custom_branch_uses_a_fixed_safe_name_for_its_whole_lifecycle() {
    let f = Fixture::new();
    let branch = "feature/foo";
    let parent = f.tree.parent().unwrap();
    let expected =
        parent.join("task-f932032607fa694bfd35e6fa370a2f89b021a4504ff976e81fda048680f36088");
    assert_eq!(task_path(&f.repo, branch).unwrap(), expected);
    assert_eq!(task_path(&f.repo, BRANCH).unwrap(), f.tree);
    assert_eq!(task_path(&f.repo, TASK).unwrap(), default_task_path(&f));
    for other in ["feature/FOO", "noending/feature/foo", "功能/测试"] {
        let path = task_path(&f.repo, other).unwrap();
        assert_eq!(path.parent().unwrap(), parent);
        assert_ne!(path, expected);
    }
    for invalid in [
        "",
        "HEAD",
        "@",
        "@{-1}",
        "--force",
        "-b",
        "main^",
        "name~1",
        "a..b",
        "bad ref",
        "ref:main",
        "x\ny",
        "a\0b",
        "a\\b",
        "..",
        "/etc",
        "noending/",
        "a//b",
        "a/../b",
        "a/.git",
        "a/b.lock",
        "a/",
        "main*",
        "a?",
        "a[0]",
        "x.",
    ] {
        assert!(task_path(&f.repo, invalid).is_err(), "{invalid:?}");
    }
    assert!(create(&f.repo, &f.tree, branch, &f.base).is_err());
    create(&f.repo, &expected, branch, &f.base).unwrap();
    verify(&f.repo, &expected, branch, &f.base).unwrap();
    git(&f.repo, &["worktree", "remove", utf8(&expected).unwrap()]);
    attach(&f.repo, &expected, branch, &f.base).unwrap();
    assert!(cleanup(&f.repo, &expected, "feature/bar", &f.base, "main").is_err());
    assert!(expected.exists());
    cleanup(&f.repo, &expected, branch, &f.base, "main").unwrap();
    assert!(!expected.exists());
    assert!(branch_tip(&f.repo, branch).is_err());
}
