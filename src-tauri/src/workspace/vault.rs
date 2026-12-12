//! Stable public paths keep project IDs, historical cwd and installed connector
//! commands intact. Accept only the aliases we install, never a user redirect.
use std::path::{Path, PathBuf};

pub(crate) const NAME: &str = "vault";
pub(crate) const PARTS: [(&str, &str); 5] = [
    ("data", "data"),
    ("agents", "agents"),
    ("teams", "teams"),
    ("role-templates", "role-templates"),
    ("runtime/remote", "remote"),
];

fn target(old: &str, name: &str) -> PathBuf {
    let vault = Path::new(NAME).join(name);
    if old.contains('/') {
        Path::new("..").join(vault)
    } else {
        vault
    }
}

pub(crate) fn physical(root: &Path, relative: &Path) -> PathBuf {
    for (old, name) in PARTS {
        if let Ok(tail) = relative.strip_prefix(old) {
            let vault = root.join(NAME);
            let dest = vault.join(name);
            if root
                .join(old)
                .read_link()
                .is_ok_and(|path| path == target(old, name))
                && vault.symlink_metadata().is_ok_and(|m| m.is_dir())
                && dest.symlink_metadata().is_ok_and(|m| m.is_dir())
            {
                return if tail.as_os_str().is_empty() {
                    dest
                } else {
                    dest.join(tail)
                };
            }
            break;
        }
    }
    root.join(relative)
}

pub(crate) fn logical(root: &Path, path: &Path) -> PathBuf {
    if let Ok(sub) = path.strip_prefix(root.join(NAME)) {
        for (old, name) in PARTS {
            if let Ok(tail) = sub.strip_prefix(name) {
                let old = Path::new(old);
                if physical(root, old) == root.join(NAME).join(name) {
                    return if tail.as_os_str().is_empty() {
                        root.join(old)
                    } else {
                        root.join(old).join(tail)
                    };
                }
            }
        }
    }
    path.to_owned()
}

#[cfg(target_os = "macos")]
pub(crate) mod mac {
    use super::*;
    use crate::{
        error::{other, Result},
        workspace::home::NoEndingHome,
    };
    use std::{
        ffi::CString,
        fs, io,
        os::unix::{
            ffi::OsStrExt,
            fs::{symlink, DirBuilderExt},
        },
    };

