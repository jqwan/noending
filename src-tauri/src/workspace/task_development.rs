//! Task-level development is optional. Several tasks may point to the same
//! checkout. Git owns commit/merge state; we keep only the binding and its lifecycle.
use super::{item_worktrees as items, task_flow, worktree_git as git};
use crate::{
    commands::{run_on_blocking_worker, AppState},
    error::{other, Result},
    storage::{new_id, workspace as paths, Db},
    terminal::TerminalRegistry,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::State;
pub(super) mod incidents;
mod lifecycle;
pub(crate) use lifecycle::{cleanup, prepare_pending, tick};
#[cfg(test)]
mod tests;

#[derive(Clone)]
struct Binding {
    task: String,
    project: String,
    repo: String,
    target: String,
    branch: String,
    base: String,
    root: Option<String>,
    owned: bool,
    phase: String,
    reason: Option<String>,
    merge_head: Option<String>,
    checkout_id: Option<String>,
    external_removed: bool,
}

const COLUMNS: &str = "SELECT task_id,project_id,repo_id,target,branch,base_commit,root_id,owned,phase,reason,merge_head,checkout_id,external_removed FROM task_worktrees";
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Binding> {
    Ok(Binding {
        task: r.get(0)?,
        project: r.get(1)?,
        repo: r.get(2)?,
        target: r.get(3)?,
        branch: r.get(4)?,
        base: r.get(5)?,
        root: r.get(6)?,
        owned: r.get(7)?,
        phase: r.get(8)?,
        reason: r.get(9)?,
        merge_head: r.get(10)?,
        checkout_id: r.get(11)?,
        external_removed: r.get(12)?,
    })
}
fn get(c: &Connection, task: &str, project: &str) -> Result<Option<Binding>> {
    Ok(c.query_row(
        &format!("{COLUMNS} WHERE task_id=? AND project_id=?"),
        params![task, project],
        row,
    )
    .optional()?)
}
fn for_task(c: &Connection, task: &str) -> Result<Vec<Binding>> {
    let mut q = c.prepare(&format!("{COLUMNS} WHERE task_id=? ORDER BY project_id"))?;
    let rows = q.query_map([task], row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Binding {
    fn repo(&self, c: &Connection) -> Result<PathBuf> {
        items::repo_path(c, &self.project, &self.repo)
    }
    fn path(&self, c: &Connection) -> Result<PathBuf> {
        let id = self
            .root
            .as_deref()
            .ok_or_else(|| other("任务工作树尚未就绪"))?;
        let p = paths::get_workspace_path_conn(c, id)?
            .filter(|p| {
                p.project_id == self.project && super::path_identity(&p.canonical_path) == id
            })
            .ok_or_else(|| other("任务目录已解除关联"))?;
        Ok(p.canonical_path.into())
    }
    fn checked(&self, c: &Connection) -> Result<(PathBuf, PathBuf)> {
        if self.phase != "ready" {
            return Err(other("任务工作树尚未就绪，请核对任务开发目录"));
        }
        let repo = self.repo(c)?;
        let path = self.path(c)?;
        self.verify(&repo, &path)?;
        Ok((repo, path))
    }
    fn verify(&self, repo: &Path, path: &Path) -> Result<()> {
        if self.owned {
            git::verify_identity(path, self.checkout_id.as_deref())?;
            git::verify(repo, path, &self.branch, &self.base)
        } else {
            git::verify_root(repo, path, &self.branch, &self.base)
        }
    }
    fn tasks(&self, c: &Connection) -> Result<Vec<String>> {
        let mut q=c.prepare("SELECT task_id FROM task_worktrees WHERE project_id=? AND repo_id=? AND branch=? AND external_removed=0 AND phase!='merged' ORDER BY task_id")?;
        let rows = q.query_map(params![self.project, self.repo, self.branch], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    fn idle(&self, c: &Connection) -> Result<bool> {
        Ok(!c.query_row("SELECT EXISTS(SELECT 1 FROM task_worktrees b JOIN workstreams w ON w.id=b.task_id
            WHERE b.project_id=? AND b.repo_id=? AND b.branch=? AND b.external_removed=0 AND b.phase!='merged'
            AND (w.status NOT IN ('completed','cancelled') OR EXISTS(SELECT 1 FROM dispatches d WHERE d.task_id=w.id AND (d.active=1 OR (d.stop_verified=0 AND d.delivery IN ('uncertain','delivered'))))))",
            params![self.project,self.repo,self.branch], |r|r.get::<_,bool>(0))?)
    }
    fn snapshot(&self, c: &Connection, private: bool) -> Result<Snapshot> {
        let mut out = json!({"project_id":self.project,"branch":self.branch,"target":self.target,"base_commit":self.base,
            "owned":self.owned,"state":self.phase,"task_ids":self.tasks(c)?});

        if self.external_removed {
            out["external_removed"] = json!(true);
            if self.phase != "merged" {
                out["state"] = json!("removed");
                out["reason"] = json!("已在外部移除，未核实合入。仅解除目录登记，任务历史已保留。");
            } else {
                out["merged_head"] = json!(self.merge_head);
            }
        } else if private && self.phase != "merged" {
            out["root_id"] = json!(self.root);
            if let Ok(path) = self.path(c) {
                out["path"] = json!(path);
            }
            if let Some(reason) = self.reason.as_deref().filter(|s| *s != git::WAITING) {
                out["reason"] = json!(reason);
                if self.phase == "ready" && self.idle(c)? {
                    out["cleanup_status"] = json!(git::cleanup_status(reason));
                }
            }
        }
        let paths = (self.phase == "ready")
            .then(|| self.repo(c).and_then(|repo| Ok((repo, self.path(c)?))));
        Ok(Snapshot {
            binding: self.clone(),
            paths,
            out,
            private,
        })
    }
}

// Reading an entire board must not monopolize the database while Git runs.
pub(crate) struct Snapshot {
    binding: Binding,
    paths: Option<Result<(PathBuf, PathBuf)>>,
    out: Value,
    private: bool,
}
impl Snapshot {
    pub(crate) fn resolve(self, conflict: bool) -> Value {
        let Self {
            binding,
            paths,
            mut out,
            private,
        } = self;
        let Some(paths) = paths else { return out };
        let status = (|| -> Result<()> {
            let (repo, path) = paths?;
            binding.verify(&repo, &path)?;
            let comparison = git::compare(&repo, &binding.branch, &binding.target, conflict);
            let dirty = git::dirty(&path)?;
            out["dirty"] = json!(dirty);
            if binding.owned && !comparison.as_ref().is_ok_and(|d| d.ahead == 0) {
                let head = match &comparison {
                    Ok(diff) => diff.head.clone(),
                    Err(_) => git::branch_tip(&repo, &binding.branch)?,
                };
                if head != binding.base {
                    if let Ok(Some(actual)) =
                        git::merged_into(&repo, &binding.branch, &binding.target, &head)
                    {
                        out["head"] = json!(head);
                        out["state"] = json!("merged");
                        out["merged_into"] = json!(actual);
                        return Ok(());
                    }
                }
            }
            let diff = comparison?;
            out["head"] = json!(diff.head);
            out["target_head"] = json!(diff.target_head);
            out["ahead"] = json!(diff.ahead);
            out["behind"] = json!(diff.behind);
            out["state"] = json!(if diff.conflict {
                "conflict"
            } else if diff.ahead > 0 {
                "pending_merge"
            } else if dirty {
                "ready"
            } else if diff.head != binding.base || !binding.owned {
                "merged"
            } else {
                "ready"
            });
            Ok(())
        })();
        if let Err(e) = status {
            out["state"] = json!("blocked");
            if private {
                if out["cleanup_status"].is_null() {
                    out["reason"] = json!(e.to_string());
                }
            }
            out["path"] = Value::Null;
        }
        out
    }
}

pub(crate) fn snapshot(c: &Connection, task: &str, private: bool) -> Result<Vec<Snapshot>> {
    for_task(c, task)?
        .iter()
        .map(|b| b.snapshot(c, private))
        .collect()
}
#[tauri::command]
pub(crate) async fn check_task_merge(
    state: State<'_, AppState>,
    task_id: String,
    project_id: String,
) -> Result<Value> {
    let db = state.db.clone();
    run_on_blocking_worker(move || {
        let c = db.read();
        let row = get(&c, &task_id, &project_id)?
            .ok_or_else(|| other("任务没有该目录"))?
            .snapshot(&c, true)?;
        drop(c);
        Ok(row.resolve(true))
    })
    .await?
}

pub(super) fn project_snapshots(c: &Connection, project: &str) -> Result<Vec<Snapshot>> {
    let mut q = c.prepare(&format!(
        "{COLUMNS} WHERE project_id=? AND root_id IS NOT NULL AND external_removed=0 AND phase!='merged' GROUP BY root_id"
    ))?;
    let mut result = Vec::new();
    for b in q.query_map([project], row)? {
        let b = b?;
        let mut pending = b.snapshot(c, true)?;
        let v = &mut pending.out;
        v["item_id"] = json!("");
        v["active"] = json!(!b.idle(c)?);
        let mut sessions=c.prepare("SELECT DISTINCT d.target_session_id FROM dispatches d JOIN task_worktrees b ON b.task_id=d.task_id AND d.project_id=b.project_id
          WHERE b.root_id=?1 AND d.active=1 AND d.target_session_id!='' AND NOT EXISTS(SELECT 1 FROM item_worktrees i WHERE i.message_id=d.message_id)
          UNION SELECT w.lead_session_id FROM workstreams w JOIN task_worktrees b ON b.task_id=w.id
          WHERE b.root_id=?1 AND w.status='active' AND w.lead_session_id IS NOT NULL")?;
        let targets = sessions
            .query_map([&b.root], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        v["session_ids"] = json!(targets);
        result.push(pending)
    }
    Ok(result)
}

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    project_id: String,
    branch: Option<String>,
    base: Option<String>,
    reuse_task_id: Option<String>,
    root_id: Option<String>,
}
#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(untagged)]
pub(crate) enum Development {
    Default(bool),
    Projects(Vec<Config>),
}

fn single_project(c: &Connection, task: &str) -> Result<String> {
    c.query_row(
        "SELECT min(project_id) FROM workstream_projects WHERE workstream_id=? HAVING count(*)=1",
        [task],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| other("多项目任务请指定开发项目"))
}

fn configure(c: &Connection, task: &str, lead: &str, config: Config) -> Result<()> {
    let Config {
        project_id: project,
        branch,
        base,
        reuse_task_id,
        root_id,
    } = config;
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM workstream_projects WHERE workstream_id=? AND project_id=?)",
        params![task, project],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(other("开发目录须属于任务关联的本地项目"));
    }
    if let Some(old) = get(c, task, &project)? {
        if !old.external_removed
            && old.phase == "blocked"
            && branch.is_none()
            && root_id.is_none()
            && reuse_task_id.is_none()
            && base.is_none()
        {
            return retry(c, &old);
        }
        return Err(other("此项目已关联开发目录，不能覆盖"));
    }
    if c.query_row("SELECT EXISTS(SELECT 1 FROM dispatches WHERE task_id=? AND (active=1 OR (delivery IN ('uncertain','delivered') AND stop_verified=0)))",[task],|r|r.get::<_,bool>(0))?{
        return Err(other("请先核实任务的在途派工"))
    }
    if let Some(id) = reuse_task_id {
        if branch.is_some() || root_id.is_some() || base.is_some() {
            return Err(other("复用任务时只需提供项目及原任务"));
        }
        let old = get(c, &id, &project)?.ok_or_else(|| other("未找到可共享的开发目录"))?;
        old.checked(c)?;
        c.execute("INSERT INTO task_worktrees(task_id,project_id,repo_id,target,branch,base_commit,root_id,owned,phase,checkout_id)
            SELECT ?1,project_id,repo_id,target,branch,base_commit,root_id,owned,phase,checkout_id FROM task_worktrees WHERE task_id=?2 AND project_id=?3",params![task,id,project])?;
        if let Some(root) = &old.root {
            resume_root(c, root)?;
        }
        return Ok(());
    }
    let (repo_id, repo) = items::source(c, &project, lead)?;
    let target = match base {
        Some(t) => t,
        None => git::inspect(&repo)?.1,
    };
    let tip = git::branch_tip(&repo, &target)?;
    let owned = root_id.is_none();
    let (branch, base) = if let Some(ref root) = root_id {
        let p = items::repo_path(c, &project, root)?;
        let (head, actual) = git::inspect(&p)?;
        if branch.as_ref().is_some_and(|b| b != &actual) {
            return Err(other("工作目录分支与指定分支不一致"));
        }
        git::verify_root(&repo, &p, &actual, &head)?;
        (actual, head)
    } else {
        let name = branch.unwrap_or_else(|| format!("noending/task-{}", new_id()));
        git::task_path(&repo, &name)?;
        if git::branch_tip(&repo, &name).is_ok() {
            return Err(other("分支已经存在，请明确关联工作目录或复用原任务"));
        }
        (name, tip)
    };
    if branch.eq_ignore_ascii_case(&target) || c.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_worktrees WHERE external_removed=0 AND phase!='merged' AND (root_id=? OR (project_id=? AND branch=?)))",
        params![root_id,project,branch],|r|r.get::<_,bool>(0))? {return Err(other("开发分支与目标分支相同或已被使用"))}
    c.execute("INSERT INTO task_worktrees(task_id,project_id,repo_id,target,branch,base_commit,root_id,owned,phase)
        VALUES(?,?,?,?,?,?,?,?,?)",params![task,project,repo_id,target,branch,base,root_id,owned,if owned{"pending"}else{"ready"}])?;
    Ok(())
}

fn resume_root(c: &Connection, root: &str) -> Result<()> {
    c.execute(
        "UPDATE task_worktrees SET merge_head=NULL,reason=NULL WHERE root_id=? AND phase='ready'",
        [root],
    )?;
    crate::storage::mailbox::resolve_issue(c, &format!("tree:{root}"))
}

fn retry(c: &Connection, b: &Binding) -> Result<()> {
    if !b.owned {
        b.checked(c)?;
        return Ok(());
    }
    c.execute(
        "UPDATE task_worktrees SET phase='pending',reason=NULL WHERE task_id=? AND project_id=?",
        params![b.task, b.project],
    )?;
    Ok(())
}

pub(super) fn configure_task(c: &Connection, task: &str, name: &str, args: &Value) -> Result<bool> {
    let input = args
        .get("development")
        .filter(|v| !v.is_null() && **v != false);
    if !matches!(name, "task_create" | "task_update") {
        return Ok(false);
    }
    if input.is_none() && name == "task_create" {
        return Ok(false);
    }
    if c.query_row("SELECT EXISTS(SELECT 1 FROM task_worktrees b WHERE task_id=? AND NOT EXISTS(SELECT 1 FROM workstream_projects p WHERE p.workstream_id=b.task_id AND p.project_id=b.project_id))",[task],|r|r.get::<_,bool>(0))?{
        return Err(other("请保留开发目录所属项目"))
    }
    if args["status"] == "active" {
        for b in for_task(c, task)? {
            if b.phase == "merged" || b.external_removed {
                let base = git::branch_tip(&b.repo(c)?, &b.target)?;
                c.execute("UPDATE task_worktrees SET phase='pending',root_id=NULL,owned=1,branch=?,base_commit=?,reason=NULL,merge_head=NULL,checkout_id=NULL,external_removed=0 WHERE task_id=? AND project_id=?",
                    params![format!("noending/task-{}",new_id()),base,task,b.project])?;
            } else {
                if let Some(root) = &b.root {
                    resume_root(c, root)?;
                }
                if b.owned && b.phase == "blocked" {
                    retry(c, &b)?;
                } else {
                    b.checked(c)?;
                }
            }
        }
    }
    if let Some(value) = input {
        let (lead, status): (Option<String>, String) = c.query_row(
            "SELECT lead_session_id,status FROM workstreams WHERE id=?",
            [task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !matches!(status.as_str(), "draft" | "active" | "paused") {
            return Err(other("请先重开任务"));
        }
        let configs = match serde_json::from_value::<Development>(value.clone())? {
            Development::Default(true) => vec![Config {
                project_id: single_project(c, task)?,
                branch: None,
                base: None,
                reuse_task_id: None,
                root_id: None,
            }],
            Development::Projects(v) if !v.is_empty() => v,
            _ => return Err(other("请指定有效的开发项目")),
        };
        for config in configs {
            configure(c, task, lead.as_deref().unwrap_or_default(), config)?;
        }
    }
    Ok(input.is_some() || (args["status"] == "active" && !for_task(c, task)?.is_empty()))
}

fn by_message(c: &Connection, mid: &str) -> Result<Option<Binding>> {
    Ok(c.query_row(&format!("{COLUMNS} WHERE external_removed=0 AND phase!='merged' AND (task_id,project_id) IN (SELECT task_id,project_id FROM dispatches WHERE message_id=? AND active=1)"),[mid],row).optional()?)
}

pub(super) fn inherited_info(c: &Connection, mid: &str) -> Result<Option<Value>> {
    let Some(b) = by_message(c, mid)? else {
        return Ok(None);
    };
    let item: String = c.query_row(
        "SELECT item_id FROM dispatches WHERE message_id=?",
        [mid],
        |r| r.get(0),
    )?;
    let path = if b.phase == "ready" {
        b.path(c).ok()
    } else {
        None
    };
    Ok(Some(
        json!({"item_id":item,"path":path,"root_id":b.root,"branch":b.branch,"target":b.target,"base_commit":b.base,"shared":true}),
    ))
}
pub(super) fn check_inherited(c: &Connection, mid: &str) -> Result<()> {
    if let Some(b) = by_message(c, mid)? {
        b.checked(c)
            .map_err(|e| crate::error::AppError::WorktreeUnavailable(e.to_string()))?;
    }
    Ok(())
}

// Isolated children fork the task's committed HEAD. The path of the Git
// repository stays separate from the base, so worktrees remain siblings.
pub(super) fn parent(
    c: &Connection,
    task: &str,
    project: &str,
) -> Result<Option<(String, String, String)>> {
    let Some(b) = get(c, task, project)? else {
        return Ok(None);
    };
    let (_, path) = b.checked(c)?;
    let (head, branch) = git::inspect(&path)?;
    if branch != b.branch {
        return Err(other("开发分支已改变"));
    }
    Ok(Some((b.repo, head, branch)))
}

fn heads(a: &Value) -> Result<(&str, &str)> {
    Ok((
        a["head"]
            .as_str()
            .ok_or_else(|| other("请先核对开发分支提交 head"))?,
        a["target_head"]
            .as_str()
            .ok_or_else(|| other("请先核对目标分支提交 target_head"))?,
    ))
}

pub(super) fn merge_task(c: &Connection, task: &str, a: &Value) -> Result<Value> {
    let project = match a["project_id"].as_str() {
        Some(p) => p.to_owned(),
        None => single_project(c, task)?,
    };
    let b = get(c, task, &project)?.ok_or_else(|| other("任务未配置开发分支"))?;
    lifecycle::ensure_mergeable(c, &b)?;
    let (repo, path) = b.checked(c)?;
    if git::dirty(&path)? {
        return Err(other("开发目录仍有未提交修改，请核对成果"));
    }
    let (head, target_head) = heads(a)?;
    let _guard = crate::commands::git::mutation_guard()?;
    let result = git::merge(&repo, &b.branch, &b.target, head, target_head)?;
    if b.owned {
        c.execute("UPDATE task_worktrees SET merge_head=?1 WHERE root_id=?2 AND phase='ready' AND owned=1",
            params![head, b.root])?;
    }
    for id in b.tasks(c)? {
        task_flow::touch(c, &id)?;
    }
    let mut response = serde_json::to_value(result)?;
    response["project_id"] = json!(project);
    response["branch"] = json!(b.branch);
    response["target"] = json!(b.target);
    Ok(response)
}

/// Preflight every owned project before publishing anything. A Git ref is
/// outside SQLite: on retry a published index is clean and needs no commit.
pub(super) fn deliver(c: &Connection, task: &str) -> Result<Vec<Value>> {
    let bindings = for_task(c, task)?;
    if !bindings.iter().any(|b| b.owned) {
        return Ok(vec![]);
    }
    let _guard = crate::commands::git::mutation_guard()?;
    let mut plans = Vec::new();
    for b in bindings.iter().filter(|b| b.owned) {
        let (_, path) = b.checked(c)?;
        if let Some(plan) = git::Delivery::prepare(&path, &b.branch, b.checkout_id.as_deref())? {
            if b.tasks(c)?.len() != 1 {
                return Err(other("多个任务共用分支，请先核对归属并单独提交"));
            }
            plans.push((b, plan));
        }
    }
    let title: String = c.query_row("SELECT title FROM workstreams WHERE id=?", [task], |r| {
        r.get(0)
    })?;
    let mut commits = Vec::new();
    for (b, plan) in plans {
        let oid = plan
            .publish(&title)
            .map_err(|e| other(format!("任务交付未完成，已提交的成果保留在原分支。{e}")))?;
        commits.push(json!({"project_id":b.project,"branch":b.branch,"head":oid}));
    }
    Ok(commits)
}

/// A positive review is sufficient only for the item's original, managed
/// task branch. Shared work is committed at close, peer work on its own host.
pub(super) fn accept_item(
    c: &Connection,
    task: &str,
    dispatch: &str,
    a: &Value,
    reviewed: &mut Value,
) -> Result<()> {
    let isolated = c.query_row(
        "SELECT i.message_id,i.project_id,i.branch,i.target,i.checkout_id,t.title
         FROM item_worktrees i JOIN dispatches d ON d.message_id=i.message_id AND d.item_id=i.item_id
         JOIN task_items t ON t.id=d.item_id AND t.task_id=d.task_id
         WHERE d.task_id=? AND d.id=? AND i.origin='' AND i.state!='remote'",
        params![task,dispatch],
        |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
            r.get::<_,String>(3)?,r.get::<_,Option<String>>(4)?,r.get::<_,String>(5)?)),
    ).optional()?;
    let explicit = a["merge"] == true;
    let Some((mid, project, branch, target, identity, title)) = isolated else {
        return if explicit {
            Err(other("仅本机隔离事项支持验收并合并"))
        } else {
            Ok(())
        };
    };
    let _guard = crate::commands::git::mutation_guard()?;
    let checkout = items::checked_path(c, &mid)?.ok_or_else(|| other("事项工作目录已失效"))?;
    let path = checkout.as_path();
    let parent = get(c, task, &project)?;
    let auto = parent.as_ref().is_some_and(|b| b.owned);
    if auto && a["merge"] == false {
        return Err(other("验收通过将合入托管任务分支，请核对后提交验收"));
    }
    let destination = match parent {
        Some(b) if b.branch != target => return Err(other("原事项的目标分支已变化")),
        Some(b) if auto || explicit => Some(b.checked(c)?.1),
        None if explicit => Some(path.to_owned()),
        _ => None,
    };
    let before = git::branch_tip(path, &branch)?;
    let tip = git::branch_tip(path, &target)?;
    if explicit || !a["head"].is_null() || !a["target_head"].is_null() {
        let (head, expected) = heads(a)?;
        if head != before || expected != tip {
            return Err(other("分支或目标提交已变化，请刷新后重新确认"));
        }
    }
    if let Some(dest) = destination.as_ref().filter(|_| auto) {
        if git::dirty(dest)? {
            return Err(other("任务工作树有未提交改动，无法安全合入事项，请先核对"));
        }
    }
    let head = if let Some(plan) = git::Delivery::prepare(path, &branch, identity.as_deref())? {
        let head = plan.publish(&title)?;
        reviewed["committed_head"] = json!(head);
        head
    } else {
        before
    };
    if let Some(dest) = destination {
        let result = git::merge(&dest, &branch, &target, &head, &tip).map_err(|e| {
            other(format!(
                "事项验收未完成，已保留事项分支 {branch}（{head}）。{e}"
            ))
        })?;
        reviewed["merged_commit"] = json!(result.merged_commit);
        if let Some(warning) = result.cleanup_warning {
            reviewed["cleanup_warning"] = warning.into();
        }
    }
    Ok(())
}

// Only local callers with access to the execution directory get live Git details.
pub(super) fn enrich_item(target: &str, tree: &mut Value) {
    let Some(path) = tree["path"].as_str() else {
        return;
    };
    let data = (|| -> Result<_> {
        let check = git::compare(
            Path::new(path),
            tree["branch"].as_str().unwrap_or_default(),
            target,
            false,
        )?;
        Ok((check, git::dirty(Path::new(path))?))
    })();
    if let Ok((check, dirty)) = data {
        tree["target"] = json!(target);
        tree["head"] = json!(check.head);
        tree["target_head"] = json!(check.target_head);
        tree["ahead"] = json!(check.ahead);
        tree["dirty"] = json!(dirty);
    }
}
