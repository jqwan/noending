//! The dispatch owns the instruction. Its optional worktree is keyed by
//! originating workspace and item, so a returned round keeps its changes.
use super::{dispatch, linked_tasks, task_development::incidents, worktree_git as git};
use crate::{
    commands::{run_on_blocking_worker, AppState},
    error::{other, AppError, Result},
    storage::{new_id, now, workspace as paths, Db},
    terminal::TerminalRegistry,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Wire {
    pub item_id: String,
    pub base_commit: String,
    pub branch: String,
}

pub(crate) fn managed(c: &Connection, id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM item_worktrees WHERE root_id=?1) OR EXISTS(SELECT 1 FROM task_worktrees WHERE root_id=?1 AND owned=1)",
        [id],
        |r| r.get(0),
    )?)
}
pub(crate) fn outgoing(c: &Connection, mid: &str) -> Result<Option<Wire>> {
    Ok(c.query_row("SELECT item_id,base_commit,branch FROM item_worktrees WHERE message_id=? AND state='remote'",[mid],|r|Ok(Wire{item_id:r.get(0)?,base_commit:r.get(1)?,branch:r.get(2)?})).optional()?)
}

// Never derive a path from a peer's project name, session or absolute path.
fn suffix(branch: &str) -> Result<&str> {
    branch
        .strip_prefix("noending/")
        .filter(|v| uuid::Uuid::parse_str(v).is_ok_and(|u| u.to_string() == *v && !u.is_nil()))
        .ok_or_else(|| other("无效的隔离分支"))
}
fn location(repo: &Path, branch: &str) -> Result<PathBuf> {
    let parent = repo.parent().ok_or_else(|| other("仓库缺少父目录"))?;
    Ok(parent.join(".noending-worktrees").join(suffix(branch)?))
}
pub(super) fn repo_path(c: &Connection, project: &str, repo: &str) -> Result<PathBuf> {
    let p = paths::get_workspace_path_conn(c, repo)?
        .filter(|p| p.project_id == project)
        .ok_or_else(|| other("原工作目录已解除关联"))?;
    let canonical = super::resolver::physical_directory(&p.canonical_path)
        .ok_or_else(|| other("原工作目录不可用"))?;
    if super::path_identity(&canonical) != repo || managed(c, repo)? {
        return Err(other("原工作目录与登记不符"));
    }
    Ok(canonical.into())
}
pub(super) fn source(c: &Connection, project: &str, lead: &str) -> Result<(String, PathBuf)> {
    let preferred = Db::get_session_conn(c, lead)?.and_then(|s| s.workspace_path_id);
    let mut rows = paths::list_workspace_paths_for_project_conn(c, project)?;
    rows.sort_by_key(|p| {
        (
            preferred.as_ref() != Some(&p.id),
            p.git_kind.as_deref() != Some("main"),
        )
    });
    for row in rows {
        if let Ok(path) = repo_path(c, project, &row.id) {
            if path.join(".git").exists() {
                return Ok((row.id, path));
            }
        }
    }
    Err(other("隔离派工需要已登记的本地 Git 仓库"))
}

