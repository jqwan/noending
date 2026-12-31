//! Local Git operations for task checkouts. The caller owns the project,
//! dispatch and session checks. Never adopt or recursively delete a directory.
use crate::{
    error::{other, Result},
    platform::{exec_resolver::resolve_executable, paths::normalize_external_path},
};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

mod branches;
mod delivery;
pub(super) use delivery::Delivery;
mod reconcile;
pub(crate) use reconcile::{
    checkout_identity, contains_receipt, externally_removed, verify_identity,
};

// First observation of a busy checkout or temporary residue. Recheck before alerting.
pub(super) const WAITING: &str = "等待复查目录占用";
pub(super) fn category(reason: &str) -> &'static str {
    reconcile::category(reason).unwrap_or_else(|| cleanup_status(reason))
}
pub(super) use branches::tracked_changes;
#[cfg(test)]
use branches::MergeResult;
pub(crate) use branches::{branch_tip, compare, dirty, merge};

// One wake-up flag for local merges. External merges are found by the
// periodic pass even when the default branch is updated outside NoEnding.
static RECHECK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) fn request_recheck() {
    RECHECK.store(true, std::sync::atomic::Ordering::Release);
}
pub(crate) fn take_recheck() -> bool {
    RECHECK.swap(false, std::sync::atomic::Ordering::AcqRel)
}

const RESERVED: &str = ".noending-worktrees";
const LIMIT: usize = 8 * 1024 * 1024;
const FOREIGN: &str = "工作树目录或 Git 归属已变更，已停止操作";
pub(super) const INCOMPLETE: &str = "交付不完整，开发目录仍有未提交修改";
pub(super) const DIRTY: &str = "工作树有未提交修改，请先核对文件";
const RESIDUAL: &str = "工作树有未跟踪或忽略的文件，已保留目录";
pub(super) const PENDING: &str = "尚未确认提交已合入原目标或仓库默认分支";
pub(super) const IN_USE: &str = "目录仍有关联会话、终端或子目录";
pub(super) const CHILD: &str = "仍有未回收的事项工作树";
const BUSY: &str = "工作树仍被进程占用或无法核实占用，请关闭相关终端和编辑器后重试";

// Persist the existing reason, project a compact label only at the UI boundary.
// Labels are never used to grant permission to remove a checkout.
pub(super) fn cleanup_status(reason: &str) -> &'static str {
    match reason {
        PENDING => "pending_merge",
        INCOMPLETE => "incomplete",
        DIRTY => "modified",
        RESIDUAL => "residual",
        BUSY | IN_USE | CHILD => "occupied",
        _ => "blocked",
    }
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .filter(|s| !s.contains(['\n', '\r']))
        .ok_or_else(|| other("工作树路径编码无效或包含换行"))
}

fn physical_dir(path: &Path) -> Result<PathBuf> {
    let actual = normalize_external_path(&path.canonicalize()?);
    if !path.is_absolute()
        || !actual.is_dir()
        || actual != normalize_external_path(path)
        || path.components().any(|c| c == Component::ParentDir)
    {
        return Err(other(FOREIGN));
    }
    Ok(actual)
}

fn valid_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit())
}

// Compute the same path while planning and at checkout time. Never join an
// arbitrary ref to the filesystem: only the original, single-segment names
// may use the old directory layout.
pub(crate) fn task_path(repo: &Path, branch: &str) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    if !repo.is_absolute() || repo.components().any(|c| c == Component::ParentDir) {
        return Err(other(FOREIGN));
    }
    let repo = normalize_external_path(repo);
    let parent = repo.parent().ok_or_else(|| other(FOREIGN))?.join(RESERVED);
    if parent == repo {
        return Err(other(FOREIGN));
    }
    validate_branch(branch)?;
    let dir = match branch.strip_prefix("noending/") {
        Some(name)
            if name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) =>
        {
            name.to_owned()
        }
        _ => format!("task-{:x}", Sha256::digest(branch.as_bytes())),
    };
    Ok(parent.join(dir))
}

// Reject revision shorthand, options and invalid path components even before
// Git is available. Git validates the actual ref again at the operation boundary.
fn validate_branch(branch: &str) -> Result<()> {
    if branch.is_empty()
        || branch.starts_with('-')
        || branch == "@"
        || branch.eq_ignore_ascii_case("HEAD")
        || branch.ends_with('.')
        || branch.contains("..")
        || branch.contains("@{")
        || branch
            .bytes()
            .any(|b| b <= b' ' || b == 127 || b"~^:?*[\\".contains(&b))
        || branch
            .split('/')
            .any(|name| name.is_empty() || name.starts_with('.') || name.ends_with(".lock"))
    {
        return Err(other("无效的本地分支名称"));
    }
    Ok(())
}

