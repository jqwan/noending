//! Local branch operations. Resolve names once, use full commit IDs for
//! comparison and integration, and never stage conflicts in a user's checkout.
use super::{
    branch_checkout, check_admin, check_operation, check_ref_lock, clean, idle, other,
    physical_dir, run, utf8, valid_oid, validate_branch, verify_contents, Git, Result, FOREIGN,
};
use std::path::Path;

const MOVED: &str = "分支或目标提交已变化，请刷新后重新确认";
const CONFLICT: &str = "分支存在合并冲突，请先手动解决";
const MERGE_TREE: &str = "无法预检合并，请检查共同祖先和本机 Git 对 merge-tree --write-tree 的支持";

#[derive(Debug)]
pub(crate) struct Comparison {
    pub ahead: u64,
    pub behind: u64,
    pub conflict: bool,
    pub head: String,
    pub target_head: String,
}

impl Git {
    // No DWIM, revision syntax, tag fallback or symbolic-ref traversal.
    pub(super) fn tip(&self, repo: &Path, branch: &str) -> Result<String> {
        let reason = "本地分支无效、不存在或已重定向";
        validate_branch(branch)?;
        let reference = format!("refs/heads/{branch}");
        self.bytes(repo, &["check-ref-format", &reference], reason)?;
        let row = self.text(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(symref)",
                "--",
                &reference,
            ],
            reason,
        )?;
        let fields: Vec<_> = row.split('\0').collect();
        match fields.as_slice() {
            [name, "commit", sha, ""] if *name == reference && valid_oid(sha) => {
                Ok(sha.to_string())
            }
            _ => Err(other(reason)),
        }
    }

    fn changed(&self, path: &Path, untracked: bool) -> Result<bool> {
        let out = self.bytes(
            path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                if untracked {
                    "--untracked-files=normal"
                } else {
                    "--untracked-files=no"
                },
                "--ignore-submodules=none",
            ],
            "无法检查工作目录变更",
        )?;
        Ok(!out.is_empty())
    }

    fn compare_heads(&self, repo: &Path, branch: &str, target: &str) -> Result<Comparison> {
        let head = self.tip(repo, branch)?;
        let target_head = self.tip(repo, target)?;
        let reason = "无法比较两个本地分支";
        let range = format!("{head}...{target_head}");
        let counts = self.text(
            repo,
            &["rev-list", "--left-right", "--count", &range, "--"],
            reason,
        )?;
        let (ahead, behind) = counts.split_once('\t').ok_or_else(|| other(reason))?;
        Ok(Comparison {
            head,
            target_head,
            conflict: false,
            ahead: ahead.parse().map_err(|_| other(reason))?,
            behind: behind.parse().map_err(|_| other(reason))?,
        })
    }

    // Keep even the temporary conflict blobs out of the original object store.
    fn conflict(&self, repo: &Path, common: &Path, c: &Comparison) -> Result<bool> {
        if c.ahead == 0 || c.behind == 0 {
            return Ok(false);
        }
        let scratch = tempfile::tempdir()?;
        let objects = std::env::join_paths([common.join("objects")]).map_err(other)?;
        let (code, _, _) = run(
            self.command(repo)
                .env("GIT_OBJECT_DIRECTORY", scratch.path())
                .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects)
                .args([
                    "merge-tree",
                    "--write-tree",
                    "--no-messages",
                    &c.target_head,
                    &c.head,
                ]),
            60,
            MERGE_TREE,
        )?;
        match code {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(other(MERGE_TREE)),
        }
    }

    fn merge_commit(
        &self,
        repo: &Path,
        c: &Comparison,
        branch: &str,
        target: &str,
    ) -> Result<String> {
        // Materialize only a clean merge. commit-tree creates a normal two-parent
        // commit, so the sole checkout operation below can always be ff-only.
        let tree = self.text(
            repo,
            &[
                "merge-tree",
                "--write-tree",
                "--no-messages",
                &c.target_head,
                &c.head,
            ],
            MERGE_TREE,
        )?;
        if !valid_oid(&tree) {
            return Err(other(MERGE_TREE));
        }
        self.create_commit(
            repo,
            &tree,
            &[&c.target_head, &c.head],
            &format!("Merge branch '{branch}' into {target}"),
        )
    }

    pub(super) fn create_commit(
        &self,
        repo: &Path,
        tree: &str,
        parents: &[&str],
        title: &str,
    ) -> Result<String> {
        let reason = "无法创建本地提交，请核对 Git 用户名和邮箱";
        let mut cmd = self.command(repo);
        // Carry over just the configured user identity. Never enable global
        // commands, external merge drivers or signing helpers for the merge.
        for key in ["user.name", "user.email"] {
            let (code, data, _) = run(
                self.command(repo).env_remove("GIT_CONFIG_GLOBAL").args([
                    "config",
                    "--no-includes",
                    "--get",
                    key,
                ]),
                10,
                reason,
            )?;
            if code != 0 {
                return Err(other(reason));
            }
            let value = std::str::from_utf8(&data)
                .map_err(|_| other(reason))?
                .trim();
            if value.is_empty() || value.contains(['\n', '\r', '\0']) {
                return Err(other(reason));
            }
            cmd.args(["-c", &format!("{key}={value}")]);
        }
        cmd.args(["commit-tree", "--no-gpg-sign", tree]);
        for parent in parents {
            cmd.args(["-p", *parent]);
        }
        let (code, data, _) = run(cmd.args(["-m", title]), 60, reason)?;
        let oid = std::str::from_utf8(&data)
            .map_err(|_| other(reason))?
            .trim();
        if code != 0 || !valid_oid(oid) {
            return Err(other(reason));
        }
        Ok(oid.to_owned())
    }
}