pub(crate) fn reserve(
    c: &Connection,
    item: &str,
    mid: &str,
    project: &str,
    lead: &str,
    isolated: Option<bool>,
) -> Result<()> {
    let existing = c
        .query_row(
            "SELECT project_id,state,repo_id FROM item_worktrees WHERE origin='' AND item_id=?",
            [item],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let task: String = c.query_row(
        "SELECT task_id FROM dispatches WHERE message_id=?",
        [mid],
        |r| r.get(0),
    )?;
    let configured: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_worktrees WHERE task_id=?)",
        [&task],
        |r| r.get(0),
    )?;
    if existing.is_none() && isolated != Some(true) && !configured {
        return Ok(());
    }
    if project.is_empty() {
        return Err(other("隔离派工需要项目目录"));
    }
    let remote = project.starts_with("peer:");
    let local = if remote {
        linked_tasks::isolation_source(c, project)?
    } else {
        project.to_owned()
    };
    let state = if remote { "remote" } else { "pending" };
    if let Some((bound, phase, repo)) = existing {
        if bound != project || isolated == Some(false) || phase == "removing" {
            return Err(other("事项已有隔离工作树，不能改换项目或降级派工"));
        }
        repo_path(c, &local, &repo)?;
        crate::storage::mailbox::resolve_issue(c, &format!("item-tree:{item}"))?;
        c.execute("UPDATE item_worktrees SET message_id=?,state=?,finished=0,reason=NULL WHERE origin='' AND item_id=?",params![mid,state,item])?;
        return Ok(());
    }
    let parent = super::task_development::parent(c, &task, &local)?;
    // Never send a local directory to a peer. A matching repository gets an
    // item checkout at the frozen task commit on the execution device.
    if isolated != Some(true) && (!remote || parent.is_none()) {
        return Ok(());
    }
    let (repo, base, target) = if let Some(tree) = parent {
        tree
    } else {
        let (repo, path) = source(c, &local, lead)?;
        let (base, target) = git::inspect(&path).map_err(other)?;
        (repo, base, target)
    };
    c.execute("INSERT INTO item_worktrees(origin,item_id,project_id,message_id,repo_id,base_commit,target,branch,state)
      VALUES('',?,?,?,?,?,?,?,?)", params![item,project,mid,repo,base,target,format!("noending/{}",new_id()),state])?;
    Ok(())
}

pub(crate) fn incoming(c: &Connection, mid: &str, link: &str, w: &Wire) -> Result<()> {
    suffix(&w.branch)?;
    if link.is_empty()
        || !uuid::Uuid::parse_str(&w.item_id)
            .is_ok_and(|id| id.to_string() == w.item_id && !id.is_nil())
        || !matches!(w.base_commit.len(), 40 | 64)
        || !w.base_commit.bytes().all(|x| x.is_ascii_hexdigit())
    {
        return Err(other("远程隔离参数无效"));
    }
    let project:String=c.query_row("SELECT project_id FROM dispatches WHERE message_id=? AND task_id IS NULL AND workspace_id=? AND active=1",params![mid,link],|r|r.get(0))?;
    let existing=c.query_row("SELECT project_id,branch,base_commit,message_id,state FROM item_worktrees WHERE origin=? AND item_id=?",params![link,w.item_id],
       |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?))).optional()?;
    if let Some((p, b, s, old, phase)) = existing {
        if p != project || b != w.branch || s != w.base_commit || phase == "removing" {
            return Err(other("远程隔离工作树不匹配"));
        }
        if old == mid {
            return Ok(());
        }
        if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatches WHERE message_id=? AND active=1)",
            [&old],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(other("上轮工作仍在进行"));
        }
        c.execute("UPDATE item_worktrees SET message_id=?,state='pending',finished=0,reason=NULL WHERE message_id=?",params![mid,old])?;
    } else {
        // Resolve and inspect the execution machine's checkout in the scheduler.
        c.execute("INSERT INTO item_worktrees(origin,item_id,project_id,message_id,repo_id,base_commit,target,branch,state)
        VALUES(?,?,?,?,'',?,'',?,'pending')",params![link,w.item_id,project,mid,w.base_commit,w.branch])?;
    }
    Ok(())
}

pub(crate) fn finish_peer(c: &Connection, link: &str, mid: &str) -> Result<()> {
    c.execute("UPDATE item_worktrees SET finished=1 WHERE origin=?1 AND origin!='' AND message_id=?2 AND EXISTS
      (SELECT 1 FROM dispatches WHERE workspace_id=?1 AND message_id=?2 AND task_id IS NULL AND active=0 AND stop_verified=1)",params![link,mid])?;
    Ok(())
}

pub(crate) fn info(c: &Connection, mid: &str) -> Result<Option<Value>> {
    let found=c.query_row("SELECT w.item_id,w.branch,w.base_commit,p.canonical_path,p.id,w.reason FROM item_worktrees w
      LEFT JOIN workspace_paths p ON p.id=w.root_id AND p.project_id=w.project_id AND w.state IN ('ready','retained') WHERE w.message_id=?",[mid],|r|Ok(json!({
       "item_id":r.get::<_,String>(0)?,"branch":r.get::<_,String>(1)?,"base_commit":r.get::<_,String>(2)?,
       "path":r.get::<_,Option<String>>(3)?,"root_id":r.get::<_,Option<String>>(4)?,"reason":r.get::<_,Option<String>>(5)?
    }))).optional()?;
    match found {
        Some(v) => Ok(Some(v)),
        None => super::task_development::inherited_info(c, mid),
    }
}

