// The absence of a checkout never authorizes a Git mutation. Prove that all
// three claims have disappeared before releasing only our database binding.
use super::*;

const REGISTERED: &str = "目录已缺失，Git 仍登记此工作树或分支，请核对后重试";
const LEFTOVER: &str = "目录已移除，本地分支仍存在，请核对提交和分支归属";
const UNKNOWN: &str = "无法确认工作树已在外部移除，请检查仓库和目录权限";

pub(super) fn category(reason: &str) -> Option<&'static str> {
    match reason {
        REGISTERED => Some("registered"),
        LEFTOVER => Some("branch"),
        UNKNOWN => Some("unavailable"),
        FOREIGN => Some("replaced"),
        _ => None,
    }
}

pub(crate) fn checkout_identity(path: &Path) -> Result<String> {
    let marker = path.join(".git");
    let meta = marker.symlink_metadata()?;
    if !meta.is_file() {
        return Err(other(FOREIGN));
    }
    let id = crate::adapters::file_identity(&marker);
    if id.is_empty() {
        return Err(other(FOREIGN));
    }
    // A filesystem can reuse the inode after an external removal.
    let birth = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|t| t.as_nanos())
        .unwrap_or_default();
    Ok(format!("{id}:{birth}"))
}

pub(crate) fn verify_identity(path: &Path, expected: Option<&str>) -> Result<()> {
    if let Some(expected) = expected {
        if checkout_identity(path)? != expected {
            return Err(other(FOREIGN));
        }
    }
    Ok(())
}

fn absent(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_symlink() => Err(other(FOREIGN)),
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(_) => Err(other(UNKNOWN)),
    }
}

pub(crate) fn externally_removed(
    repo: &Path,
    path: &Path,
    branch: &str,
    base: &str,
) -> Result<bool> {
    if !absent(path)? {
        return Ok(false);
    }
    let git = Git::locate()?;
    let repo = physical_dir(repo)?;
    let path = destination(&repo, path, branch, base)?;
    let parent = path.parent().ok_or_else(|| other(FOREIGN))?;
    if !absent(parent)? {
        physical_dir(parent)?;
    }
    let original = git.checkout(&repo)?;
    check_operation(&original.admin)?;
    check_ref_lock(&original.common, branch)?;
    if git.commit(&repo, base)? != base {
        return Err(other(FOREIGN));
    }
    let checked = |args: &[&str]| -> Result<Vec<u8>> {
        let (code, out, warning) = run(
            git.command(&repo).args(args),
            super::super::resolver::GIT_TIMEOUT_SECS,
            UNKNOWN,
        )?;
        if code != 0 || warning {
            return Err(other(UNKNOWN));
        }
        Ok(out)
    };
    let listing = checked(&["worktree", "list", "--porcelain", "-z"])?;
    if !listing.starts_with(b"worktree ") || !listing.ends_with(&[0, 0]) {
        return Err(other(UNKNOWN));
    }
    let reference = format!("refs/heads/{branch}");
    for field in listing.split(|b| *b == 0) {
        if let Some(raw) = field.strip_prefix(b"worktree ") {
            let name = std::str::from_utf8(raw).map_err(|_| other(UNKNOWN))?;
            let registered = normalize_external_path(Path::new(name));
            if utf8(&registered)?.eq_ignore_ascii_case(utf8(&path)?) {
                return Err(other(REGISTERED));
            }
        }
        if field
            .strip_prefix(b"branch ")
            .is_some_and(|s| s.eq_ignore_ascii_case(reference.as_bytes()))
        {
            return Err(other(REGISTERED));
        }
    }
    let refs = checked(&["for-each-ref", "--format=%(refname)", "refs/heads/"])?;
    if refs
        .split(|b| *b == b'\n')
        .any(|r| r.eq_ignore_ascii_case(reference.as_bytes()))
        || !absent(&original.common.join(&reference))?
    {
        return Err(other(LEFTOVER));
    }
    if !absent(&path)? {
        return Err(other(FOREIGN));
    }
    Ok(true)
}

// A merge receipt proves only this source commit reached the original target.
// The base, branch name, or the mere disappearance of a directory proves none of that.
pub(crate) fn contains_receipt(repo: &Path, target: &str, head: &str) -> Result<bool> {
    if !valid_oid(head) {
        return Err(other(UNKNOWN));
    }
    let git = Git::locate()?;
    let tip = git.tip(repo, target)?;
    let (code, _, warning) = run(
        git.command(repo)
            .args(["merge-base", "--is-ancestor", head, &tip]),
        super::super::resolver::GIT_TIMEOUT_SECS,
        UNKNOWN,
    )?;
    match (code, warning) {
        (0, false) => Ok(true),
        (1, false) => Ok(false),
        _ => Err(other(UNKNOWN)),
    }
}
