//! Local branch operations. Resolve names once, use full commit IDs for
//! comparison and integration, and never stage conflicts in a user's checkout.
use super::{
    branch_users, check_operation, check_ref_lock, other, physical_dir, run, valid_oid,
    validate_branch, verify_contents, Git, Result, FOREIGN,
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

    fn changed(&self, path: &Path) -> Result<bool> {
        let out = self.bytes(
            path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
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
        let reason = "无法创建合并提交，请核对 Git 用户名和邮箱";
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
        let (code, data, _) = run(
            cmd.args([
                "commit-tree",
                "--no-gpg-sign",
                &tree,
                "-p",
                &c.target_head,
                "-p",
                &c.head,
                "-m",
                &format!("Merge branch '{branch}' into {target}"),
            ]),
            60,
            reason,
        )?;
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
    git.changed(&path)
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

pub(crate) fn merge(
    repo: &Path,
    branch: &str,
    target: &str,
    head: &str,
    target_head: &str,
) -> Result<String> {
    if branch.eq_ignore_ascii_case(target) || !valid_oid(head) || !valid_oid(target_head) {
        return Err(other("请核实分支和完整提交号"));
    }
    let git = Git::locate()?;
    let repo = physical_dir(repo)?;
    let checkout = git.checkout(&repo)?;
    let ready = || {
        check_operation(&checkout.admin)?;
        check_ref_lock(&checkout.common, branch)?;
        check_ref_lock(&checkout.common, target)?;
        git.config(&repo, true)?;
        if branch_users(&git, &repo, target)? != 1 {
            return Err(other("请只在目标工作目录检出目标分支"));
        }
        if git.changed(&repo)? {
            return Err(other("目标工作目录有未提交的变更或未跟踪文件"));
        }
        let current = git.checkout(&repo)?;
        if current.common != checkout.common || current.admin != checkout.admin {
            return Err(other(FOREIGN));
        }
        if current.branch != target
            || current.head != target_head
            || git.tip(&repo, branch)? != head
        {
            return Err(other(MOVED));
        }
        Ok(())
    };
    ready()?;
    let c = git.compare_heads(&repo, branch, target)?;
    if c.head != head || c.target_head != target_head {
        return Err(other(MOVED));
    }
    if c.ahead == 0 {
        return Ok(target_head.to_owned());
    }
    if git.conflict(&repo, &checkout.common, &c)? {
        return Err(other(CONFLICT));
    }
    let result = if c.behind == 0 {
        c.head
    } else {
        git.merge_commit(&repo, &c, branch, target)?
    };
    verify_contents(&git, &repo, target_head)?;
    ready()?;
    git.bytes(
        &repo,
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
    if git.tip(&repo, target)? != result {
        return Err(other("合并后目标分支已变化，请核实提交"));
    }
    super::request_recheck();
    Ok(result)
}
