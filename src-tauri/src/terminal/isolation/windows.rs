//! Exercise the NTFS boundary with actual child processes. No path supplied
//! by an application or the environment can opt a Home into this experiment.
use super::{FileScope, NoEndingHome};
use crate::terminal::windows_acl as acl;
use crate::terminal::windows_token as token;
use acl::Lease;
use std::{fs, io, path::Path};
use token::Job;
use windows_sys::Win32::Storage::FileSystem::*;

const PROTECT_NAMES: u32 =
    FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER;

fn prepare(temp: &tempfile::TempDir, home: &NoEndingHome, scope: &FileScope) -> io::Result<Lease> {
    let mut lease = Lease::new()?;
    let root = &home.root.canonicalize()?;
    lease.protect(temp, root, PROTECT_NAMES)?;
    for name in ["runtime", ".access", "terminal-state"] {
        lease.protect(temp, &root.join(name), FILE_ALL_ACCESS)?;
    }
    for base in [root.clone(), root.join("vault")] {
        if base != *root {
            lease.protect(temp, &base, PROTECT_NAMES)?;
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
            if name == "agents" && !scope.own_archives.is_empty() {
                lease.protect(temp, &path, PROTECT_NAMES)?;
                for child in path.read_dir()? {
                    let child = child?.path();
                    if !scope.own_archives.contains(&child) {
                        lease.protect(temp, &child, FILE_ALL_ACCESS)?;
                    }
                }
            } else if scope.archive_root.is_some()
                || matches!(name, "teams" | "remote" | ".noending-v1")
            {
                lease.protect(temp, &path, FILE_ALL_ACCESS)?;
            } else {
                lease.protect(temp, &path, PROTECT_NAMES)?;
                if name == "data" {
                    for part in super::DATA_CONTROLS {
                        let control = path.join(part);
                        if control.try_exists()? {
                            lease.protect(temp, &control, FILE_ALL_ACCESS)?;
                        }
                    }
                }
            }
        }
    }
    Ok(lease)
}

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
