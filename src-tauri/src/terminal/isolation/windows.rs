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
    Granted,
}

const PROTECT_NAMES: u32 = FILE_ADD_FILE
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
    granted: bool,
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
    for base in [root.to_owned(), root.join("vault")] {
        if !base.try_exists()? {
            continue;
        }
        if base != *root {
            lease.protect_object(&base, PROTECT_NAMES)?;
            lease.protect_new_children(&base, true)?;
        }
        for name in [
            "remote",
            "teams",
            ".noending-v1",
            "data",
            "agents",
            "role-templates",
        ] {
            let path = base.join(name);
            if !path.try_exists()? {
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
                            DELETE
                                | WRITE_DAC
                                | WRITE_OWNER
                                | FILE_WRITE_ATTRIBUTES
                                | FILE_WRITE_EA,
                        )?;
                    }
                }
            } else if !granted || matches!(name, "teams" | "remote" | ".noending-v1") {
                lease.protect_object(&path, FILE_ALL_ACCESS)?;
            } else {
                lease.protect_object(&path, PROTECT_NAMES)?;
                if name == "data" {
                    lease.protect_new_children(&path, true)?;
                    for part in super::DATA_CONTROLS {
                        let control = path.join(part);
                        if control.try_exists()? {
                            lease.protect_object(&control, FILE_ALL_ACCESS)?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn prepare(temp: &tempfile::TempDir, home: &NoEndingHome, scope: &FileScope) -> io::Result<Lease> {
    let root = home.root.canonicalize()?;
    assert_eq!(root, temp.path().canonicalize()?.join("home"));
    let mut lease = Lease::new()?;
    apply(
        &mut lease,
        &root,
        scope.archive_root.is_none(),
        scope.own_archives.first().map(|p| p.as_path()),
    )?;
    Ok(lease)
}

#[cfg(test)]
pub(super) fn check_access(
    temp: &tempfile::TempDir,
    db: &super::Db,
    home: &NoEndingHome,
    normal: &FileScope,
    member: &FileScope,
    granted: &FileScope,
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
    let grant = root
        .join("data")
        .join(crate::workspace::file_permissions::DIRECTORY)
        .join(crate::workspace::file_permissions::filename(
            &normal.project,
        ));
    let old = fs::read(&grant).unwrap();
    let cmd =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let probe = |lease: &Lease, vault: bool, agent: bool| {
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
            (own, vault || agent),
            (peer, vault),
            (&root.join("data"), vault),
            (&root.join("vault\\data"), vault),
            (&root.join("vault\\agents\\peer"), vault),
            (&root.join("role-templates"), vault),
            (&root.join("vault\\role-templates"), vault),
            (&root.join("runtime"), false),
            (&root.join("runtime\\remote"), false),
            (&root.join(".access"), false),
            (&root.join("terminal-state"), false),
            (&root.join("teams"), false),
            (&root.join("vault\\teams"), false),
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
            grant.clone(),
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
            "failed check {code} for vault={vault} agent={agent}: {:?}",
            script
                .lines()
                .nth((code as usize).saturating_mul(2).saturating_sub(1))
        );
    };
    let mut denied = prepare(temp, home, normal).unwrap();
    probe(&denied, false, false);
    let mut owner = prepare(temp, home, member).unwrap();
    probe(&owner, false, true);
    let mut allowed = prepare(temp, home, granted).unwrap();
    probe(&allowed, true, false);
    let staging = root.join("runtime/agent-create-new");
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join("private"), "new archive").unwrap();
    fs::rename(staging, root.join("agents/new")).unwrap();
    let restored = root.join("agents/restored");
    fs::create_dir(&restored).unwrap();
    fs::write(restored.join("private"), "restored").unwrap();
    for name in ["agents/new/private", "agents/restored/private"] {
        let arg = format!(r#"/d /c type "home\{}" >nul"#, name.replace('/', "\\"));
        for (lease, read) in [(&owner, false), (&allowed, true)] {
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
    probe(&owner, false, true);
    probe(&allowed, true, false);
    owner.release().unwrap();
    probe(&denied, false, false);
    fs::write(
        base.join("wait.cmd"),
        "@echo off\r\n:wait\r\nif not exist finished goto wait\r\n",
    )
    .unwrap();
    let running = Job::start(
        &allowed.marker,
        &cmd,
        r"/d /c %SystemRoot%\System32\cmd.exe /d /c wait.cmd",
        temp.path(),
    )
    .unwrap();
    running.wait_for_count(2).unwrap();
    assert_eq!(fs::read(&grant).unwrap(), old);
    use crate::workspace::file_permissions::{save, ProjectFilePermissions as Grants};
    let full = Grants { vault: true };
    let before = super::stamp(granted, db, home).unwrap();
    save(db, home, &granted.project, full, Grants::default()).unwrap();
    assert_ne!(super::stamp(granted, db, home).unwrap(), before);
    let current = FileScope::resolve(db, home, &ordinary, None, true).unwrap();
    assert_eq!(&current, normal);
    if !granted.retains(&current) {
        running.stop().unwrap();
        allowed.release().unwrap();
    }
    running.wait_for_count(0).unwrap();
    probe(&denied, false, false);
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
    save(db, home, &granted.project, Grants::default(), full).unwrap();
}
