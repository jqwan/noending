//! A desktop-only, explicit snapshot of a self-contained app distribution.
//! Registration owns the temp directory until the catalog transaction succeeds.
use cap_std::fs::Dir;
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

fn copy_tree(
    root: &Dir,
    dest: &Path,
    depth: u32,
    budget: &mut u64,
    left: &mut usize,
) -> io::Result<()> {
    if depth > 32 {
        return Err(io::Error::other("应用目录层级过深"));
    }
    for item in root.entries()? {
        let item = item?;
        let name = item.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let target = dest.join(&name);
        let kind = item.file_type()?;
        *left = left
            .checked_sub(1)
            .ok_or_else(|| io::Error::other("请先打包应用，目录超过 10000 项"))?;
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy_tree(&root.open_dir(name)?, &target, depth + 1, budget, left)?;
        } else if kind.is_file() {
            let file = root.open(name)?.into_std();
            let permissions = file.metadata()?.permissions();
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            let size = io::copy(&mut file.take(*budget + 1), &mut out)?;
            *budget = budget
                .checked_sub(size)
                .ok_or_else(|| io::Error::other("应用副本超过 256 MiB，请使用已有目录"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                out.set_permissions(fs::Permissions::from_mode(
                    0o600 | (permissions.mode() & 0o100),
                ))?;
            }
            #[cfg(not(unix))]
            let _ = permissions;
        } else {
            return Err(io::Error::other(
                "独立副本不能包含链接或特殊文件，请选择打包后的目录",
            ));
        }
    }
    Ok(())
}

pub(crate) fn prepare(home: &Path, source: &Path) -> io::Result<tempfile::TempDir> {
    let src = source.canonicalize()?;
    let home = home.canonicalize()?;
    if !source.is_absolute() || home.starts_with(&src) || src.starts_with(home.join("vault")) {
        return Err(io::Error::other("请选择独立的应用目录"));
    }
    let apps = home.join("apps");
    fs::create_dir_all(&apps)?;
    if apps.symlink_metadata()?.file_type().is_symlink() || apps.canonicalize()?.starts_with(&src) {
        return Err(io::Error::other("应用目录不能指向存放副本的位置"));
    }
    let copy = tempfile::Builder::new().prefix("app-").tempdir_in(&apps)?;
    let input = Dir::open_ambient_dir(src, cap_std::ambient_authority())?;
    let mut bytes = 256 * 1024 * 1024;
    let mut left = 10_000;
    copy_tree(&input, copy.path(), 0, &mut bytes, &mut left)?;
    if left == 10_000 {
        return Err(io::Error::other("目录没有可复制的文件"));
    }
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_survives_source_removal_and_excludes_hidden_entries() {
        let home = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        fs::write(src.path().join("index.html"), "preview").unwrap();
        fs::write(src.path().join(".env"), "fixture").unwrap();
        let dest = prepare(home.path(), src.path()).unwrap();
        drop(src);
        assert_eq!(
            fs::read_to_string(dest.path().join("index.html")).unwrap(),
            "preview"
        );
        assert!(!dest.path().join(".env").exists());
        assert!(prepare(home.path(), home.path()).is_err());
    }
}
