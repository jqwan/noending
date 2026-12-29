//! Only the reviewed index in an owned checkout is a delivery boundary.
//! Never stage paths here. Ref publication is conditional on the inspected tip.
use super::*;

const INCOMPLETE: &str = "交付未完成，工作树有未暂存修改或未跟踪文件。请核对后只暂存本轮成果。";
const CHANGED: &str = "交付期间工作树或暂存区已变化，请重新核对";

pub(in crate::workspace) struct Delivery {
    git: Git,
    path: PathBuf,
    work: Checkout,
    identity: String,
    tree: String,
}

impl Delivery {
    pub(in crate::workspace) fn prepare(
        path: &Path,
        branch: &str,
        identity: Option<&str>,
    ) -> Result<Option<Self>> {
        let git = Git::locate()?;
        let path = physical_dir(path)?;
        let work = git.checkout(&path)?;
        if work.branch != branch || work.admin == work.common {
            return Err(other(FOREIGN));
        }
        check_operation(&work.admin)?;
        check_admin(&work.admin)?;
        git.config(&path, true)?;
        let status = git.bytes(
            &path,
            &[
                "status",
                "--porcelain=v1",
                "--no-renames",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ],
            INCOMPLETE,
        )?;
        if status
            .split(|&b| b == 0)
            .filter(|row| !row.is_empty())
            .any(|row| !matches!(row, [b'A' | b'M' | b'D' | b'T', b' ', b' ', ..]))
        {
            return Err(other(INCOMPLETE));
        }
        checked_index(&git, &path)?;
        let tree = git.text(&path, &["write-tree"], INCOMPLETE)?;
        if !valid_oid(&tree) {
            return Err(other(INCOMPLETE));
        }
        verify_contents(&git, &path, &tree).map_err(|_| other(INCOMPLETE))?;
        if tree == git.text(&path, &["rev-parse", "HEAD^{tree}"], CHANGED)? {
            return Ok(None);
        }
        let identity = identity.ok_or_else(|| other("工作树缺少创建凭据，请人工核对并提交"))?;
        verify_identity(&path, Some(identity))?;
        Ok(Some(Self {
            git,
            path,
            work,
            identity: identity.into(),
            tree,
        }))
    }

    pub(in crate::workspace) fn publish(&self, title: &str) -> Result<String> {
        let Self {
            git,
            path,
            work,
            identity,
            tree,
        } = self;
        let title = crate::workspace::dispatch::title_label(title);
        let oid = git.create_commit(path, tree, &[&work.head], &title)?;
        verify_identity(path, Some(identity))?;
        let current = git.checkout(path)?;
        if current.head != work.head
            || current.admin != work.admin
            || current.common != work.common
            || current.branch != work.branch
            || branch_checkout(git, path, &work.branch)?.as_ref() != Some(path)
        {
            return Err(other(CHANGED));
        }
        check_admin(&work.admin)?;
        check_ref_lock(&work.common, &work.branch)?;
        if git.text(path, &["write-tree"], CHANGED)? != *tree {
            return Err(other(CHANGED));
        }
        verify_contents(git, path, tree).map_err(|_| other(CHANGED))?;
        git.bytes(
            path,
            &[
                "update-ref",
                "--no-deref",
                "-m",
                &title,
                &format!("refs/heads/{}", work.branch),
                &oid,
                &work.head,
            ],
            CHANGED,
        )?;
        if git.tip(path, &work.branch)? != oid || dirty(path)? {
            return Err(other(format!(
                "本地已提交 {oid}，工作树有后续变化，请核对后重试"
            )));
        }
        Ok(oid)
    }
}