pub(crate) fn branch_tip(repo: &Path, branch: &str) -> Result<String> {
    let git = Git::locate()?;
    let repo = physical_dir(repo)?;
    git.repository(&repo)?;
    git.tip(&repo, branch)
}

pub(crate) fn dirty(path: &Path) -> Result<bool> {
    let git = Git::locate()?;
    let path = physical_dir(path)?;
    git.repository(&path)?;
    git.changed(&path, true)
}

pub(in crate::workspace) fn tracked_changes(path: &Path) -> Result<bool> {
    let git = Git::locate()?;
    let path = physical_dir(path)?;
    git.repository(&path)?;
    git.changed(&path, false)
}

pub(crate) fn compare(
    repo: &Path,
    branch: &str,
    target: &str,
    check_conflict: bool,
) -> Result<Comparison> {
    let git = Git::locate()?;
    let repo = physical_dir(repo)?;
    let (_, common) = git.repository(&repo)?;
    let mut comparison = git.compare_heads(&repo, branch, target)?;
    if check_conflict && comparison.ahead > 0 && comparison.behind > 0 {
        git.config(&repo, true)?;
        comparison.conflict = git.conflict(&repo, &common, &comparison)?;
    }
    Ok(comparison)
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct MergeResult {
    pub merged_commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_warning: Option<String>,
}

fn remove_scratch(
    git: &Git,
    repo: &Path,
    path: &Path,
    common: &Path,
    target: &str,
    expected: &str,
) -> Result<()> {
    let checkout = git.checkout(&physical_dir(path)?)?;
    if checkout.common != common
        || checkout.admin == common
        || checkout.branch != target
        || checkout.head != expected
    {
        return Err(other(MOVED));
    }
    check_admin(&checkout.admin)?;
    clean(git, path, expected)?;
    idle(&checkout.admin)?;
    idle(path)?;
    if git.tip(repo, target)? != expected
        || branch_checkout(git, repo, target)?.as_deref() != Some(path)
    {
        return Err(other(MOVED));
    }
    check_admin(&checkout.admin)?;
    super::status_clean(git, path)?;
    git.bytes(
        repo,
        &["worktree", "remove", "--", utf8(path)?],
        "无法安全移除临时合并工作树",
    )?;
    Ok(())
}

pub(crate) fn merge(
    repo: &Path,
    branch: &str,
    target: &str,
    head: &str,
    target_head: &str,
) -> Result<MergeResult> {
    if branch.eq_ignore_ascii_case(target) || !valid_oid(head) || !valid_oid(target_head) {
        return Err(other("请核实分支和完整提交号"));
    }
    let git = Git::locate()?;
    let repo = physical_dir(repo)?;
    let source = git.checkout(&repo)?;
    git.config(&repo, true)?;
    check_ref_lock(&source.common, branch)?;
    check_ref_lock(&source.common, target)?;
    let c = git.compare_heads(&repo, branch, target)?;
    if c.head != head || c.target_head != target_head {
        return Err(other(MOVED));
    }
    if git.conflict(&repo, &source.common, &c)? {
        return Err(other(CONFLICT));
    }

    with_target(&git, &repo, &source.common, target, target_head, |dest| {
        merge_at(&git, dest, &source.common, branch, target, &c)
    })
}

// The only checkout we may remove is one created by this invocation.
pub(super) fn with_target(
    git: &Git,
    repo: &Path,
    common: &Path,
    target: &str,
    target_head: &str,
    apply: impl FnOnce(&Path) -> Result<String>,
) -> Result<MergeResult> {
    let existing = branch_checkout(git, repo, target)?;
    let temporary = existing.is_none();
    let dest = if let Some(path) = existing {
        physical_dir(&path)?
    } else {
        // Git refuses branches already checked out elsewhere. Never force it.
        // Keep the directory out of TempDir's recursive destructor once Git
        // owns it. Cleanup uses only non-forced Git removal.
        let tmp = tempfile::Builder::new()
            .prefix("noending-merge-")
            .tempdir()?;
        let path = crate::platform::paths::normalize_external_path(&tmp.path().canonicalize()?);
        let dir = utf8(&path)?;
        let _ = tmp.keep();
        if let Err(err) = git.bytes(
            repo,
            &["worktree", "add", "--no-guess-remote", "--", dir, target],
            "无法临时检出目标分支",
        ) {
            let _ = std::fs::remove_dir(&path);
            return Err(err);
        }
        path
    };
    let result = apply(&dest);
    let cleanup = if temporary {
        let expected = result.as_deref().unwrap_or(target_head);
        remove_scratch(git, repo, &dest, common, target, expected)
            .err()
            .map(|e| format!("临时合并工作树已保留 {}，{e}", dest.display()))
    } else {
        None
    };
    // An already committed merge must not be reported as a failed review
    // merely because a later cleanup was blocked.
    match result {
        Ok(merged_commit) => Ok(MergeResult {
            merged_commit,
            cleanup_warning: cleanup,
        }),
        Err(e) => match cleanup {
            Some(note) => Err(other(format!("{e}。{note}"))),
            None => Err(e),
        },
    }
}

fn merge_at(
    git: &Git,
    repo: &Path,
    common: &Path,
    branch: &str,
    target: &str,
    c: &Comparison,
) -> Result<String> {
    let checkout = git.checkout(repo)?;
    if checkout.common != common || checkout.branch != target {
        return Err(other(FOREIGN));
    }
    let ready = || {
        check_operation(&checkout.admin)?;
        if checkout.admin.join("locked").try_exists()? {
            return Err(other("目标工作树已锁定"));
        }
        check_ref_lock(common, branch)?;
        check_ref_lock(common, target)?;
        git.config(repo, true)?;
        if branch_checkout(git, repo, target)?.as_deref() != Some(repo) {
            return Err(other(MOVED));
        }
        let current = git.checkout(repo)?;
        if current.common != common || current.admin != checkout.admin {
            return Err(other(FOREIGN));
        }
        if current.branch != target
            || current.head != c.target_head
            || git.tip(repo, branch)? != c.head
        {
            return Err(other(MOVED));
        }
        if git.changed(repo, true)? {
            return Err(other("目标工作目录有未提交的变更或未跟踪文件"));
        }
        Ok(())
    };
    ready()?;
    if c.ahead == 0 {
        return Ok(c.target_head.clone());
    }
    let result = if c.behind == 0 {
        c.head.clone()
    } else {
        git.merge_commit(repo, c, branch, target)?
    };
    verify_contents(git, repo, &c.target_head)?;
    ready()?;
    git.bytes(
        repo,
        &[
            "merge",
            "--ff-only",
            "--no-edit",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--no-gpg-sign",
            "--no-stat",
            "--",
            &result,
        ],
        "无法安全更新目标分支，请核实分支、工作目录和忽略文件",
    )?;
    if git.tip(repo, target)? != result {
        return Err(other("合并后目标分支已变化，请核实提交"));
    }
    super::request_recheck();
    Ok(result)
}
