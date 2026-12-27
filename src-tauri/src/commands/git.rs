//! Desktop only. The caller names a registered project root, never a repository path.
mod process;
mod scope;
mod status;
#[cfg(test)]
mod tests;

use super::{run_on_blocking_worker, AppState};
use crate::{
    error::{other, Result},
    storage::Db,
    workspace::{files::git_root, home::NoEndingHome, resolver::GitAccess},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::RwLock,
};
use tauri::State;

struct Repo {
    root: PathBuf,
    program: PathBuf,
    git_dir: PathBuf,
}

#[derive(Serialize, Debug)]
pub struct Status {
    branch: String,
    head: String,
    upstream: Option<String>,
    ahead: u64,
    behind: u64,
    branches: Vec<String>,
    changes: Vec<Change>,
    truncated: bool,
}

#[derive(Serialize, Debug)]
struct Change {
    path: String,
    old_path: Option<String>,
    index: char,
    worktree: char,
}

impl Change {
    fn conflict(&self) -> bool {
        self.index == 'U'
            || self.worktree == 'U'
            || matches!((self.index, self.worktree), ('A', 'A') | ('D', 'D'))
    }
}

#[derive(Serialize, Debug)]
pub struct Diff {
    text: String,
    binary: bool,
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Stage,
    Unstage,
    Discard,
    Commit,
    Pull,
    Push,
    Switch,
    Create,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    action: Action,
    path: Option<String>,
    message: Option<String>,
    branch: Option<String>,
    head: String,
}

#[tauri::command]
pub async fn git_status(
    home: State<'_, NoEndingHome>,
    state: State<'_, AppState>,
    project_id: String,
    root_id: String,
) -> Result<Option<Status>> {
    let (db, home) = (state.db.clone(), home.inner().clone());
    run_on_blocking_worker(move || {
        Repo::open(&db, &home, &project_id, &root_id)?
            .map(|repo| repo.status())
            .transpose()
    })
    .await?
}

#[tauri::command]
pub async fn git_diff(
    home: State<'_, NoEndingHome>,
    state: State<'_, AppState>,
    project_id: String,
    root_id: String,
    path: String,
    staged: bool,
) -> Result<Diff> {
    let (db, home) = (state.db.clone(), home.inner().clone());
    run_on_blocking_worker(move || {
        Repo::open(&db, &home, &project_id, &root_id)?
            .ok_or_else(|| other("该目录不是 Git 仓库"))?
            .diff(&path, staged)
    })
    .await?
}

// Mutations are exclusive. Different worktrees may be reclaimed in parallel:
// each cleanup already reserves its own row for the whole operation.
static MUTATION: RwLock<()> = RwLock::new(());
pub(crate) fn cleanup_guard() -> Result<std::sync::RwLockReadGuard<'static, ()>> {
    MUTATION
        .try_read()
        .map_err(|_| other("另一项 Git 操作正在进行，请稍后再试"))
}

pub(crate) fn mutation_guard() -> Result<std::sync::RwLockWriteGuard<'static, ()>> {
    MUTATION
        .try_write()
        .map_err(|_| other("另一项 Git 操作正在进行，请稍后再试"))
}

#[tauri::command]
pub async fn git_action(
    home: State<'_, NoEndingHome>,
    state: State<'_, AppState>,
    project_id: String,
    root_id: String,
    input: Input,
) -> Result<()> {
    // Serialize the status check and mutation, including across linked worktrees.
    let (db, home) = (state.db.clone(), home.inner().clone());
    run_on_blocking_worker(move || {
        let _guard = mutation_guard()?;
        let updates_refs = matches!(input.action, Action::Pull | Action::Commit);
        Repo::open(&db, &home, &project_id, &root_id)?
            .ok_or_else(|| other("该目录不是 Git 仓库"))?
            .apply(input)?;
        if updates_refs {
            crate::workspace::worktree_git::request_recheck();
        }
        Ok(())
    })
    .await?
}

impl Repo {
    fn execute(&self, args: &[&str]) -> Result<()> {
        self.run(args, 0)?.checked()?;
        Ok(())
    }

