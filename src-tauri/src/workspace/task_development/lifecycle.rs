use super::*;
use crate::commands::git::mutation_guard;
use sha2::{Digest, Sha256};

fn notice(c: &Connection, b: &Binding, kind: &str, text: &str) -> Result<()> {
    let lead: Option<String> = c
        .query_row(
            "SELECT lead_session_id FROM workstreams WHERE id=? AND visibility='normal'",
            [&b.task],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let Some(lead) = lead {
        let key = format!(
            "task-git:{:x}",
            Sha256::digest(serde_json::to_vec(&(
                &lead, &b.task, &b.project, &b.branch, kind
            ))?)
        );
        crate::storage::mailbox::insert_task_notice(c, &lead, &key, text, &b.task, None)?;
    }
    Ok(())
}

// Persist the binding before any filesystem work. If creation was interrupted,
// never claim a pre-existing directory or silently substitute the project root.
fn prepare(db: &Db, b: &Binding) -> Result<()> {
    let repo = b.repo(&db.read())?;
    let path = git::task_path(&repo, &b.branch)?;
    if b.root.is_some() {
        if b.path(&db.read())? != path {
            return Err(other("任务工作目录登记不符"));
        }
        if !path.try_exists()? {
            git::attach(&repo, &path, &b.branch, &b.base)?;
        }
        git::verify(&repo, &path, &b.branch, &b.base)?;
    } else {
        git::create(&repo, &path, &b.branch, &b.base)?;
    }
    let canonical = super::super::resolver::physical_directory(
        path.to_str().ok_or_else(|| other("开发目录路径无效"))?,
    )
    .filter(|s| Path::new(s) == path)
    .ok_or_else(|| other("开发目录发生变化"))?;
    db.tx(|c|{
        let root=paths::insert_workspace_path_conn(c,&canonical,&b.project)?;
        if !paths::get_workspace_path_conn(c,&root)?.is_some_and(|p|p.project_id==b.project && p.canonical_path==canonical){
            return Err(other("开发目录已由其他项目使用"))
        }
        paths::update_workspace_path_observation_conn(c,&root,true,crate::domain::git_state::DETECTED,Some("linked"))?;
        if c.execute("UPDATE task_worktrees SET phase='ready',root_id=?,reason=NULL WHERE task_id=? AND project_id=? AND phase='pending' AND branch=?",
            params![root,b.task,b.project,b.branch])?!=1{return Err(other("开发绑定已变化，保留原工作目录"))}
        task_flow::touch(c,&b.task)
    })
}

pub(crate) fn prepare_pending(db: &Db, task: Option<&str>) -> Result<bool> {
    let pending = {
        let c = db.read();
        let mut q = c.prepare(&format!(
            "{COLUMNS} WHERE phase='pending' AND (?1 IS NULL OR task_id=?1)"
        ))?;
        let rows = q.query_map([task], row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if pending.is_empty() {
        return Ok(false);
    }
    let _guard = mutation_guard()?;
    for b in pending {
        if !get(&db.read(), &b.task, &b.project)?
            .is_some_and(|x| x.phase == "pending" && x.branch == b.branch)
        {
            continue;
        }
        if let Err(err) = prepare(db, &b) {
            db.tx(|c|{
                if c.execute("UPDATE task_worktrees SET phase='blocked',reason=? WHERE task_id=? AND project_id=? AND branch=? AND phase='pending'",
                    params![err.to_string(),b.task,b.project,b.branch])?==1{
                    task_flow::touch(c,&b.task)?;
                    notice(c,&b,"prepare","任务开发目录准备失败，已停止在该目录派工。")?;
                }
                Ok(())
            })?;
        }
    }
    Ok(true)
}

fn in_use(c: &Connection, b: &Binding) -> Result<()> {
    if !b.idle(c)? {
        return Err(other("共享分支仍有关联任务或派工未结束"));
    }
    if c.query_row("SELECT EXISTS(SELECT 1 FROM item_worktrees w WHERE w.repo_id=? AND w.target=? AND w.origin='' AND w.state!='remote')",
        params![b.repo,b.branch],|r|r.get::<_,bool>(0))?{
        return Err(other(git::CHILD))
    }
    Ok(())
}
pub(super) fn ensure_mergeable(c: &Connection, b: &Binding) -> Result<()> {
    in_use(c, b)?;
    if c.query_row("SELECT count(DISTINCT w.lead_session_id)>1 OR count(w.lead_session_id)!=count(*)
        FROM task_worktrees t JOIN workstreams w ON t.task_id=w.id WHERE t.project_id=? AND t.repo_id=? AND t.branch=? AND t.phase!='merged'",
        params![b.project,b.repo,b.branch],|r|r.get::<_,bool>(0))?{
        return Err(other("共享分支关联不同负责人，请先协调合并"))
    }
    Ok(())
}

fn has_completed_task(c: &Connection, root: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_worktrees t JOIN workstreams w ON t.task_id=w.id
        WHERE t.root_id=? AND w.status='completed')",
        [root],
        |r| r.get::<_, bool>(0),
    )?)
}