fn destination(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<PathBuf> {
    if path.components().any(|c| c == Component::ParentDir) || !valid_oid(base) {
        return Err(other(FOREIGN));
    }
    let expected = task_path(repo, branch)?;
    if normalize_external_path(path) != expected {
        return Err(other("工作树路径与任务分支不匹配"));
    }
    let parent = expected.parent().unwrap();
    if parent.try_exists()? {
        physical_dir(parent)?;
    }
    Ok(expected)
}

// Git output can contain arbitrary file names. Drain both pipes concurrently,
// bound memory, and never treat a truncated listing as evidence for removal.
fn run(cmd: &mut Command, seconds: u64, reason: &str) -> Result<(i32, Vec<u8>, bool)> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| other(reason))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut data = Vec::new();
        (&mut stdout)
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut data)?;
        std::io::copy(&mut stdout, &mut std::io::sink())?;
        Ok::<_, std::io::Error>(data)
    });
    let err = std::thread::spawn(move || std::io::copy(&mut stderr, &mut std::io::sink()));
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                #[cfg(target_os = "macos")]
                // SAFETY: the unreaped child leads the private process group created above.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(other(format!("{reason}（命令超时或无法确认退出）")));
            }
        }
    };
    let data = out.join().map_err(|_| other(reason))??;
    let diagnostic = err.join().map_err(|_| other(reason))?? > 0;
    if data.len() > LIMIT {
        return Err(other("工作树检查结果过大，无法安全处理"));
    }
    Ok((
        status.code().ok_or_else(|| other(reason))?,
        data,
        diagnostic,
    ))
}

struct Git(PathBuf);

impl Git {
    fn locate() -> Result<Self> {
        resolve_executable("git")
            .filter(|p| {
                p.is_absolute()
                    && (!cfg!(windows)
                        || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
            })
            .map(Self)
            .ok_or_else(|| other("找不到本机 Git"))
    }

    fn command(&self, cwd: &Path) -> Command {
        let mut cmd = Command::new(&self.0);
        // In particular, a parent process may have exported GIT_DIR,
        // GIT_INDEX_FILE, command-line config or alternate object stores.
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                cmd.env_remove(key);
            }
        }
        cmd.stdin(Stdio::null())
            .current_dir(cwd)
            .envs(super::resolver::GIT_ENV)
            .env("GIT_CEILING_DIRECTORIES", cwd.parent().unwrap_or(cwd))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["--no-pager", "--literal-pathspecs"])
            // A regular executable cannot contain hook files.
            .arg("-c")
            .arg(format!("core.hooksPath={}", self.0.display()));
        for setting in [
            "core.fsmonitor=false",
            "core.untrackedCache=false",
            "submodule.recurse=false",
            "gc.auto=0",
            "maintenance.auto=false",
            "log.showSignature=false",
            "color.ui=false",
        ] {
            cmd.args(["-c", setting]);
        }
        cmd
    }

    fn bytes(&self, cwd: &Path, args: &[&str], reason: &str) -> Result<Vec<u8>> {
        let timeout = match args {
            ["worktree", "add" | "remove", ..] | ["merge" | "merge-tree" | "rev-list", ..] => 60,
            _ => super::resolver::GIT_TIMEOUT_SECS,
        };
        let (code, bytes, _) = run(self.command(cwd).args(args), timeout, reason)?;
        if code != 0 {
            return Err(other(reason));
        }
        Ok(bytes)
    }

    fn text(&self, cwd: &Path, args: &[&str], reason: &str) -> Result<String> {
        let bytes = self.bytes(cwd, args, reason)?;
        let text = String::from_utf8(bytes).map_err(|_| other(reason))?;
        Ok(text.trim_end_matches(['\r', '\n']).to_owned())
    }

    fn config(&self, dir: &Path, merging: bool) -> Result<()> {
        let keys = self.bytes(
            dir,
            &["config", "--no-includes", "--null", "--name-only", "--list"],
            "无法读取 Git 配置",
        )?;
        for key in keys.split(|c| *c == 0) {
            let name = String::from_utf8_lossy(key).to_ascii_lowercase();
            if name.starts_with("filter.")
                || name.starts_with("includeif.")
                || (merging
                    && ((name.starts_with("merge.") && name.ends_with(".driver"))
                        || (name.starts_with("branch.") && name.ends_with(".mergeoptions"))
                        || (name.starts_with("gpg.") && name.ends_with(".program"))))
                || matches!(
                    name.as_str(),
                    "include.path"
                        | "core.worktree"
                        | "extensions.partialclone"
                        | "core.alternaterefscommand"
                )
            {
                return Err(other(
                    "仓库使用外部处理程序、配置引用、重定向或部分克隆，无法自动管理工作树",
                ));
            }
        }
        Ok(())
    }

    fn repository(&self, dir: &Path) -> Result<(PathBuf, PathBuf)> {
        let marker = dir.join(".git");
        let meta = marker
            .symlink_metadata()
            .map_err(|_| other("请选择已有提交的 Git 仓库根目录"))?;
        if !(meta.is_dir() || meta.is_file()) {
            return Err(other(FOREIGN));
        }
        self.config(dir, false)?;
        let info = self.text(
            dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
            ],
            FOREIGN,
        )?;
        let mut lines = info.lines();
        let mut next = || physical_dir(Path::new(lines.next().ok_or_else(|| other(FOREIGN))?));
        let root = next()?;
        let admin = next()?;
        let common = next()?;
        if root != dir || lines.next().is_some() || !common.ends_with(".git") {
            return Err(other(FOREIGN));
        }
        if admin == common {
            if !meta.is_dir() || common != marker {
                return Err(other(FOREIGN));
            }
        } else {
            let main = common.parent().ok_or_else(|| other(FOREIGN))?;
            if admin.parent() != Some(common.join("worktrees").as_path())
                || !super::archive_git::linked(main, &dir.canonicalize()?)
            {
                return Err(other(FOREIGN));
            }
        }
        Ok((admin, common))
    }

    fn checkout(&self, dir: &Path) -> Result<Checkout> {
        let (admin, common) = self.repository(dir)?;
        let full = self.text(
            dir,
            &["symbolic-ref", "--no-recurse", "--quiet", "HEAD"],
            "当前 HEAD 已分离，请先切换到本地分支",
        )?;
        let branch = full
            .strip_prefix("refs/heads/")
            .ok_or_else(|| other(FOREIGN))?
            .to_owned();
        let head = self.tip(dir, &branch)?;
        Ok(Checkout {
            admin,
            common,
            head,
            branch,
        })
    }

    fn commit(&self, repo: &Path, rev: &str) -> Result<String> {
        let sha = self.text(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{rev}^{{commit}}"),
            ],
            "无法确认提交，仓库可能尚无提交或本机缺少基准提交",
        )?;
        if !valid_oid(&sha) {
            return Err(other("无法核实 Git 提交"));
        }
        Ok(sha)
    }
}