    fn swap(a: &Path, b: &Path) -> io::Result<()> {
        let a = CString::new(a.as_os_str().as_bytes())?;
        let b = CString::new(b.as_os_str().as_bytes())?;
        // Both C strings live for this call. Atomic exchange means the old
        // path always resolves, even across termination or power loss.
        if unsafe {
            libc::renameatx_np(
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_SWAP,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn kind(path: &Path) -> io::Result<Option<fs::FileType>> {
        match path.symlink_metadata() {
            Ok(m) => Ok(Some(m.file_type())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn mkdir(path: &Path) -> io::Result<()> {
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    pub(crate) fn prepare(home: &NoEndingHome) -> Result<Option<&'static str>> {
        // Development hot reloads must not migrate a live user's workspace.
        // Tests exercise migrate() directly with a disposable, locked Home.
        if cfg!(debug_assertions) {
            return Ok(None);
        }
        migrate(home)
    }

    // The existing Home mover transfers data/runtime/logs, leaving registered
    // working directories where they were. Materialize only the two managed
    // aliases in that set while the mover holds both exclusive Home locks.
    pub(crate) fn before_move(from: &NoEndingHome, to: &NoEndingHome) -> Result<()> {
        // Reject a conflicting destination before dismantling any source
        // alias. Otherwise the pointer can commit to a Home we cannot open.
        inspect(to)?;
        if !inspect(from)?.managed {
            return Ok(());
        }
        let vault = from.root.join(NAME);
        if cfg!(all(debug_assertions, not(test))) {
            return Err(other("开发模式不自动搬迁已整理的档案目录。"));
        }
        if to.root.join(NAME).symlink_metadata().is_ok()
            || to.root.canonicalize()?.starts_with(vault.canonicalize()?)
        {
            return Err(other("目标包含档案或位于档案内部，未搬迁。"));
        }
        for (old, name) in [("runtime/remote", "remote"), ("data", "data")] {
            let source = from.root.join(old);
            let physical_path = vault.join(name);
            if !source.is_symlink() {
                continue;
            }
            if physical(&from.root, Path::new(old)) != physical_path
                || source.canonicalize()? != physical_path.canonicalize()?
            {
                return Err(other("档案路径已变化，未搬迁。"));
            }
            swap(&source, &physical_path)?;
            // This is the generated compatibility link, now on the vault side.
            if physical_path.read_link()? == target(old, name) {
                fs::remove_file(physical_path)?;
            }
        }
        Ok(())
    }

    struct Plan {
        managed: bool,
        work: Vec<(PathBuf, PathBuf, PathBuf)>,
    }

    fn inspect(home: &NoEndingHome) -> Result<Plan> {
        let root = &home.root;
        let vault = root.join(NAME);
        let marker = vault.join(".noending-v1");
        if kind(&vault)?.is_some_and(|t| !t.is_dir())
            || kind(&home.runtime_dir)?.is_some_and(|t| !t.is_dir())
        {
            return Err(other("档案或运行目录不是普通目录，未执行迁移。"));
        }
        if kind(&root.join(".access"))?.is_some_and(|t| !t.is_dir())
            || kind(&root.join(".access/lock"))?.is_some_and(|t| !t.is_file())
        {
            return Err(other("工作区锁目录不可用，未执行迁移。"));
        }
        if kind(&marker)?.is_some_and(|t| !t.is_file()) {
            return Err(other("档案标记文件不可用。"));
        }
        let managed = marker.is_file();
        if !managed && vault.exists() && fs::read_dir(&vault)?.next().is_some() {
            return Err(other("vault 已有未识别的内容，未覆盖。"));
        }
        let mut work = Vec::new();
        for (old, name) in PARTS {
            let src = root.join(old);
            let dest = vault.join(name);
            let alias = target(old, name);
            match (kind(&src)?, kind(&dest)?) {
                (Some(s), Some(d))
                    if managed && s.is_symlink() && d.is_dir() && src.read_link()? == alias =>
                {
                    continue
                }
                (s, None) if s.is_none_or(|t| t.is_dir()) => {}
                (Some(s), Some(d))
                    if managed && s.is_dir() && d.is_symlink() && dest.read_link()? == alias => {}
                _ => {
                    return Err(other(format!(
                        "档案目录位置冲突，未覆盖 {} 或 {}",
                        src.display(),
                        dest.display()
                    )))
                }
            }
            work.push((src, dest, alias));
        }
        // Relocating a data directory would change the meaning of a
        // relative database link, potentially opening an empty database.
        if kind(&home.db_path)?.is_some_and(|t| !t.is_file()) {
            return Err(other("数据库路径不是普通文件，未执行迁移。"));
        }
        Ok(Plan { managed, work })
    }

    pub(crate) fn migrate(home: &NoEndingHome) -> Result<Option<&'static str>> {
        if inspect(home)?.work.is_empty() {
            return Ok(None);
        }
        let _lock = match crate::platform::file_lock::exclusive(&home.access_lock_path()?) {
            Ok(lock) => lock,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                // A resident stdio MCP can hold shared access for its entire
                // lifetime. Never proceed alongside an exclusive Home mover.
                let _shared = home.acquire_access()?;
                let plan = inspect(home)?;
                if plan.work.is_empty() {
                    return Ok(None);
                }
                // Only an intact, unmigrated Home can use the old layout.
                // Optional legacy directories may not have been needed yet.
                if plan.managed
                    || !kind(&home.data_dir)?.is_some_and(|t| t.is_dir())
                    || !kind(&home.db_path)?.is_some_and(|t| t.is_file())
                {
                    return Err(other("档案目录不完整且工作区正在使用，无法安全整理。"));
                }
                return Ok(Some(
                    "工作区正由其他进程共享使用，本次沿用原目录和档案保护，下次启动重试整理。",
                ));
            }
            Err(e) => return Err(e.into()),
        };
        // The layout may have changed while obtaining the lock.
        let Plan { managed, work } = inspect(home)?;
        let vault = home.root.join(NAME);
        let marker = vault.join(".noending-v1");
        if !vault.exists() {
            mkdir(&vault)?
        }
        if !managed {
            fs::File::create_new(marker)?.sync_all()?;
        }
        if !home.runtime_dir.exists() {
            mkdir(&home.runtime_dir)?
        }
        for (src, dest, alias) in work {
            if kind(&src)?.is_none() {
                mkdir(&src)?
            }
            if kind(&dest)?.is_none() {
                symlink(&alias, &dest)?
            }
            if !src.symlink_metadata()?.is_dir() || dest.read_link()? != alias {
                return Err(other("迁移期间档案路径发生变化，未覆盖。"));
            }
            swap(&src, &dest)
                .map_err(|e| other(format!("无法原子迁移 {}，原路径仍可用：{e}", src.display())))?;
        }
        Ok(None)
    }
}

#[cfg(all(target_os = "macos", test))]
mod tests {
    use super::*;
    use crate::workspace::home::NoEndingHome;
    use std::fs;

    #[test]
    fn vault_preserves_legacy_cwd_and_connector_and_refuses_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        for (old, _) in PARTS {
            fs::create_dir_all(root.join(old)).unwrap();
            fs::write(root.join(old).join("sample"), old).unwrap();
        }
        fs::create_dir(root.join("data/desktop-connector")).unwrap();
        fs::write(root.join("data/desktop-connector/ne"), "managed").unwrap();
        if cfg!(debug_assertions) {
            mac::prepare(&home).unwrap();
            assert!(!root.join(NAME).exists());
        }
        let access = home.acquire_access().unwrap();
        assert!(mac::migrate(&home).is_err()); // Missing database.
        std::os::unix::fs::symlink("sample", &home.db_path).unwrap();
        assert!(mac::migrate(&home).is_err()); // Redirected database.
        drop(access);
        assert!(mac::migrate(&home).is_err()); // Also refuse an exclusive move.
        assert!(!root.join(NAME).exists());
        let access = home.acquire_access().unwrap();
        fs::remove_file(&home.db_path).unwrap();
        drop(crate::storage::Db::open(&home.db_path).unwrap());
        assert!(mac::migrate(&home).unwrap().is_some());
        assert_eq!(
            fs::read_to_string(home.data_dir.join("sample")).unwrap(),
            "data"
        );
        drop(access);
        let moving =
            crate::platform::file_lock::exclusive(&home.access_lock_path().unwrap()).unwrap();
        assert!(mac::migrate(&home).is_err());
        drop(moving);
        assert!(!root.join(NAME).exists());
        // Simulate a previous interruption before a single exchange.
        let vault = root.join(NAME);
        fs::create_dir(&vault).unwrap();
        fs::write(vault.join(".noending-v1"), "").unwrap();
        std::os::unix::fs::symlink("vault/agents", vault.join("agents")).unwrap();
        let access = home.acquire_access().unwrap();
        assert!(mac::migrate(&home).is_err());
        drop(access);
        assert!(mac::migrate(&home).unwrap().is_none());
        let _access = home.acquire_access().unwrap();
        assert!(mac::migrate(&home).unwrap().is_none());
        for (old, name) in PARTS {
            let path = root.join(old).join("sample");
            assert_eq!(
                path.canonicalize().unwrap(),
                root.join(NAME).join(name).join("sample")
            );
            assert_eq!(logical(&root, &path.canonicalize().unwrap()), path);
            assert_eq!(fs::read_to_string(path).unwrap(), old);
        }
        assert_eq!(
            fs::read_to_string(root.join("data/desktop-connector/ne")).unwrap(),
            "managed"
        );
        fs::remove_file(root.join("agents")).unwrap();
        fs::create_dir(root.join("agents")).unwrap();
        assert!(mac::migrate(&home).is_err());
        assert_eq!(
            fs::read_to_string(root.join("vault/agents/sample")).unwrap(),
            "agents"
        );
    }
    #[test]
    fn vault_home_move_checks_the_destination_before_materializing_links() {
        use crate::workspace::home::{migrate_data_root, BootstrapPointer, PendingMigration};
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let from = base.join("old");
        let to = base.join("new");
        let home = NoEndingHome::new(from.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        mac::migrate(&home).unwrap();
        fs::write(home.data_dir.join("payload"), b"original").unwrap();
        let pointer_path = base.join("pointer.json");
        let plan = BootstrapPointer {
            current_home: Some(home.root_str()),
            pending_home: Some(to.to_string_lossy().into_owned()),
        };
        plan.save(&pointer_path).unwrap();
        let migration = PendingMigration {
            from,
            to: to.clone(),
            pointer_path: pointer_path.clone(),
        };
        fs::create_dir_all(to.join("runtime")).unwrap();
        for conflict in ["runtime/remote", "data.migrating"] {
            let path = to.join(conflict);
            std::os::unix::fs::symlink("unknown", &path).unwrap();
            assert!(migrate_data_root(&migration).is_err(), "{conflict}");
            assert_eq!(BootstrapPointer::load(&pointer_path).0, plan);
            assert!(home.data_dir.is_symlink());
            assert!(home.runtime_dir.join("remote").is_symlink());
            assert_eq!(
                fs::read(home.data_dir.join("payload")).unwrap(),
                b"original"
            );
            fs::remove_file(path).unwrap();
        }
    }
    #[test]
    fn vault_home_move_transfers_the_contents_not_a_relative_link() {
        use crate::workspace::home::{migrate_data_root, BootstrapPointer, PendingMigration};
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let from = base.join("old");
        let to = base.join("new");
        let home = NoEndingHome::new(from.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        mac::migrate(&home).unwrap();
        fs::write(home.data_dir.join("sentinel"), "db").unwrap();
        fs::write(home.runtime_dir.join("remote/devices.json"), "device").unwrap();
        let pointer_path = base.join("pointer.json");
        BootstrapPointer {
            current_home: Some(home.root_str()),
            pending_home: Some(to.to_string_lossy().into_owned()),
        }
        .save(&pointer_path)
        .unwrap();
        migrate_data_root(&PendingMigration {
            from,
            to: to.clone(),
            pointer_path,
        })
        .unwrap();
        let next = NoEndingHome::new(to.to_str().unwrap(), None).unwrap();
        mac::migrate(&next).unwrap();
        assert_eq!(
            fs::read_to_string(to.join("vault/data/sentinel")).unwrap(),
            "db"
        );
        assert_eq!(
            fs::read_to_string(to.join("runtime/remote/devices.json")).unwrap(),
            "device"
        );
    }

    #[test]
    fn vault_keeps_agent_team_session_and_physical_cwd_identity() {
        use crate::{
            agent,
            domain::AgentTool,
            storage::Db,
            workspace::{path_identity, wiring::WorkspaceLayer},
        };
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(base.join("work").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let roots = crate::skills::Roots {
            home: base.join("user"),
            codex: base.join("user/.codex"),
            claude: base.join("user/.claude"),
            pi: base.join("user/.pi/agent"),
            dsh: base.join("user/.dsh"),
        };
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        agent::prepare_preset_profiles(&db, &home, &layer, &roots).unwrap();
        let first = agent::list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let id = first
            .positions
            .iter()
            .find(|seat| seat.kind == agent::TeamPositionKind::Chief)
            .unwrap()
            .members[0];
        let path = home.root.join("agents").join(id.to_string());
        let path_id = path_identity(path.to_str().unwrap());
        let project = db.get_workspace_path(&path_id).unwrap().unwrap().project_id;
        let session = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "historical",
                None,
                path.to_str(),
                Some(&path_id),
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        drop(db);
        mac::migrate(&home).unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        agent::prepare_preset_profiles(&db, &home, &layer, &roots).unwrap();
        assert_eq!(
            crate::storage::isolated_ingest_root(&db.read()).unwrap(),
            home.root.join("terminal-state")
        );
        let current = agent::list_teams(&db, &home).unwrap().teams.pop().unwrap();
        assert_eq!(first.version.revision, current.version.revision);
        assert_eq!(agent::session_agent_id(&db, &session).unwrap(), Some(id));
        let native = path.canonicalize().unwrap();
        assert_eq!(
            agent::resolve_archive(&db, &home, &project, native.to_str().unwrap()).unwrap(),
            Some(id)
        );
        let same = layer
            .projection()
            .ensure_path_outcome(&db.write(), native.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(same.path.id, path_id);
        let second = agent::create_profile_with_roots(
            &db,
            &home,
            &layer,
            agent::AgentCreate {
                name: "New".into(),
                soul_md: None,
                template: None,
            },
            &roots,
        )
        .unwrap();
        assert_ne!(second.id, project);
        assert_eq!(db.list_workspace_paths().unwrap().len(), 2);
    }
}
