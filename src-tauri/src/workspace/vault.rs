//! The database and device grants have one physical location. Only the
//! desktop retires the previous release's links, after a successful startup.
use super::home::{NoEndingHome, DATA_DIR_NAME, REMOTE_DIR_NAME};
use crate::error::{other, Result};
use std::{fs, io, path::Path};

#[cfg(windows)]
pub(crate) mod windows;
pub(crate) const NAME: &str = "vault";

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(info) => Ok(Some(info)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn redirect(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    m.is_symlink()
}

fn ordinary(path: &Path, dir: bool) -> Result<bool> {
    let Some(m) = metadata(path)? else {
        return Ok(false);
    };
    if redirect(&m) || !(if dir { m.is_dir() } else { m.is_file() }) {
        return Err(other(format!(
            "存储路径类型不符或被重定向：{}",
            path.display()
        )));
    }
    Ok(true)
}

fn directory(path: &Path) -> Result<()> {
    if !ordinary(path, true)? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && ordinary(path, true)? => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

// Never create a second empty database or an empty authorization store next
// to a pre-vault Home. The old tree is not a read/write fallback.
pub(super) fn ensure(home: &NoEndingHome) -> Result<()> {
    let root = &home.root;
    fs::create_dir_all(root)?;
    let vault = root.join(NAME);
    ordinary(&vault, true)?;
    ordinary(&home.runtime_dir, true)?;
    ordinary(&root.join("agents"), true)?;
    ordinary(&root.join(".access"), true)?;
    ordinary(&root.join(".access/lock"), false)?;
    if metadata(&vault.join(".noending-preparing"))?.is_some() {
        return Err(other("存储目录整理尚未完成，已保留原目录。"));
    }
    for (old, dest) in [
        ("data", &home.data_dir),
        ("runtime/remote", &home.remote_dir),
    ] {
        let existed = ordinary(dest, true)?;
        let src = root.join(old);
        if let Some(m) = metadata(&src)? {
            if redirect(&m) {
                if !existed || !managed(&src, dest)? {
                    return Err(other("原存储链接异常，保留原目录并停止打开。"));
                }
            } else if m.is_dir()
                && (if old == "data" {
                    src.join("noending.db").try_exists()?
                } else {
                    fs::read_dir(&src)?.next().is_some()
                })
            {
                return Err(other(format!(
                    "发现未移入 vault 的存储数据，未新建或覆盖：{}",
                    src.display()
                )));
            }
        }
    }
    ordinary(&home.db_path, false)?;
    directory(&vault)?;
    directory(&home.data_dir)?;
    directory(&home.remote_dir)?;
    directory(&home.runtime_dir)
}

fn managed(link: &Path, dest: &Path) -> Result<bool> {
    #[cfg(windows)]
    {
        windows::managed(link, dest)
    }
    #[cfg(not(windows))]
    {
        let target = if dest.ends_with(REMOTE_DIR_NAME) {
            Path::new("../vault/remote")
        } else if dest.ends_with(DATA_DIR_NAME) {
            Path::new(DATA_DIR_NAME)
        } else {
            Path::new("vault/role-templates")
        };
        Ok(link.read_link()? == target && link.canonicalize()? == dest.canonicalize()?)
    }
}

pub(crate) fn retire_links(home: &NoEndingHome) -> Result<()> {
    let vault = home.root.join(NAME);
    let marker = vault.join(".noending-v1");
    if !ordinary(&vault, true)? || !ordinary(&marker, false)? {
        return Ok(());
    }
    ordinary(&home.runtime_dir, true)?;
    let mut links = Vec::new();
    for (old, dest) in [
        ("data", DATA_DIR_NAME),
        ("runtime/remote", REMOTE_DIR_NAME),
        ("role-templates", "vault/role-templates"),
        #[cfg(windows)]
        ("teams", "vault/teams"),
    ] {
        let link = home.root.join(old);
        let dest = home.root.join(dest);
        let Some(m) = metadata(&link)? else { continue };
        if !redirect(&m) {
            continue;
        }
        if !ordinary(&dest, true)? || !managed(&link, &dest)? {
            return Err(other(format!(
                "原目录链接指向异常，已保留：{}",
                link.display()
            )));
        }
        links.push((link, dest))
    }
    for (link, dest) in links {
        if !managed(&link, &dest)? {
            return Err(other("存储链接发生变化，停止清理"));
        }
        // RemoveDirectory unlinks a directory junction without traversing
        // its target. Clearing only the reparse point leaves an empty folder.
        #[cfg(windows)]
        fs::remove_dir(link)?;
        #[cfg(not(windows))]
        fs::remove_file(link)?;
    }
    // A custom template is user data. Only remove an empty former store
    // or the exact initialization flag left by the built-in templates.
    let templates = vault.join("role-templates");
    if ordinary(&templates, true)? {
        let flag = templates.join(".presets-initialized");
        if let Some(m) = metadata(&flag)? {
            if m.is_file()
                && !redirect(&m)
                && m.len() == 2
                && fs::read(&flag)? == b"1\n"
                && fs::read_dir(&templates)?.count() == 1
            {
                fs::remove_file(flag)?
            }
        }
        if fs::read_dir(&templates)?.next().is_none() {
            fs::remove_dir(templates)?
        }
    }
    fs::remove_file(marker)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Db;

    fn home(root: &Path) -> NoEndingHome {
        NoEndingHome::new(root.to_str().unwrap(), None).unwrap()
    }
    fn link(src: &Path, dest: &Path) {
        #[cfg(windows)]
        junction::create(dest.canonicalize().unwrap(), src).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            if src.ends_with("runtime/remote") {
                Path::new("../vault/remote").to_path_buf()
            } else {
                Path::new("vault").join(dest.file_name().unwrap())
            },
            src,
        )
        .unwrap();
    }
    fn legacy(h: &NoEndingHome) {
        fs::write(h.root.join("vault/.noending-v1"), []).unwrap();
        fs::create_dir(h.root.join("vault/role-templates")).unwrap();
        fs::write(
            h.root.join("vault/role-templates/.presets-initialized"),
            b"1\n",
        )
        .unwrap();
        for (old, new) in [
            ("data", "vault/data"),
            ("runtime/remote", "vault/remote"),
            ("role-templates", "vault/role-templates"),
        ] {
            link(&h.root.join(old), &h.root.join(new));
        }
    }
    #[test]
    fn direct_layout_and_retirement_keep_the_same_storage_and_grants() {
        let temp = tempfile::tempdir().unwrap();
        let h = home(temp.path());
        h.ensure_dirs().unwrap();
        assert_eq!(h.db_path, h.root.join("vault/data/noending.db"));
        assert_eq!(h.remote_dir, h.root.join("vault/remote"));
        let check = || {
            for name in [
                "data",
                "runtime/remote",
                "role-templates",
                "vault/role-templates",
            ] {
                assert!(metadata(&h.root.join(name)).unwrap().is_none(), "{name}");
            }
        };
        check();
        legacy(&h);
        let src = h.root.join("data/noending.db");
        let db = Db::open(&src).unwrap();
        db.set_setting("before", "value").unwrap();
        drop(db);
        for name in [
            "devices.json",
            "clients.json",
            "peers.json",
            "personal-mail.json",
        ] {
            fs::write(h.root.join("runtime/remote").join(name), name).unwrap();
        }
        let agent = h.root.join("agents/test");
        fs::create_dir_all(&agent).unwrap();
        fs::write(agent.join("AGENTS.md"), "user").unwrap();
        h.ensure_dirs().unwrap();
        assert!(src.exists(), "keep the rollback path until startup commits");
        let db = Db::open(&h.db_path).unwrap();
        retire_links(&h).unwrap();
        assert_eq!(db.get_setting("before").unwrap().as_deref(), Some("value"));
        db.set_setting("after", "live").unwrap();
        drop(db);
        h.ensure_dirs().unwrap();
        retire_links(&h).unwrap();
        check();
        let db = Db::open(&h.db_path).unwrap();
        assert_eq!(db.get_setting("after").unwrap().as_deref(), Some("live"));
        assert_eq!(fs::read_to_string(agent.join("AGENTS.md")).unwrap(), "user");
        for name in [
            "devices.json",
            "clients.json",
            "peers.json",
            "personal-mail.json",
        ] {
            assert_eq!(fs::read_to_string(h.remote_dir.join(name)).unwrap(), name);
        }
    }

    #[test]
    fn cleanup_retries_partial_removal_and_keeps_custom_files() {
        let temp = tempfile::tempdir().unwrap();
        let h = home(temp.path());
        h.ensure_dirs().unwrap();
        legacy(&h);
        fs::write(h.root.join("role-templates/user.toml"), "user data").unwrap();
        #[cfg(unix)]
        fs::remove_file(h.root.join("data")).unwrap();
        #[cfg(windows)]
        fs::remove_dir(h.root.join("data")).unwrap();
        h.ensure_dirs().unwrap();
        retire_links(&h).unwrap();
        assert_eq!(
            fs::read_to_string(h.root.join("vault/role-templates/user.toml")).unwrap(),
            "user data"
        );
        assert!(!h.root.join("role-templates").exists());
        assert!(!h.root.join("runtime/remote").exists());
    }

    #[test]
    fn retirement_removes_the_last_marker_and_keeps_the_teams_archive() {
        let root = tempfile::tempdir().unwrap();
        let h = home(root.path());
        h.ensure_dirs().unwrap();
        let marker = h.root.join("vault/.noending-v1");
        fs::write(&marker, []).unwrap();
        let teams = h.root.join("vault/teams");
        fs::create_dir(&teams).unwrap();
        fs::write(teams.join("local.toml"), "keep").unwrap();
        #[cfg(windows)]
        link(&h.root.join("teams"), &teams);
        for _ in 0..2 {
            h.ensure_dirs().unwrap();
            retire_links(&h).unwrap();
            assert!(metadata(&marker).unwrap().is_none());
            assert!(metadata(&h.root.join("teams")).unwrap().is_none());
            assert_eq!(fs::read(teams.join("local.toml")).unwrap(), b"keep");
        }
    }

    #[test]
    fn cleanup_rejects_a_foreign_link_before_unlinking_anything() {
        let root = tempfile::tempdir().unwrap();
        let h = home(root.path());
        h.ensure_dirs().unwrap();
        legacy(&h);
        let foreign = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let link = {
            let path = h.root.join("role-templates");
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(foreign.path(), &path).unwrap();
            path
        };
        #[cfg(windows)]
        let link = {
            fs::create_dir(h.root.join("vault/teams")).unwrap();
            let path = h.root.join("teams");
            junction::create(foreign.path(), &path).unwrap();
            path
        };
        assert!(retire_links(&h).is_err());
        assert!(h.root.join("vault/.noending-v1").is_file());
        assert_eq!(
            link.canonicalize().unwrap(),
            foreign.path().canonicalize().unwrap()
        );
        assert!(h.root.join("data").is_dir());
        assert!(h.root.join("runtime/remote").is_dir());
    }

    #[test]
    fn never_follow_redirects_or_initialize_a_parallel_database() {
        let temp = tempfile::tempdir().unwrap();
        let h = home(temp.path());
        fs::create_dir(h.root.join("data")).unwrap();
        fs::write(h.root.join("data/noending.db"), "keep").unwrap();
        assert!(h.ensure_dirs().is_err());
        assert!(!h.db_path.exists());
        assert_eq!(fs::read(h.root.join("data/noending.db")).unwrap(), b"keep");
        let dst = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let h = home(other.path());
        #[cfg(unix)]
        std::os::unix::fs::symlink(dst.path(), h.root.join("vault")).unwrap();
        #[cfg(windows)]
        junction::create(dst.path(), h.root.join("vault")).unwrap();
        assert!(h.ensure_dirs().is_err());
        assert!(fs::read_dir(dst.path()).unwrap().next().is_none());
    }
}