struct Checkout {
    common: PathBuf,
    admin: PathBuf,
    head: String,
    branch: String,
}

pub(crate) fn inspect(repo: &Path) -> Result<(String, String)> {
    let source = Git::locate()?.checkout(&physical_dir(repo)?)?;
    Ok((source.head, source.branch))
}

pub(crate) fn create(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    add(repo, path, branch, base, false)
}

#[cfg(test)]
pub(crate) fn attach(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    add(repo, path, branch, base, true)
}

fn add(repo: &Path, path: &Path, branch: &str, base: &str, existing: bool) -> Result<()> {
    let git = Git::locate()?;
    let repo = physical_dir(repo)?;
    let path = destination(&repo, path, branch, base)?;
    let source = git.checkout(&repo)?;
    git.bytes(
        &repo,
        &["check-ref-format", &format!("refs/heads/{branch}")],
        "无效的本地分支名称",
    )?;
    if git.commit(&repo, base)? != base {
        return Err(other("基准不是本机完整提交，请先同步仓库"));
    }
    let expected = if existing {
        let tip = git.tip(&repo, branch)?;
        if branch_checkout(&git, &repo, branch)?.is_some() {
            return Err(other("该分支已在其他工作树中检出"));
        }
        check_base(&git, &repo, base, &tip)?;
        tip
    } else {
        base.to_owned()
    };
    let parent = path.parent().unwrap();
    if !parent.try_exists()? {
        match fs::create_dir(parent) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    physical_dir(parent)?;
    if path.symlink_metadata().is_ok() || path.try_exists()? {
        return Err(other("工作树路径已存在，不能复用或覆盖"));
    }
    let dir = utf8(&path)?;
    let args: &[&str] = if existing {
        &["worktree", "add", "--no-guess-remote", "--", dir, branch]
    } else {
        &[
            "worktree",
            "add",
            "--no-track",
            "-b",
            branch,
            "--",
            dir,
            base,
        ]
    };
    git.bytes(
        &repo,
        args,
        "无法创建工作树，请检查分支冲突、磁盘空间和目录权限",
    )?;
    let created = checked(&git, &source, &path, branch, base)?;
    if created.head != expected {
        return Err(other("创建期间分支提交已变更，请核实工作树"));
    }
    Ok(())
}

fn checked(
    git: &Git,
    source: &Checkout,
    path: &Path,
    branch: &str,
    base: &str,
) -> Result<Checkout> {
    let work = git.checkout(&physical_dir(path)?)?;
    if work.common != source.common
        || work.admin == source.admin
        || work.admin == work.common
        || work.branch != branch
    {
        return Err(other(FOREIGN));
    }
    check_base(git, path, base, &work.head)?;
    Ok(work)
}

fn check_base(git: &Git, path: &Path, base: &str, head: &str) -> Result<()> {
    if !valid_oid(base) || base.len() != head.len() || git.commit(path, base)? != base {
        return Err(other("无法确认工作树基准提交"));
    }
    git.bytes(
        path,
        &["merge-base", "--is-ancestor", base, head],
        "工作树已偏离原基准，无法安全复用或清理",
    )?;
    Ok(())
}

// Registered user checkouts may be the main checkout or any linked
// directory. They are never candidates for managed directory removal.
pub(crate) fn verify_root(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    let git = Git::locate()?;
    let (_, common) = git.repository(&physical_dir(repo)?)?;
    let path = physical_dir(path)?;
    let work = git.checkout(&path)?;
    if work.common != common || work.branch != branch {
        return Err(other(FOREIGN));
    }
    check_base(&git, &path, base, &work.head)
}

pub(crate) fn verify(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    let git = Git::locate()?;
    let repo = physical_dir(repo)?;
    let path = destination(&repo, path, branch, base)?;
    checked(&git, &git.checkout(&repo)?, &path, branch, base)?;
    Ok(())
}

// A worktree's private Git directory is removed with it. Do not discard an
// interrupted operation, private refs, a lock or an unfamiliar local file.
fn check_admin(admin: &Path) -> Result<()> {
    let mut dirs = vec![admin.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            #[cfg(windows)]
            check_handle(&path)?;
            let relative = path.strip_prefix(admin).map_err(other)?;
            let kind = entry.file_type()?;
            if kind.is_dir() && (relative == Path::new("logs") || relative.starts_with("refs")) {
                dirs.push(path);
            } else if !kind.is_file()
                || ![
                    "HEAD",
                    "ORIG_HEAD",
                    "logs/HEAD",
                    "index",
                    "commondir",
                    "gitdir",
                    "COMMIT_EDITMSG",
                    "FETCH_HEAD",
                ]
                .iter()
                .any(|name| relative == Path::new(name))
            {
                return Err(other(
                    "工作树存在锁、进行中的 Git 操作或额外管理文件，请先核实",
                ));
            }
        }
    }
    Ok(())
}

