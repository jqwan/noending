use super::*;
use crate::{
    domain::Project,
    storage::{now, workspace::insert_workspace_path_conn},
};
use serde_json::json;
use std::process::Command;

struct Fixture {
    db: Db,
    home: NoEndingHome,
    root: PathBuf,
    id: String,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path =
            crate::platform::paths::normalize_external_path(&dir.path().canonicalize().unwrap());
        let root = path.join("中文 仓库");
        fs::create_dir(&root).unwrap();
        let home = NoEndingHome::new(path.join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        for id in ["p", "other"] {
            db.upsert_project(&Project {
                id: id.into(),
                name: id.into(),
                name_customized: false,
                visibility: "normal".into(),
                git_id: None,
                created_at: now(),
                updated_at: now(),
            })
            .unwrap();
        }
        let id = insert_workspace_path_conn(&db.write(), root.to_str().unwrap(), "p").unwrap();
        let f = Self {
            db,
            home,
            root,
            id,
            _dir: dir,
        };
        assert!(f.open().unwrap().is_none());
        f.git(&["init", "-b", "main"]);
        // The fixture asserts byte-for-byte LF restoration on both platforms.
        f.git(&["config", "core.autocrlf", "false"]);
        f.git(&["config", "user.name", "Desktop fixture"]);
        f.git(&["config", "user.email", "test@example.invalid"]);
        f
    }
    fn git(&self, args: &[&str]) {
        let mut cmd = Command::new(GitAccess::auto().program.unwrap());
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(k);
            }
        }
        let out = cmd
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .current_dir(&self.root)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    fn open(&self) -> Result<Option<Repo>> {
        Repo::open(&self.db, &self.home, "p", &self.id)
    }
    fn repo(&self) -> Repo {
        self.open().unwrap().unwrap()
    }
    fn register(&self, path: &Path, project: &str) -> String {
        insert_workspace_path_conn(&self.db.write(), path.to_str().unwrap(), project).unwrap()
    }
    fn commit(&self) {
        fs::write(self.root.join("tracked"), "base\n").unwrap();
        self.git(&["add", "tracked"]);
        self.git(&["commit", "-m", "base"]);
    }
}
fn action(repo: &Repo, mut input: serde_json::Value) -> Result<()> {
    input["head"] = json!(repo.status()?.head);
    repo.apply(serde_json::from_value(input).unwrap())
}

#[test]
fn literal_paths_initial_commit_staged_diff_and_discard_keep_other_files() {
    let f = Fixture::new();
    let repo = f.repo();
    let state = repo.status().unwrap();
    assert_eq!((&*state.head, &*state.branch), ("", "main"));
    let file = "-新文件 [1].txt";
    let other = "-新文件 1.txt";
    fs::write(f.root.join(file), "initial\n").unwrap();
    fs::write(f.root.join(other), "keep").unwrap();
    assert!(repo.diff(file, false).unwrap().text.contains("+initial"));
    assert!(action(&repo, json!({"action":"discard","path":file})).is_err());
    action(&repo, json!({"action":"stage","path":file})).unwrap();
    assert!(repo.diff(file, true).unwrap().text.contains("+initial"));
    action(&repo, json!({"action":"unstage","path":file})).unwrap();
    assert!(repo
        .status()
        .unwrap()
        .changes
        .iter()
        .all(|c| c.index == '?' && c.worktree == '?'));
    action(&repo, json!({"action":"stage","path":file})).unwrap();
    action(&repo, json!({"action":"commit","message":"首次提交"})).unwrap();
    assert!(repo
        .apply(serde_json::from_value(json!({"action":"stage","path":other,"head":""})).unwrap())
        .is_err());
    fs::write(f.root.join(file), "staged\n").unwrap();
    action(&repo, json!({"action":"stage","path":file})).unwrap();
    fs::write(f.root.join(file), "later\n").unwrap();
    let state = repo.status().unwrap();
    assert_eq!(state.changes.len(), 2);
    assert!(state
        .changes
        .iter()
        .any(|c| c.path == file && (c.index, c.worktree) == ('M', 'M')));
    assert!(repo.diff(file, true).unwrap().text.contains("+staged"));
    assert!(repo.diff(file, false).unwrap().text.contains("+later"));
    action(&repo, json!({"action":"discard","path":file})).unwrap();
    assert_eq!(fs::read_to_string(f.root.join(file)).unwrap(), "staged\n");
    assert_eq!(fs::read_to_string(f.root.join(other)).unwrap(), "keep");
    fs::remove_file(f.root.join(file)).unwrap();
    action(&repo, json!({"action":"discard","path":file})).unwrap();
    assert_eq!(fs::read_to_string(f.root.join(file)).unwrap(), "staged\n");
}