struct Tree {
    mid: String,
    item: String,
    project: String,
    repo: String,
    branch: String,
    base: String,
    target: String,
    root: Option<String>,
    state: String,
    reason: Option<String>,
    checkout_id: Option<String>,
}
fn tree(c: &Connection, mid: &str) -> Result<Option<Tree>> {
    Ok(c.query_row(
        "SELECT message_id,project_id,repo_id,branch,base_commit,target,root_id,state,checkout_id,reason,item_id
         FROM item_worktrees WHERE message_id=?",
        [mid],
        |r| {
            Ok(Tree {
                mid: r.get(0)?,
                project: r.get(1)?,
                repo: r.get(2)?,
                branch: r.get(3)?,
                base: r.get(4)?,
                target: r.get(5)?,
                root: r.get(6)?,
                state: r.get(7)?,
                checkout_id: r.get(8)?,
                reason:r.get(9)?,item:r.get(10)?,
            })
        },
    )
    .optional()?)
}

impl Tree {
    fn paths(&self, c: &Connection) -> Result<(PathBuf, PathBuf)> {
        let repo = repo_path(c, &self.project, &self.repo)?;
        let path = location(&repo, &self.branch)?;
        if let Some(id) = &self.root {
            let record = paths::get_workspace_path_conn(c, id)?
                .ok_or_else(|| other("隔离目录已解除关联"))?;
            if record.project_id != self.project
                || Path::new(&record.canonical_path) != path
                || super::path_identity(&record.canonical_path) != *id
            {
                return Err(other("隔离工作树登记已变化"));
            }
        }
        Ok((repo, path))
    }
}

pub(super) fn check(c: &Connection, mid: &str) -> Result<()> {
    if checked_path(c, mid)?.is_none() {
        super::task_development::check_inherited(c, mid)?;
    }
    Ok(())
}

pub(super) fn checked_path(c: &Connection, mid: &str) -> Result<Option<PathBuf>> {
    let Some(t) = tree(c, mid)? else {
        return Ok(None);
    };
    if t.state != "ready" || t.root.is_none() {
        return Err(AppError::WorktreeUnavailable("隔离工作树未就绪".into()));
    }
    t.paths(c)
        .and_then(|(repo, path)| {
            git::verify_identity(&path, t.checkout_id.as_deref())?;
            git::verify(&repo, &path, &t.branch, &t.base)?;
            Ok(Some(path))
        })
        .map_err(|err| match err {
            AppError::Db(_) => err,
            _ => AppError::WorktreeUnavailable(err.to_string()),
        })
}

// Preparation and last-minute revalidation share a failure path. Never
// turn a possible write into a retry or blame the selected worker.
pub(crate) fn fail_unattempted(db: &Db, mid: &str, cause: &str) -> Result<bool> {
    db.tx(|c| {
        let changed = dispatch::transitions(
            c,
            "UPDATE dispatches SET active=0,delivery='failed',issue=?1,reason=?1,updated_at=?2
             WHERE message_id=?3 AND active=1 AND delivery='queued'
             AND attempted_at IS NULL AND accepted_at IS NULL RETURNING id",
            params![dispatch::issue::WORKTREE, now(), mid],
        )?;
        if changed {
            // Only the execution device keeps the detailed diagnostic.
            c.execute(
                "UPDATE item_worktrees SET state='retained',reason=?
                WHERE message_id=? AND state IN ('pending','ready')",
                params![format!("{}：{cause}", dispatch::issue::WORKTREE), mid],
            )?;
        }
        Ok(changed)
    })
}