// A Windows process holds its working directory open without sharing delete
// access. Test for incompatible handles before Git removes even the first file.
#[cfg(windows)]
fn check_handle(path: &Path) -> Result<()> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT,
    };
    if path.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(other(FOREIGN));
    }
    fs::OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| other(BUSY))?;
    Ok(())
}

fn idle(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        // lsof also reports a cwd with no open file. A failed traversal can
        // return exit 1 just like "no matches", but carries a diagnostic.
        let (code, matches, warnings) = run(
            Command::new("/usr/sbin/lsof")
                .stdin(Stdio::null())
                .args(["-nP", "-Fp", "+D"])
                .arg(path),
            12,
            BUSY,
        )?;
        if code != 1 || !matches.is_empty() || warnings {
            return Err(other(BUSY));
        }
    }
    #[cfg(windows)]
    check_handle(path)?;
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        for entry in fs::read_dir("/proc")? {
            let proc = entry?.path();
            if proc
                .join("cwd")
                .read_link()
                .is_ok_and(|p| p.starts_with(path))
                || fs::read_dir(proc.join("fd")).is_ok_and(|entries| {
                    entries
                        .flatten()
                        .any(|e| e.path().read_link().is_ok_and(|p| p.starts_with(path)))
                })
            {
                return Err(other(BUSY));
            }
        }
    }
    Ok(())
}

fn status_clean(git: &Git, path: &Path) -> Result<()> {
    let status = git.bytes(
        path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
        DIRTY,
    )?;
    // Porcelain lists tracked changes before untracked and ignored paths.
    // Never delete the latter, including caches that appear reproducible.
    if !status.is_empty() {
        return Err(other(
            if status.starts_with(b"?? ") || status.starts_with(b"!! ") {
                RESIDUAL
            } else {
                DIRTY
            },
        ));
    }
    Ok(())
}

fn checked_index(git: &Git, path: &Path) -> Result<Vec<u8>> {
    let index = git.bytes(path, &["ls-files", "-v", "--stage", "-z"], DIRTY)?;
    for entry in index.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        if !entry.starts_with(b"H ")
            || entry.starts_with(b"H 160000 ")
            || !entry
                .split(|b| *b == b'\t')
                .next()
                .is_some_and(|h| h.ends_with(b" 0"))
        {
            return Err(other("工作树含子模块、冲突或跳过检查的文件，请手动核实"));
        }
    }
    Ok(index)
}

fn clean(git: &Git, path: &Path, head: &str) -> Result<()> {
    check_tree(git, path, head, false).map(|_| ())
}

fn check_tree(git: &Git, path: &Path, head: &str, allow_root_tmp: bool) -> Result<Option<PathBuf>> {
    status_clean(git, path)?;
    // A clean porcelain result alone misses assume-unchanged, skip-worktree,
    // empty directories and special files. Match the entire physical tree.
    let index = checked_index(git, path)?;
    let mut expected = HashSet::from([PathBuf::from(".git")]);
    for entry in index.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let (_, name) = std::str::from_utf8(entry)
            .map_err(other)?
            .split_once('\t')
            .ok_or_else(|| other(DIRTY))?;
        let file = Path::new(name);
        for p in file.ancestors().take_while(|p| !p.as_os_str().is_empty()) {
            if !expected.insert(p.to_owned()) {
                break;
            }
        }
    }
    let mut scratch = None;
    let mut dirs = vec![path.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let p = entry.path();
            let relative = p.strip_prefix(path).map_err(other)?;
            if !expected.remove(relative) {
                // Git status omits empty directories. Defer the one known
                // exception until all checkout and identity checks pass.
                if allow_root_tmp && relative == Path::new(".tmp") && entry.file_type()?.is_dir() {
                    scratch = Some(p);
                    continue;
                }
                return Err(other(RESIDUAL));
            }
            #[cfg(windows)]
            check_handle(&p)?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(p);
            } else if !(kind.is_file() || kind.is_symlink()) {
                return Err(other(DIRTY));
            }
        }
    }
    if !expected.is_empty() {
        return Err(other(DIRTY));
    }
    verify_contents(git, path, head)?;
    Ok(scratch)
}

fn remove_empty_tmp(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata().map_err(|_| other(RESIDUAL))?;
    if !meta.is_dir() {
        return Err(other(RESIDUAL));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(other(RESIDUAL));
        }
        check_handle(path)?;
    }
    // Let the filesystem enforce emptiness at removal, including empty
    // subdirectories and ignored files created since the last status.
    fs::remove_dir(path).map_err(|_| other(RESIDUAL))
}

fn verify_contents(git: &Git, path: &Path, head: &str) -> Result<()> {
    // Rehash against a fresh index. The original index can cache stale
    // metadata (same size and timestamp), so never refresh it in place.
    let tmp = tempfile::tempdir()?;
    for args in [["read-tree", head], ["update-index", "--really-refresh"]] {
        let (code, _, _) = run(
            git.command(path)
                .env("GIT_INDEX_FILE", tmp.path().join("index"))
                .args(args),
            60,
            DIRTY,
        )?;
        if code != 0 {
            return Err(other(DIRTY));
        }
    }
    Ok(())
}