    fn apply(&self, input: Input) -> Result<()> {
        use Action::*;
        let state = self.status()?;
        if input.head != state.head {
            return Err(other("当前提交已变化，请刷新后再试"));
        }
        match input.action {
            Stage | Unstage | Discard => {
                let path = input.path.as_deref().ok_or_else(|| other("请选择文件"))?;
                self.check_path(path)?;
                let change = state
                    .changes
                    .iter()
                    .find(|c| {
                        c.path == path
                            && match input.action {
                                Stage => c.worktree != ' ',
                                Unstage => !matches!(c.index, ' ' | '?'),
                                Discard => !c.conflict() && matches!(c.worktree, 'M' | 'D' | 'T'),
                                _ => false,
                            }
                    })
                    .ok_or_else(|| other("文件状态已变化或不支持此操作，请刷新"))?;
                let mut args = match input.action {
                    Stage => vec!["add", "--"],
                    Unstage if state.head.is_empty() => vec!["rm", "--cached", "--"],
                    Unstage => vec!["restore", "--staged", "--"],
                    Discard => vec!["restore", "--worktree", "--"],
                    _ => unreachable!(),
                };
                if matches!(input.action, Unstage) && change.index == 'R' {
                    let old = change
                        .old_path
                        .as_deref()
                        .ok_or_else(|| other("重命名记录不完整"))?;
                    self.check_path(old)?;
                    args.push(old);
                }
                args.push(path);
                self.execute(&args)
            }
            Commit => {
                if state.truncated || state.changes.iter().any(Change::conflict) {
                    return Err(other("变更列表不完整或存在冲突，无法提交"));
                }
                let msg = input.message.as_deref().unwrap_or("").trim();
                if msg.is_empty() || msg.len() > 64 * 1024 || msg.contains('\0') {
                    return Err(other("请输入有效的提交说明"));
                }
                if !state.changes.iter().any(|c| !matches!(c.index, ' ' | '?')) {
                    return Err(other("没有已暂存的变更"));
                }
                self.execute(&["commit", "--no-gpg-sign", "-m", msg])
            }
            Create | Switch => {
                if state.truncated || !state.changes.is_empty() {
                    return Err(other("请先处理工作区和暂存区的变更"));
                }
                let branch = input.branch.as_deref().unwrap_or("");
                if branch.is_empty()
                    || branch.starts_with('-')
                    || branch.len() > 1024
                    || branch.contains(['\0', '\n', '\r'])
                {
                    return Err(other("分支名无效"));
                }
                self.execute(&["check-ref-format", &format!("refs/heads/{branch}")])?;
                if matches!(input.action, Create) {
                    self.execute(&[
                        "switch",
                        "--no-overwrite-ignore",
                        "--no-guess",
                        "-c",
                        branch,
                    ])
                } else if state.branches.iter().any(|b| b == branch) {
                    self.execute(&[
                        "switch",
                        "--no-overwrite-ignore",
                        "--no-guess",
                        "--",
                        branch,
                    ])
                } else {
                    Err(other("本地分支不存在，请刷新"))
                }
            }
            Pull | Push => self.sync(&state, matches!(input.action, Push)),
        }
    }

    fn config(&self, key: &str) -> Result<Option<String>> {
        let result = self.run(&["config", "--get", key], 4096)?;
        if result.code == Some(1) {
            return Ok(None);
        }
        Ok(Some(
            utf8(&result.complete()?)?
                .trim_end_matches('\n')
                .to_string(),
        ))
    }

    fn sync(&self, status: &Status, push: bool) -> Result<()> {
        if status.head.is_empty() || status.branch.is_empty() {
            return Err(other("请先切换到已提交的本地分支"));
        }
        let name = &status.branch;
        let remote = self
            .config(&format!("branch.{name}.remote"))?
            .unwrap_or_else(|| "origin".into());
        if remote.starts_with('-')
            || remote.contains(['/', ':', '\\', '\n', '\r'])
            || remote == "."
            || remote.is_empty()
        {
            return Err(other("请配置有效的远程仓库"));
        }
        let upstream = self.config(&format!("branch.{name}.merge"))?;
        if !push && (status.truncated || !status.changes.is_empty() || upstream.is_none()) {
            return Err(other("拉取前请先配置上游并处理全部本地变更"));
        }
        let target = upstream
            .clone()
            .unwrap_or_else(|| format!("refs/heads/{name}"));
        if !target.starts_with("refs/heads/") {
            return Err(other("上游不是远程分支"));
        }
        self.execute(&["check-ref-format", &target])?;
        // Always use a single explicit branch refspec. Never inherit a forced push spec.
        if push {
            let spec = format!("HEAD:{target}");
            let mut args = vec![
                "push",
                "--no-force",
                "--no-follow-tags",
                "--recurse-submodules=no",
            ];
            if upstream.is_none() {
                args.push("--set-upstream");
            }
            args.extend(["--", &remote, &spec]);
            self.execute(&args)
        } else {
            // A regular pull can silently overwrite ignored files. Fetch just
            // the selected upstream and recheck the checkout before updating it.
            self.execute(&[
                "fetch",
                "--no-tags",
                "--no-prune",
                "--no-recurse-submodules",
                "--",
                &remote,
                &target,
            ])?;
            let now = self.status()?;
            if now.head != status.head
                || now.branch != status.branch
                || now.truncated
                || !now.changes.is_empty()
            {
                return Err(other("拉取期间工作区发生变化，未合并，请刷新后重试"));
            }
            self.execute(&[
                "merge",
                "--ff-only",
                "--no-edit",
                "--no-autostash",
                "--no-overwrite-ignore",
                "FETCH_HEAD",
            ])
        }
    }
}

fn utf8(raw: &[u8]) -> Result<&str> {
    std::str::from_utf8(raw).map_err(|_| other("Git 文件名或引用不是有效的 UTF-8，请在终端中处理"))
}