#[tauri::command]
pub(crate) async fn list_item_worktrees(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<Vec<Value>> {
    let db = state.db.clone();
    run_on_blocking_worker(move || list(&db, &project_id)).await?
}
fn list(db: &Db, project: &str) -> Result<Vec<Value>> {
    let c = db.read();
    let mut q=c.prepare("SELECT p.id,p.canonical_path,w.branch,w.base_commit,w.item_id,nullif(d.target_session_id,''),coalesce(d.active,0),w.reason
 FROM item_worktrees w JOIN workspace_paths p ON p.id=w.root_id AND p.project_id=w.project_id
 LEFT JOIN dispatches d ON d.message_id=w.message_id WHERE w.project_id=? ORDER BY w.item_id")?;
    let rows=q.query_map([project],|r|Ok(json!({"root_id":r.get::<_,String>(0)?,"path":r.get::<_,String>(1)?,"branch":r.get::<_,String>(2)?,"base_commit":r.get::<_,String>(3)?,"item_id":r.get::<_,String>(4)?,"session_id":r.get::<_,Option<String>>(5)?,"active":r.get::<_,bool>(6)?,"reason":r.get::<_,Option<String>>(7)?})))?;
    let mut result = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    for entry in &mut result {
        if entry["reason"] == git::WAITING {
            entry["reason"] = Value::Null;
        }
        if let Some(reason) = entry["reason"].as_str() {
            entry["cleanup_status"] = json!(git::cleanup_status(reason));
        }
    }
    drop(q);
    let snapshots = super::task_development::project_snapshots(&c, project)?;
    // Comparing all branches can take seconds. File reads need this same reader.
    drop(c);
    result.extend(snapshots.into_iter().map(|row| row.resolve(false)));
    Ok(result)
}

#[tauri::command]
pub(crate) async fn cleanup_item_worktree(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
    root_id: String,
) -> Result<()> {
    let db = state.db.clone();
    run_on_blocking_worker(move || {
        let result = cleanup(&db, &app.state::<TerminalRegistry>(), &project_id, &root_id);
        let _ = app.emit("tasks-changed", ());
        let _ = app.emit("cli-data-changed", ());
        result
    })
    .await?
}

// Perform Git I/O outside the writer transaction. Recheck ownership before
// publishing the checkout. An existing path without our registration is never adopted.
fn prepare(db: &Db, mut t: Tree) -> Result<()> {
    if t.repo.is_empty() {
        let (repo, path) = source(&db.read(), &t.project, "")?;
        t.repo = repo;
        t.target = git::inspect(&path)?.1;
    }
    let (repo, path) = t.paths(&db.read())?;
    if t.root.is_some() {
        git::verify_identity(&path, t.checkout_id.as_deref())?;
        git::verify(&repo, &path, &t.branch, &t.base)?;
    } else {
        git::create(&repo, &path, &t.branch, &t.base)?;
    }
    let canonical =
        super::resolver::physical_directory(path.to_str().ok_or_else(|| other("工作树路径无效"))?)
            .filter(|s| Path::new(s) == path)
            .ok_or_else(|| other("工作树目录已变化"))?;
    db.tx(|c| {
        t.paths(c)?;
        let id = paths::insert_workspace_path_conn(c, &canonical, &t.project)?;
        let registered = paths::get_workspace_path_conn(c, &id)?;
        if !registered.is_some_and(|p| p.project_id == t.project && p.canonical_path == canonical) {
            return Err(other("工作树已关联其他项目"));
        }
        paths::update_workspace_path_observation_conn(
            c,
            &id,
            true,
            crate::domain::git_state::DETECTED,
            Some("linked"),
        )?;
        let changed = c.execute(
            "UPDATE item_worktrees SET root_id=?,state='ready',repo_id=?,target=?,reason=NULL,checkout_id=?
             WHERE message_id=? AND state='pending'",
            params![id, t.repo, t.target, git::checkout_identity(&path)?, t.mid],
        )?;
        if changed != 1 {
            return Err(other("隔离派工已变化，保留原目录"));
        }
        Ok(())
    })
}

// Only terminal items with a verified stop can be reclaimed. On a peer,
// completion must be positively confirmed by the originating workspace.
const ELIGIBLE: &str = "SELECT w.project_id,w.root_id,w.message_id,w.reason FROM item_worktrees w
 JOIN dispatches d ON d.message_id=w.message_id LEFT JOIN task_items i ON i.id=d.item_id
 WHERE w.root_id IS NOT NULL AND d.active=0 AND (d.stop_verified=1 OR
 (d.attempted_at IS NULL AND d.delivery IN ('failed','revoked')))
 AND ((w.origin='' AND i.status IN ('completed','cancelled')) OR (w.origin!='' AND w.finished=1))";

pub(crate) fn tick(db: &Db, registry: &TerminalRegistry) -> Result<bool> {
    let next = {
        let c = db.read();
        let mid=c.query_row("SELECT w.message_id FROM item_worktrees w JOIN dispatches d ON d.message_id=w.message_id
      WHERE w.state='pending' AND d.active=1 ORDER BY d.created_at LIMIT 1",[],|r|r.get::<_,String>(0)).optional()?;
        match mid {
            Some(ref mid) => tree(&c, mid)?,
            None => None,
        }
    };
    if let Some(t) = next {
        let mid = t.mid.clone();
        if let Err(e) = prepare(db, t) {
            fail_unattempted(db, &mid, &e.to_string())?;
        }
        return Ok(true);
    }
    let candidate = db
        .read()
        .query_row(
            &format!("{ELIGIBLE} AND w.state='ready' LIMIT 1"),
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((project, id)) = candidate {
        // First attempt. The slower maintenance pass revisits retained rows.
        let _ = cleanup(db, registry, &project, &id);
        return Ok(true);
    }
    Ok(false)
}

// Snapshot IDs before doing any Git work. cleanup() rechecks eligibility
// and reserves the exact row before it can remove anything.
pub(super) fn retry_retained(db: &Db, registry: &TerminalRegistry) -> Result<bool> {
    let rows = {
        let c = db.read();
        let mut q = c.prepare(&format!("{ELIGIBLE} AND w.state='retained'"))?;
        let rows = q.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut changed = false;
    for (project, root, mid, previous) in rows {
        // Avoid cycling the persisted state when no branch has advanced.
        if previous.as_deref() == Some(git::PENDING) {
            let prior = tree(&db.read(), &mid)?;
            if let Some(t) = prior {
                let status = t.paths(&db.read()).and_then(|(repo, path)| {
                    git::verify_identity(&path, t.checkout_id.as_deref())?;
                    git::verify(&repo, &path, &t.branch, &t.base)?;
                    let head = git::branch_tip(&repo, &t.branch)?;
                    git::merged_into(&repo, &t.branch, &t.target, &head)
                });
                if matches!(status, Ok(None)) {
                    continue;
                }
            }
        }
        match cleanup(db, registry, &project, &root) {
            Ok(()) => changed = true,
            Err(e) => changed |= previous.as_deref() != Some(e.to_string().as_str()),
        }
    }
    Ok(changed)
}

fn unoccupied(c: &Connection, root: &str, path: &str) -> Result<()> {
    if c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE workspace_path_id=?1)
   OR EXISTS(SELECT 1 FROM project_agents WHERE workspace_path_id=?1)",
        [root],
        |r| r.get::<_, bool>(0),
    )? || paths::list_workspace_paths_conn(c)?
        .iter()
        .any(|p| p.id != root && super::is_within(&p.canonical_path, path))
    {
        return Err(other(git::IN_USE));
    }
    Ok(())
}

pub(super) fn check_idle(
    c: &Connection,
    live: &[crate::terminal::TerminalSummary],
    root: &str,
    name: &str,
) -> Result<()> {
    unoccupied(c, root, name)?;
    if live.iter().any(|x| {
        x.live
            && x.cwd
                .as_ref()
                .is_some_and(|cwd| super::is_within(cwd, name))
    }) {
        return Err(other(git::IN_USE));
    }
    Ok(())
}

fn local_task(c: &Connection, mid: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT task_id FROM dispatches WHERE message_id=?",
        [mid],
        |r| r.get(0),
    )
    .optional()?
    .flatten())
}

fn cleanup(db: &Db, registry: &TerminalRegistry, project: &str, root: &str) -> Result<()> {
    if db.read().query_row(
        "SELECT EXISTS(SELECT 1 FROM task_worktrees WHERE project_id=? AND root_id=?)",
        params![project, root],
        |r| r.get::<_, bool>(0),
    )? {
        return super::task_development::cleanup(db, registry, project, root);
    }
    let _guard = crate::commands::git::cleanup_guard()?;
    let t = db.tx(|c| {
        let eligible = format!(
            "{ELIGIBLE} AND w.state IN ('ready','retained') AND w.project_id=? AND w.root_id=?"
        );
        let mid = c
            .query_row(&eligible, params![project, root], |r| r.get::<_, String>(2))
            .optional()?
            .ok_or_else(|| other("事项尚未验收或取消、未确认停止，或工作树已变化"))?;
        let t = tree(c, &mid)?.ok_or_else(|| other("工作树不存在"))?;
        c.execute(
            "UPDATE item_worktrees SET state='removing' WHERE message_id=?",
            [mid],
        )?;
        Ok(t)
    })?;
    let result = (|| -> Result<()> {
        let (repo, path) = t.paths(&db.read())?;
        let name = path.to_str().ok_or_else(|| other("工作树路径无效"))?;
        let removed = git::externally_removed(&repo, &path, &t.branch, &t.base)?;
        if !removed {
            git::verify_identity(&path, t.checkout_id.as_deref())?;
            git::verify(&repo, &path, &t.branch, &t.base)?;
            let head = git::branch_tip(&repo, &t.branch)?;
            if git::merged_into(&repo, &t.branch, &t.target, &head)?.is_none() {
                return Err(other(git::PENDING));
            }
            check_idle(&db.read(), &registry.list(), root, name)?;
            git::cleanup_checked(
                &repo,
                &path,
                &t.branch,
                &t.base,
                &t.target,
                t.checkout_id.as_deref(),
            )?;
        }
        db.tx(|c| {
            check_idle(c, &registry.list(), root, name)?;
            if removed && !git::externally_removed(&repo, &path, &t.branch, &t.base)? {
                return Err(other("清理时工作树路径重新出现"));
            }
            if let Some(task) = local_task(c, &t.mid)? {
                crate::storage::mailbox::resolve_issue(c, &format!("item-tree:{}", t.item))?;
                if removed {
                    incidents::unverified(c, &[task], Some(&t.item))?;
                } else if t.reason.is_some() {
                    super::task_flow::touch(c, &task)?;
                }
            }
            if c.execute(
                "DELETE FROM workspace_paths WHERE id=? AND canonical_path=? AND project_id=?",
                params![root, name, project],
            )? != 1
            {
                return Err(other("工作树登记已变化"));
            }
            c.execute(
                "DELETE FROM item_worktrees WHERE message_id=? AND state='removing'",
                [&t.mid],
            )?;
            Ok(())
        })
    })();
    if let Err(ref e) = result {
        db.tx(|c|{
            let next=incidents::next_reason(t.reason.as_deref(),&e.to_string());
            let updated=c.execute("UPDATE item_worktrees SET state='retained',reason=? WHERE message_id=? AND state='removing'",params![next,t.mid])?;
            if updated==1 && incidents::transition(t.reason.as_deref(),Some(&next)) {
                if let Some(task)=local_task(c,&t.mid)? {
                    incidents::changed(c,&format!("item-tree:{}",t.item),&[task],Some(&t.item),Some(&next))?;
                }
            }
            Ok(())
        })?;
    }
    result
}

// Task mutations and item cleanup contend on the same process-wide Git
// try-lock. Only serialize tests that require the first attempt to succeed.
#[cfg(test)]
pub(crate) static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(super) mod tests;