// origin/HEAD identifies the default branch, but only a verified *local*
// branch can protect the commits. Never infer it from a name or a checkout.
fn default_branch(git: &Git, repo: &Path) -> Option<String> {
    let reference = git
        .text(
            repo,
            &[
                "symbolic-ref",
                "--quiet",
                "--no-recurse",
                "refs/remotes/origin/HEAD",
            ],
            "无法确认默认分支",
        )
        .ok()?;
    let name = reference.strip_prefix("refs/remotes/origin/")?;
    validate_branch(name).ok()?;
    Some(name.to_owned())
}

// Try the intended target first. One and the same candidate must retain HEAD
// and all commits whose reflogs would disappear along with the checkout.
fn landing(
    git: &Git,
    repo: &Path,
    branch: &str,
    target: &str,
    head: &str,
    history: &[&str],
) -> Result<Option<(String, String)>> {
    if branch.eq_ignore_ascii_case(target) {
        return Err(other("原目标分支与临时分支相同"));
    }
    let default = default_branch(git, repo);
    if default
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case(branch))
    {
        return Err(other("默认分支不能作为临时分支清理"));
    }
    let mut head_only = false;
    let mut found = false;
    let reason = "工作树历史中存在无法确认已合并的提交，请先核实";
    'candidate: for name in
        std::iter::once(target).chain(default.as_deref().filter(|n| *n != target))
    {
        let Ok(tip) = git.tip(repo, name) else {
            continue;
        };
        found = true;
        let (code, _, _) = run(
            git.command(repo)
                .args(["merge-base", "--is-ancestor", head, &tip]),
            super::resolver::GIT_TIMEOUT_SECS,
            reason,
        )?;
        match code {
            0 => (),
            1 => continue,
            _ => return Err(other(reason)),
        }
        for batch in history.chunks(128) {
            let mut args = vec!["rev-list", "--max-count=1"];
            args.extend_from_slice(batch);
            args.extend(["--not", &tip, "--"]);
            if !git.bytes(repo, &args, reason)?.is_empty() {
                head_only = true;
                continue 'candidate;
            }
        }
        return Ok(Some((name.to_owned(), tip)));
    }
    if head_only {
        return Err(other(reason));
    }
    if !found {
        return Err(other("无法核实原目标或仓库默认分支"));
    }
    Ok(None)
}

// Non-destructive preview only. Cleanup always repeats the decision with
// the live checkout, private history and an atomic ref check.
pub(super) fn merged_into(
    repo: &Path,
    branch: &str,
    target: &str,
    head: &str,
) -> Result<Option<String>> {
    let git = Git::locate()?;
    Ok(landing(&git, &physical_dir(repo)?, branch, target, head, &[])?.map(|(name, _)| name))
}

fn merged(git: &Git, path: &Path, work: &Checkout, target: &str) -> Result<(String, String)> {
    let mut history = HashSet::new();
    let reason = "无法核实工作树提交历史";
    for name in ["HEAD", &format!("refs/heads/{}", work.branch)] {
        let log = git.text(path, &["reflog", "show", "--format=%H", name], reason)?;
        for sha in log.lines() {
            if !valid_oid(sha) {
                return Err(other(reason));
            }
            if sha != work.head {
                history.insert(sha.to_owned());
            }
        }
    }
    let commits: Vec<_> = history.iter().map(String::as_str).collect();
    landing(git, path, &work.branch, target, &work.head, &commits)?.ok_or_else(|| other(PENDING))
}

// Use the machine-readable NUL format. A path with spaces or a newline
// must not be interpreted as another record. A stale/ambiguous checkout is
// still a claim on the branch and must never cause a second checkout.
fn branch_checkout(git: &Git, repo: &Path, branch: &str) -> Result<Option<PathBuf>> {
    let list = git.bytes(repo, &["worktree", "list", "--porcelain", "-z"], FOREIGN)?;
    let needle = format!("branch refs/heads/{branch}");
    let mut path = None;
    let mut found = None;
    for field in list.split(|b| *b == 0) {
        if field.is_empty() {
            path = None;
        } else if let Some(value) = field.strip_prefix(b"worktree ") {
            path = Some(value);
        } else if field.eq_ignore_ascii_case(needle.as_bytes()) {
            if field != needle.as_bytes() || found.is_some() {
                return Err(other("目标分支存在多个检出或名称冲突，请核对工作树"));
            }
            let name = std::str::from_utf8(path.ok_or_else(|| other(FOREIGN))?).map_err(other)?;
            found = Some(normalize_external_path(Path::new(name)));
        }
    }
    Ok(found)
}

fn check_ref_lock(common: &Path, branch: &str) -> Result<()> {
    validate_branch(branch)?;
    if common
        .join(format!("refs/heads/{branch}.lock"))
        .try_exists()?
        || common.join("packed-refs.lock").try_exists()?
    {
        return Err(other("仓库正在更新分支，请稍后重试"));
    }
    Ok(())
}