#[test]
fn renamed_paths_and_dirty_or_detached_branches() {
    let f = Fixture::new();
    f.commit();
    let repo = f.repo();
    action(&repo, json!({"action":"create","branch":"feature/修复"})).unwrap();
    assert_eq!(repo.status().unwrap().branch, "feature/修复");
    f.git(&["mv", "tracked", "new name"]);
    let state = repo.status().unwrap();
    assert!(state.branches.contains(&"main".to_string()));
    let rename = &state.changes[0];
    assert_eq!(rename.old_path.as_deref(), Some("tracked"));
    assert_eq!(rename.path, "new name");
    assert!(repo
        .diff("new name", true)
        .unwrap()
        .text
        .contains("rename from tracked"));
    assert!(action(&repo, json!({"action":"switch","branch":"main"})).is_err());
    action(&repo, json!({"action":"unstage","path":"new name"})).unwrap();
    let state = repo.status().unwrap();
    assert!(state
        .changes
        .iter()
        .any(|c| c.path == "tracked" && c.worktree == 'D'));
    assert!(state
        .changes
        .iter()
        .any(|c| c.path == "new name" && c.index == '?'));
    assert!(action(&repo, json!({"action":"create","branch":"another"})).is_err());
    fs::rename(f.root.join("new name"), f.root.join("tracked")).unwrap();
    action(&repo, json!({"action":"switch","branch":"main"})).unwrap();
    assert_eq!(repo.status().unwrap().branch, "main");
    for name in ["--force", "bad..name", "@{-1}", ""] {
        assert!(action(&repo, json!({"action":"create","branch":name})).is_err());
    }
    f.git(&["checkout", "--detach"]);
    assert!(repo.status().unwrap().branch.is_empty());
    assert!(action(&repo, json!({"action":"push"})).is_err());
}

#[test]
fn rejects_wrong_owner_nested_git_redirects_links_and_outside_paths() {
    let f = Fixture::new();
    f.commit();
    assert!(Repo::open(&f.db, &f.home, "other", &f.id).is_err());
    let repo = f.repo();
    for invalid in [
        "../tracked",
        "foo/../../tracked",
        "/absolute",
        "C:/test",
        "a\\b",
        ".GiT/config",
        "",
        "a//b",
        "./tracked",
    ] {
        assert!(repo.diff(invalid, false).is_err(), "{invalid}");
    }
    let outside = f.root.with_file_name("outside");
    fs::write(&outside, "private").unwrap();
    fs::hard_link(&outside, f.root.join("hard")).unwrap();
    assert!(repo.diff("hard", false).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, f.root.join("link")).unwrap();
        assert!(repo.diff("link", false).is_err());
    }
    let nested = f.root.join("nested");
    fs::create_dir(&nested).unwrap();
    let id = f.register(&nested, "other");
    assert!(f.open().is_err());
    assert!(Repo::open(&f.db, &f.home, "other", &id).unwrap().is_none());
    fs::write(
        nested.join(".git"),
        format!("gitdir: {}\n", f.root.join(".git").display()),
    )
    .unwrap();
    assert!(Repo::open(&f.db, &f.home, "other", &id).is_err());
}

#[test]
fn linked_checkout_needs_same_project_and_two_way_registration() {
    let f = Fixture::new();
    f.commit();
    let linked = f.root.with_file_name("关联 树");
    f.git(&["worktree", "add", "-b", "topic", linked.to_str().unwrap()]);
    let id = f.register(&linked, "p");
    let open = || Repo::open(&f.db, &f.home, "p", &id);
    assert_eq!(open().unwrap().unwrap().status().unwrap().branch, "topic");
    let fake = f.root.with_file_name("fake");
    fs::create_dir(&fake).unwrap();
    fs::copy(linked.join(".git"), fake.join(".git")).unwrap();
    let fake_id = f.register(&fake, "p");
    assert!(Repo::open(&f.db, &f.home, "p", &fake_id).is_err());
    let foreign = f.root.with_file_name("foreign");
    f.git(&[
        "worktree",
        "add",
        "-b",
        "foreign",
        foreign.to_str().unwrap(),
    ]);
    let foreign_id = f.register(&foreign, "other");
    assert!(Repo::open(&f.db, &f.home, "other", &foreign_id).is_err());
}

