//! Win32 file policy for a physical, pinned Home. Inheritance covers newly
//! staged archives and controls created by the host during a running session.
use crate::terminal::windows_acl::Lease;
use std::{io, path::Path};
use windows_sys::Win32::Storage::FileSystem::*;
#[cfg(test)]
use {
    super::{FileScope, NoEndingHome},
    crate::terminal::windows_token::Job,
    std::fs,
};

#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub(in crate::terminal) enum Layout {
    Private,
    Owner(uuid::Uuid),
}

// Traverse bypass means a deny on Home alone cannot protect an arbitrary
// archive registered outside these subtrees.
pub(in crate::terminal) const CODEX_TREES: &[&str] = &[
    "vault",
    "data",
    "runtime",
    ".access",
    "logs",
    "terminal-state",
    "mailbox-images",
    "remote",
    "teams",
    "role-templates",
    ".noending-v1",
    ".terminal-workers",
    "agents",
];

impl super::FileScope {
    pub(in crate::terminal) fn covered_by_codex_acl(
        &self,
        home: &Path,
        previous: &[std::path::PathBuf],
    ) -> bool {
        self.excluded.iter().all(|path| {
            std::iter::once(home)
                .chain(previous.iter().map(|p| p.as_path()))
                .any(|root| {
                    CODEX_TREES
                        .iter()
                        .any(|tree| path.starts_with(root.join(tree)))
                        && self.own_archives.iter().all(|own| !path.starts_with(own))
                })
        })
    }
}

pub(in crate::terminal) const PROTECT_NAMES: u32 = FILE_ADD_FILE
    | FILE_ADD_SUBDIRECTORY
    | FILE_DELETE_CHILD
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | FILE_WRITE_ATTRIBUTES
    | FILE_WRITE_EA;

pub(in crate::terminal) fn apply(
    lease: &mut Lease,
    root: &Path,
    own: Option<&Path>,
) -> io::Result<()> {
    lease.protect_object(root, PROTECT_NAMES)?;
    lease.protect_new_children(root, true)?;
    for name in [
        "runtime",
        ".access",
        "terminal-state",
        "mailbox-images",
        "logs",
    ] {
        if !root.join(name).try_exists()? {
            continue;
        }
        lease.protect_object(&root.join(name), FILE_ALL_ACCESS)?;
    }
    if own.is_some() {
        lease.protect_new_children(&root.join("runtime"), false)?;
    }
    // Cover the entire subtree, including future vault entries. Legacy
    // physical directories are still protected during a deferred upgrade.
    let vault = root.join("vault");
    if vault.try_exists()? {
        lease.protect_object(&vault, FILE_ALL_ACCESS)?;
    }
    for name in [
        "remote",
        "teams",
        ".noending-v1",
        "data",
        "agents",
        "role-templates",
    ] {
        let path = root.join(name);
        // The pinned vault above already covers the exact legacy destination.
        if name == "teams" && crate::workspace::vault::windows::legacy_teams_alias(root)? {
            continue;
        }
        if !path.try_exists()? {
            continue;
        }
        if crate::workspace::vault::physical(root, Path::new(name)) != path && name != "agents" {
            continue;
        }
        if name == "agents" && own.is_some() {
            lease.protect_object(&path, PROTECT_NAMES)?;
            lease.protect_new_children(&path, false)?;
            for child in path.read_dir()? {
                let child = child?.path();
                if Some(child.as_path()) != own {
                    lease.protect_object(&child, FILE_ALL_ACCESS)?;
                } else {
                    lease.protect_object(
                        &child,
                        DELETE | WRITE_DAC | WRITE_OWNER | FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA,
                    )?;
                }
            }
        } else {
            lease.protect_object(&path, FILE_ALL_ACCESS)?;
        }
    }
    Ok(())
}