fn check_operation(admin: &Path) -> Result<()> {
    for state in [
        "index.lock",
        "HEAD.lock",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_LOG",
    ] {
        if admin.join(state).try_exists()? {
            return Err(other("原仓库存在进行中的 Git 操作，请稍后重试"));
        }
    }
    Ok(())
}

#[cfg(test)]
fn cleanup(repo: &Path, path: &Path, branch: &str, base: &str, target: &str) -> Result<String> {
    cleanup_checked(repo, path, branch, base, target, None)
}
pub(crate) fn cleanup_checked(
    repo: &Path,
    path: &Path,
    branch: &str,
    base: &str,
    target: &str,
    identity: Option<&str>,
) -> Result<String> {
    let git = Git::locate()?;
    let repo = physical_dir(repo)?;
    let path = destination(&repo, path, branch, base)?;
    let source = git.checkout(&repo)?;
    let work = checked(&git, &source, &path, branch, base)?;
    check_ref_lock(&source.common, branch)?;
    check_operation(&source.admin)?;
    check_admin(&work.admin)?;
    let (landing, tip) = merged(&git, &path, &work, target)?;
    let scratch = check_tree(&git, &path, &work.head, true)?;
    idle(&work.admin)?;
    idle(&path)?;
    if branch_checkout(&git, &repo, branch)?.as_ref() != Some(&path)
        || checked(&git, &source, &path, branch, base)?.head != work.head
        || git.tip(&repo, &landing)? != tip
        || (landing != target && default_branch(&git, &repo).as_deref() != Some(landing.as_str()))
    {
        return Err(other("分支或工作树在检查期间发生变化，请重新核实"));
    }
    check_admin(&work.admin)?;
    // Checking open handles and history can take time. Recheck ignored
    // files too, since Git's own removal check omits them.
    status_clean(&git, &path)?;
    verify_identity(&path, identity)?;
    if let Some(scratch) = scratch {
        remove_empty_tmp(&scratch)?;
    }
    git.bytes(
        &repo,
        &["worktree", "remove", "--", utf8(&path)?],
        "Git 未能安全移除工作树，请检查占用或未保存的文件",
    )?;

    // Compare both refs in one transaction. Never delete a branch that moved
    // while Git was removing the checkout or followed a symbolic ref.
    let reason = "目录已移除，分支发生变化或仍被占用，临时分支已保留";
    if branch_checkout(&git, &repo, branch)?.is_some() {
        return Err(other(reason));
    }
    use std::io::{Seek, Write};
    let mut input = tempfile::tempfile()?;
    write!(
        input,
        "verify refs/heads/{landing}\0{tip}\0delete refs/heads/{branch}\0{}\0",
        work.head
    )?;
    input.rewind()?;
    let (code, _, _) = run(
        git.command(&repo)
            .args(["update-ref", "--no-deref", "--stdin", "-z"])
            .stdin(input),
        15,
        reason,
    )?;
    if code != 0 {
        return Err(other(reason));
    }
    Ok(landing)
}

#[cfg(test)]
mod tests {
    use super::*;
    mod integration;

    const BRANCH: &str = "noending/ccc07a94-9a8d-4f6b-8608-27846e569171";
    struct Fixture {
        _tmp: tempfile::TempDir,
        repo: PathBuf,
        tree: PathBuf,
        base: String,
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Git::locate()
            .unwrap()
            .command(dir)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root =
                normalize_external_path(&tmp.path().canonicalize().unwrap()).join("项目 集合");
            fs::create_dir(&root).unwrap();
            let repo = root.join("本地 repo");
            let tree = root
                .join(RESERVED)
                .join(BRANCH.strip_prefix("noending/").unwrap());
            fs::create_dir(&repo).unwrap();
            git(&repo, &["init", "-b", "main"]);
            assert!(inspect(&repo).is_err());
            fs::write(repo.join(".gitignore"), "*.tmp\n").unwrap();
            fs::write(repo.join("测试 文件"), "one\n").unwrap();
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-m", "initial"]);
            let (base, branch) = inspect(&repo).unwrap();
            assert_eq!(branch, "main");
            Self {
                _tmp: tmp,
                repo,
                tree,
                base,
            }
        }