fn reclaim(c: &Connection, live: &[crate::terminal::TerminalSummary], b: &Binding) -> Result<()> {
    in_use(c, b)?;
    let (repo, path) = b.checked(c)?;
    let root = b
        .root
        .as_deref()
        .ok_or_else(|| other("没有可回收的工作树"))?;
    let name = path.to_str().ok_or_else(|| other("工作目录无效"))?;
    if !b.owned {
        return Err(other("用户登记的目录不会自动回收"));
    }
    if git::branch_tip(&repo, &b.branch)? == b.base && has_completed_task(c, root)? {
        return Err(other("分支尚无新提交，保留开发目录"));
    }
    items::check_idle(c, live, root, name)?;
    let tasks = b.tasks(c)?;
    let landing = git::cleanup(&repo, &path, &b.branch, &b.base, &b.target)?;
    c.execute(
        "DELETE FROM workspace_paths WHERE id=? AND project_id=? AND canonical_path=?",
        params![root, b.project, name],
    )?;
    // Reopen from the branch containing the delivered work, even when the
    // original integration branch has since been retired.
    c.execute("UPDATE task_worktrees SET phase='merged',target=?,root_id=NULL,reason=NULL WHERE root_id=? AND owned=1",params![landing,root])?;
    for task in tasks {
        task_flow::touch(c, &task)?;
    }
    Ok(())
}
pub(crate) fn cleanup(
    db: &Db,
    registry: &TerminalRegistry,
    project: &str,
    root: &str,
) -> Result<()> {
    let _guard = mutation_guard()?;
    let live = registry.list();
    db.tx(|c| {
        let b = c.query_row(
            &format!("{COLUMNS} WHERE project_id=? AND root_id=? AND phase='ready' LIMIT 1"),
            params![project, root],
            row,
        )?;
        reclaim(c, &live, &b)
    })
}

// Check finished groups periodically, including branches merged outside the app.
// A pending merge alone needs no reminder.
pub(crate) fn tick(db: &Db, registry: &TerminalRegistry) -> Result<bool> {
    let groups = {
        let c = db.read();
        let mut q=c.prepare(&format!("{COLUMNS} WHERE phase='ready' AND owned=1 AND task_id IN (SELECT id FROM workstreams WHERE status IN ('completed','cancelled')) GROUP BY root_id"))?;
        let rows = q.query_map([], row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    // Child checkouts must be reaped before their parent can be released.
    let mut changed = items::retry_retained(db, registry)?;
    for b in groups {
        let Some(root) = b.root.as_deref() else {
            continue;
        };
        if !b.idle(&db.read())? {
            continue;
        }
        // Avoid the writer lock and notices for ordinary pending merges.
        let repo = b.repo(&db.read());
        if let Ok(repo) = repo {
            if let Ok(head) = git::branch_tip(&repo, &b.branch) {
                if head == b.base && has_completed_task(&db.read(), root)? {
                    continue;
                }
                if matches!(
                    git::merged_into(&repo, &b.branch, &b.target, &head),
                    Ok(None)
                ) {
                    continue;
                }
            }
        }
        match cleanup(db, registry, &b.project, root) {
            Ok(()) => changed = true,
            Err(e) => {
                if mutation_guard().is_err() {
                    continue;
                }
                let reason = e.to_string();
                changed|=db.tx(|c|{
                    if c.execute("UPDATE task_worktrees SET reason=?1 WHERE root_id=?2 AND phase='ready' AND reason IS NOT ?1",params![reason,root])?==0{return Ok(false)}
                    for task in b.tasks(c)?{
                        if let Some(binding)=get(c,&task,&b.project)?{
                            notice(c,&binding,"cleanup","任务工作树无法安全回收，已保留目录和分支。")?;
                            task_flow::touch(c,&task)?;
                        }
                    }
                    Ok(true)
                })?;
            }
        }
    }
    Ok(changed)
}