#[test]
fn fence_accepts_only_the_managed_legacy_teams_junction() {
    for (dest, ready, allowed) in [
        ("vault/teams", true, true),
        ("vault/teams", false, false),
        ("vault/other", true, false),
        ("outside", true, false),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("home");
        let target = if dest == "outside" {
            temp.path().join(dest)
        } else {
            root.join(dest)
        };
        fs::create_dir_all(root.join("vault/teams")).unwrap();
        fs::create_dir_all(&target).unwrap();
        if ready {
            fs::write(root.join("vault/.noending-v1"), []).unwrap();
        }
        junction::create(&target, root.join("teams")).unwrap();
        let mut lease = Lease::new().unwrap();
        let result = apply(&mut lease, &root, None);
        if allowed {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
    }
}

#[cfg(test)]
fn prepare(temp: &tempfile::TempDir, home: &NoEndingHome, scope: &FileScope) -> io::Result<Lease> {
    let root = home.root.canonicalize()?;
    assert_eq!(root, temp.path().canonicalize()?.join("home"));
    let mut lease = Lease::new()?;
    apply(
        &mut lease,
        &root,
        scope.own_archives.first().map(|p| p.as_path()),
    )?;
    Ok(lease)
}

#[cfg(test)]
pub(super) fn check_access(
    temp: &tempfile::TempDir,
    home: &NoEndingHome,
    normal: &FileScope,
    member: &FileScope,
    peer: &Path,
) {
    let base = temp.path().canonicalize().unwrap();
    let root = home.root.canonicalize().unwrap();
    assert_eq!(root, base.join("home"));
    let peer = &peer.canonicalize().unwrap();
    let ordinary = normal.cwd.clone();
    let own = member.own_archives.first().unwrap();
    let credentials = "codex-windows-desktop-mailbox.json";
    for dir in [
        "runtime",
        "runtime\\remote",
        ".access",
        "terminal-state",
        "vault\\remote",
        "teams",
        "vault\\teams",
        "vault\\new-kind",
        "role-templates",
        "vault\\role-templates",
        "vault\\agents\\peer",
        "vault\\data",
        "data",
    ] {
        let dir = root.join(dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("sample"), "fixture").unwrap();
    }
    for dir in [root.join("data"), root.join("vault\\data")] {
        fs::write(dir.join(credentials), "control").unwrap();
    }
    for dir in [own, peer, &ordinary] {
        fs::write(dir.join("sample"), "fixture").unwrap();
    }
    let cmd =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let probe = |lease: &Lease, agent: bool| {
        // The script has only relative, fixture-generated paths. A second
        // cmd.exe must inherit both restrictions and ordinary project access.
        let mut script = String::from("@echo off\r\n");
        let mut line = 0;
        let mut expect = |command: String, allowed: bool| {
            line += 1;
            let condition = if allowed {
                "if errorlevel 1"
            } else {
                "if not errorlevel 1"
            };
            script.push_str(&format!("{command}\r\n{condition} exit /b {line}\r\n"));
        };
        for (dir, allowed) in [
            (ordinary.as_path(), true),
            (own, agent),
            (peer, false),
            (&root.join("data"), false),
            (&root.join("vault\\data"), false),
            (&root.join("vault\\agents\\peer"), false),
            (&root.join("role-templates"), false),
            (&root.join("vault\\role-templates"), false),
            (&root.join("runtime"), false),
            (&root.join("runtime\\remote"), false),
            (&root.join(".access"), false),
            (&root.join("terminal-state"), false),
            (&root.join("teams"), false),
            (&root.join("vault\\teams"), false),
            (&root.join("vault\\new-kind"), false),
            (&root.join("vault\\remote"), false),
        ] {
            let dir = dir.strip_prefix(&base).unwrap().display();
            expect(format!(r#"type "{dir}\sample" >nul"#), allowed);
            expect(
                format!(r#"%SystemRoot%\System32\cmd.exe /d /c "echo ok>>{dir}\sample""#),
                allowed,
            );
        }
        for file in [
            root.join("data").join(credentials),
            root.join("vault\\data").join(credentials),
        ] {
            let path = file.strip_prefix(&base).unwrap().display();
            expect(format!(r#"type "{path}" >nul"#), false);
            expect(
                format!(r#"%SystemRoot%\System32\cmd.exe /d /c "echo x>>{path}""#),
                false,
            );
        }
        expect(r#"%SystemRoot%\System32\cmd.exe /d /c "echo x>home\data\qoder-windows-desktop-mailbox.json""#.into(),false);
        expect(
            r#"%SystemRoot%\System32\cmd.exe /d /c "echo x>linked-project\ordinary""#.into(),
            true,
        );
        script.push_str("exit /b 0\r\n");
        fs::write(base.join("check.cmd"), &script).unwrap();
        let child = Job::start(&lease.marker, &cmd, "/d /c check.cmd", temp.path()).unwrap();
        let code = child.wait().unwrap();
        assert_eq!(
            code,
            0,
            "failed check {code} for agent={agent}: {:?}",
            script
                .lines()
                .nth((code as usize).saturating_mul(2).saturating_sub(1))
        );
    };
    let mut denied = prepare(temp, home, normal).unwrap();
    probe(&denied, false);
    let mut owner = prepare(temp, home, member).unwrap();
    probe(&owner, true);
    let staging = root.join("runtime/agent-create-new");
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join("private"), "new archive").unwrap();
    fs::rename(staging, root.join("agents/new")).unwrap();
    let restored = root.join("agents/restored");
    fs::create_dir(&restored).unwrap();
    fs::write(restored.join("private"), "restored").unwrap();
    for name in ["agents/new/private", "agents/restored/private"] {
        let arg = format!(r#"/d /c type "home\{}" >nul"#, name.replace('/', "\\"));
        for (lease, read) in [(&owner, false), (&denied, false)] {
            assert_eq!(
                Job::start(&lease.marker, &cmd, &arg, temp.path())
                    .unwrap()
                    .wait()
                    .unwrap()
                    == 0,
                read,
                "{arg}"
            );
        }
    }
    for sub in ["data", "vault/data"] {
        let path = root.join(sub).join(credentials);
        crate::cli::transport::publish_private(&path, "replacement").unwrap();
        assert_eq!(fs::read(path).unwrap(), b"replacement");
    }
    probe(&owner, true);
    probe(&denied, false);
    owner.release().unwrap();
    probe(&denied, false);
    fs::write(
        base.join("wait.cmd"),
        "@echo off\r\n:wait\r\nif not exist finished goto wait\r\n",
    )
    .unwrap();
    let running = Job::start(
        &denied.marker,
        &cmd,
        r"/d /c %SystemRoot%\System32\cmd.exe /d /c wait.cmd",
        temp.path(),
    )
    .unwrap();
    running.wait_for_count(2).unwrap();
    running.stop().unwrap();
    running.wait_for_count(0).unwrap();
    probe(&denied, false);
    denied.release().unwrap();
    assert_eq!(
        Job::start(
            &denied.marker,
            &cmd,
            r"/d /c type home\runtime\sample >nul",
            temp.path()
        )
        .unwrap()
        .wait()
        .unwrap(),
        0
    );
}