        fn create(&self) {
            create(&self.repo, &self.tree, BRANCH, &self.base).unwrap();
        }
        fn cleanup(&self) -> Result<String> {
            cleanup(&self.repo, &self.tree, BRANCH, &self.base, "main")
        }
        fn retained(&self) {
            assert!(self.cleanup().is_err());
            assert!(self.tree.join(".git").is_file());
            assert_eq!(inspect(&self.tree).unwrap().1, BRANCH);
        }
    }

    #[test]
    fn delivery_rejects_late_staging_and_never_publishes_a_changed_snapshot() {
        let f = Fixture::new();
        f.create();
        let (base, branch) = inspect(&f.tree).unwrap();
        let identity = checkout_identity(&f.tree).unwrap();
        git(&f.repo, &["config", "user.name", "Test"]);
        git(&f.repo, &["config", "user.email", "test@example.invalid"]);
        fs::write(f.tree.join("reviewed"), "ready").unwrap();
        git(&f.tree, &["add", "reviewed"]);
        let plan = Delivery::prepare(&f.tree, &branch, Some(&identity))
            .unwrap()
            .unwrap();
        fs::write(f.tree.join("late"), "keep").unwrap();
        git(&f.tree, &["add", "late"]);
        assert!(plan.publish("delivery").is_err());
        assert_eq!(inspect(&f.tree).unwrap().0, base);
        assert_eq!(fs::read(f.tree.join("late")).unwrap(), b"keep");
        assert!(Delivery::prepare(&f.tree, &branch, None).is_err());
    }

    #[test]
    fn frozen_checkout_reuses_dirty_work_and_only_reclaims_merged_branch() {
        let f = Fixture::new();
        let main = f.repo.join("测试 文件");
        fs::write(&main, "new main\n").unwrap();
        git(&f.repo, &["commit", "-am", "advance main"]);
        fs::write(&main, "local only\n").unwrap();
        f.create();
        let file = f.tree.join("测试 文件");
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\n");
        assert_eq!(fs::read_to_string(&main).unwrap(), "local only\n");
        assert_eq!(inspect(&f.repo).unwrap().1, "main");
        assert!(create(&f.repo, &f.tree, BRANCH, &f.base).is_err());
        fs::write(f.tree.join("feature"), "result").unwrap();
        verify(&f.repo, &f.tree, BRANCH, &f.base).unwrap();
        f.retained();
        git(&f.tree, &["add", "feature"]);
        f.retained();
        git(&f.tree, &["commit", "-m", "feature"]);
        f.retained();
        git(&f.repo, &["merge", "--no-edit", BRANCH]);
        assert!(cleanup(&f.repo, &f.tree, BRANCH, &f.base, BRANCH).is_err());
        f.cleanup().unwrap();
        assert!(!f.tree.exists());
        assert!(Git::locate()
            .unwrap()
            .commit(&f.repo, &format!("refs/heads/{BRANCH}"))
            .is_err());
        assert_eq!(fs::read_to_string(&main).unwrap(), "local only\n");
        assert_eq!(
            fs::read_to_string(f.repo.join("feature")).unwrap(),
            "result"
        );
    }

    #[test]
    fn ignored_untracked_hidden_changes_and_operations_survive_cleanup() {
        let f = Fixture::new();
        f.create();
        for name in ["notes.tmp", "-notes", "测试 文件"] {
            let file = f.tree.join(name);
            if name == "测试 文件" {
                git(&f.tree, &["update-index", "--assume-unchanged", "--", name]);
            }
            fs::write(&file, "unpublished").unwrap();
            f.retained();
            assert_eq!(fs::read_to_string(&file).unwrap(), "unpublished");
            if name == "测试 文件" {
                git(
                    &f.tree,
                    &["update-index", "--no-assume-unchanged", "--", name],
                );
                fs::write(&file, "one\n").unwrap();
            } else {
                fs::remove_file(file).unwrap();
            }
        }
        let scratch = f.tree.join("unknown.tmp");
        fs::create_dir(&scratch).unwrap();
        assert_eq!(
            cleanup_status(&f.cleanup().unwrap_err().to_string()),
            "residual"
        );
        fs::remove_dir(scratch).unwrap();
        let admin = Git::locate().unwrap().checkout(&f.tree).unwrap().admin;
        for name in ["index.lock", "MERGE_HEAD", "locked", "private-note"] {
            let file = admin.join(name);
            fs::write(&file, "keep").unwrap();
            f.retained();
            fs::remove_file(file).unwrap();
        }
        let lock = f.repo.join(".git/index.lock");
        fs::write(&lock, "busy").unwrap();
        f.retained();
        fs::remove_file(lock).unwrap();
        let held = fs::File::open(f.tree.join("测试 文件")).unwrap();
        assert_eq!(
            cleanup_status(&f.cleanup().unwrap_err().to_string()),
            "occupied"
        );
        drop(held);
        f.cleanup().unwrap();
    }

    #[test]
    fn only_merged_managed_checkouts_can_drop_an_empty_root_tmp() {
        let f = Fixture::new();
        f.create();
        let scratch = f.tree.join(".tmp");
        fs::create_dir(&scratch).unwrap();
        let client = Git::locate().unwrap();
        assert_eq!(
            clean(&client, &f.tree, &f.base).unwrap_err().to_string(),
            RESIDUAL
        );
        assert!(cleanup_checked(&f.repo, &f.tree, BRANCH, &f.base, "main", Some("stale")).is_err());
        assert!(scratch.is_dir());

        let tracked = f.tree.join("tracked");
        fs::create_dir(&tracked).unwrap();
        fs::write(tracked.join("file"), "result").unwrap();
        git(&f.tree, &["add", "tracked"]);
        git(&f.tree, &["commit", "-m", "feature"]);
        assert_eq!(f.cleanup().unwrap_err().to_string(), PENDING);
        assert!(scratch.is_dir());
        git(&f.repo, &["merge", "--no-edit", BRANCH]);
        let nested = tracked.join(".tmp");
        fs::create_dir(&nested).unwrap();
        assert_eq!(f.cleanup().unwrap_err().to_string(), RESIDUAL);
        assert!(scratch.is_dir());
        fs::remove_dir(nested).unwrap();

        let child = scratch.join("empty");
        fs::create_dir(&child).unwrap();
        assert_eq!(f.cleanup().unwrap_err().to_string(), RESIDUAL);
        assert!(child.is_dir());
        fs::remove_dir(child).unwrap();
        let file = scratch.join("ignored");
        fs::write(&file, "keep").unwrap();
        assert_eq!(f.cleanup().unwrap_err().to_string(), RESIDUAL);
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        fs::remove_file(file).unwrap();

        assert_eq!(f.cleanup().unwrap(), "main");
        assert!(!f.tree.exists());
    }

    #[test]
    fn tmp_file_and_directory_link_survive_cleanup() {
        let f = Fixture::new();
        f.create();
        let scratch = f.tree.join(".tmp");
        fs::write(&scratch, "keep").unwrap();
        assert_eq!(f.cleanup().unwrap_err().to_string(), RESIDUAL);
        assert_eq!(fs::read(&scratch).unwrap(), b"keep");
        fs::remove_file(&scratch).unwrap();
        let outside = f.repo.join("outside");
        fs::create_dir(&outside).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &scratch).unwrap();
        #[cfg(windows)]
        junction::create(&outside, &scratch).unwrap();
        assert_eq!(f.cleanup().unwrap_err().to_string(), RESIDUAL);
        assert_eq!(
            remove_empty_tmp(&scratch).unwrap_err().to_string(),
            RESIDUAL
        );
        assert!(scratch.symlink_metadata().is_ok());
        assert!(outside.is_dir());
    }

    #[test]
    fn rejects_foreign_checkout_changed_pointer_branch_and_missing_base() {
        let f = Fixture::new();
        let bad = "0".repeat(f.base.len());
        assert!(create(&f.repo, &f.tree, BRANCH, &bad).is_err());
        assert!(create(&f.repo, &f.tree, "main", &f.base).is_err());
        assert!(create(&f.repo, &f.repo.join("other"), BRANCH, &f.base).is_err());
        assert!(!f.tree.exists());
        f.create();
        let work = Git::locate().unwrap().checkout(&f.tree).unwrap();
        let back = work.admin.join("gitdir");
        let original = fs::read(&back).unwrap();
        fs::write(&back, utf8(&f.repo.join(".git")).unwrap()).unwrap();
        assert!(verify(&f.repo, &f.tree, BRANCH, &f.base).is_err());
        assert!(f.cleanup().is_err());
        fs::write(back, original).unwrap();
        git(&f.tree, &["switch", "-c", "someone-else"]);
        assert!(verify(&f.repo, &f.tree, BRANCH, &f.base).is_err());
        assert!(f.cleanup().is_err());
        git(&f.tree, &["switch", BRANCH]);
        let foreign = f.repo.with_file_name("foreign");
        fs::create_dir(&foreign).unwrap();
        git(&foreign, &["init", "-b", "main"]);
        git(&foreign, &["commit", "--allow-empty", "-m", "other"]);
        assert!(verify(&foreign, &f.tree, BRANCH, &f.base).is_err());
        assert!(cleanup(&foreign, &f.tree, BRANCH, &f.base, "main").is_err());
        assert!(f.tree.exists());
    }

    #[test]
    fn never_executes_checkout_hooks_or_repository_filters() {
        let f = Fixture::new();
        let hook = f.repo.join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\necho unsafe > hook-ran\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(&f.repo, &["config", "filter.private.smudge", "echo unsafe"]);
        assert!(create(&f.repo, &f.tree, BRANCH, &f.base).is_err());
        assert!(!f.tree.exists());
        git(&f.repo, &["config", "--unset", "filter.private.smudge"]);
        f.create();
        assert!(!f.tree.join("hook-ran").exists());
        f.cleanup().unwrap();
    }

    #[test]
    fn reset_does_not_lose_a_commit_still_reachable_through_the_reflog() {
        let f = Fixture::new();
        f.create();
        git(&f.tree, &["commit", "--allow-empty", "-m", "recoverable"]);
        let (saved, _) = inspect(&f.tree).unwrap();
        git(&f.tree, &["reset", "--keep", &f.base]);
        git(&f.repo, &["branch", "trunk", "main"]);
        git(
            &f.repo,
            &["update-ref", "refs/remotes/origin/trunk", "main"],
        );
        git(
            &f.repo,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        );
        assert!(f.cleanup().unwrap_err().to_string().contains("历史"));
        assert_eq!(
            Git::locate().unwrap().commit(&f.tree, "HEAD@{1}").unwrap(),
            saved
        );
    }

    #[test]
    fn accepts_linked_source_and_requires_the_original_base_and_target() {
        let f = Fixture::new();
        let linked = f.repo.with_file_name("来源 checkout");
        git(
            &f.repo,
            &["worktree", "add", "-b", "source", utf8(&linked).unwrap()],
        );
        create(&linked, &f.tree, BRANCH, &f.base).unwrap();
        git(&linked, &["commit", "--allow-empty", "-m", "new base"]);
        let (later, branch) = inspect(&linked).unwrap();
        assert!(verify(&linked, &f.tree, BRANCH, &later).is_err());
        assert!(cleanup(&linked, &f.tree, BRANCH, &f.base, "missing").is_err());
        cleanup(&linked, &f.tree, BRANCH, &f.base, &branch).unwrap();
        assert_eq!(inspect(&linked).unwrap(), (later, branch));
    }

    #[cfg(unix)]
    #[test]
    fn redirected_container_does_not_receive_a_checkout() {
        let f = Fixture::new();
        let other = f.repo.with_file_name("elsewhere");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&other, f.tree.parent().unwrap()).unwrap();
        assert!(create(&f.repo, &f.tree, BRANCH, &f.base).is_err());
        assert_eq!(fs::read_dir(other).unwrap().count(), 0);
    }
}