#[test]
fn binary_and_oversize_diffs_and_untrusted_config() {
    let f = Fixture::new();
    let repo = f.repo();
    fs::write(f.root.join("binary"), b"\0\xff\x01").unwrap();
    assert!(repo.diff("binary", false).unwrap().binary);
    fs::write(f.root.join("large"), "line\n".repeat(300000)).unwrap();
    let diff = repo.diff("large", false).unwrap();
    assert!(diff.truncated && diff.text.len() <= 1024 * 1024);
    f.git(&["config", "filter.demo.clean", "echo unsafe"]);
    fs::write(f.root.join(".gitattributes"), "large filter=demo").unwrap();
    assert!(f.open().is_err());
}

#[cfg(unix)]
#[test]
fn local_hooks_and_fsmonitor_do_not_run_and_a_dash_is_a_literal_file() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let hook = f.root.join("pre-commit");
    fs::write(&hook, "#!/bin/sh\necho ran > hook-output\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    f.git(&["config", "core.hooksPath", "."]);
    f.git(&["config", "core.fsmonitor", "./pre-commit"]);
    fs::write(f.root.join("-"), "content\n").unwrap();
    let repo = f.repo();
    assert!(repo.diff("-", false).unwrap().text.contains("+content"));
    action(&repo, json!({"action":"stage","path":"-"})).unwrap();
    action(&repo, json!({"action":"commit","message":"literal"})).unwrap();
    assert!(!f.root.join("hook-output").exists());
}

// Exercise the real smart protocol without external network or user remotes.
// git-daemon is optional in Git distributions, so this runs on explicit request.
#[cfg(unix)]
#[test]
#[ignore = "requires git-daemon and a private loopback port"]
fn loopback_push_pull_and_divergence() {
    use std::{
        net::{TcpListener, TcpStream},
        process::{Child, Stdio},
        time::Duration,
    };
    struct Daemon(Child);
    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let f = Fixture::new();
    f.commit();
    let repo = f.repo();
    let bare = f.root.with_file_name("remote.git");
    let path = bare.to_str().unwrap();
    f.git(&["init", "--bare", "-b", "main", path]);
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let exec = Command::new(&repo.program)
        .arg("--exec-path")
        .output()
        .unwrap();
    let program = Path::new(utf8(&exec.stdout).unwrap().trim()).join("git-daemon");
    let _daemon = Daemon(
        Command::new(program)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "--listen=127.0.0.1",
                &format!("--port={}", addr.port()),
                "--enable=receive-pack",
                "--export-all",
                &format!("--base-path={}", bare.parent().unwrap().display()),
                "--strict-paths",
                path,
            ])
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    for _ in 0..100 {
        if TcpStream::connect(addr).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f.git(&[
        "remote",
        "add",
        "origin",
        &format!("git://{addr}/remote.git"),
    ]);
    action(&repo, json!({"action":"push"})).unwrap();
    assert_eq!(
        repo.status().unwrap().upstream.as_deref(),
        Some("origin/main")
    );
    f.git(&["commit", "--allow-empty", "-m", "ahead"]);
    assert_eq!(repo.status().unwrap().ahead, 1);
    action(&repo, json!({"action":"push"})).unwrap();
    let remote = repo.status().unwrap().head;
    f.git(&["reset", "--soft", "HEAD^"]);
    assert_eq!(repo.status().unwrap().behind, 1);
    action(&repo, json!({"action":"pull"})).unwrap();
    assert_eq!(repo.status().unwrap().head, remote);
    f.git(&["reset", "--soft", "HEAD^"]);
    f.git(&["commit", "--allow-empty", "-m", "divergent"]);
    let local = repo.status().unwrap().head;
    assert!(action(&repo, json!({"action":"push"})).is_err());
    assert!(action(&repo, json!({"action":"pull"})).is_err());
    assert_eq!(repo.status().unwrap().head, local);
    assert_eq!(repo.status().unwrap().behind, 1);
    f.git(&["reset", "--soft", "origin/main"]);
    let ignored = f.root.join("ignored");
    fs::write(&ignored, "upstream").unwrap();
    f.git(&["add", "ignored"]);
    f.git(&["commit", "-m", "new upstream file"]);
    action(&repo, json!({"action":"push"})).unwrap();
    f.git(&["reset", "--mixed", "HEAD^"]);
    fs::write(f.root.join(".git/info/exclude"), "ignored\n").unwrap();
    fs::write(&ignored, "local").unwrap();
    assert!(repo.status().unwrap().changes.is_empty());
    assert!(action(&repo, json!({"action":"pull"})).is_err());
    assert_eq!(fs::read_to_string(ignored).unwrap(), "local");
}
