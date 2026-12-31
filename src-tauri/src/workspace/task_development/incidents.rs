// The live binding, not a mailbox read receipt, owns outstanding cleanup.
use super::*;
use crate::storage::mailbox;
use std::collections::{BTreeMap, HashSet};

pub(crate) fn next_reason(old: Option<&str>, reason: &str) -> String {
    // Give transient locks and scratch files one recheck. Never defer
    // tracked edits, an unverified checkout or missing delivery evidence.
    let transient =
        |s: &str| s != git::CHILD && matches!(git::cleanup_status(s), "occupied" | "residual");
    if transient(reason) && !old.is_some_and(|s| s == git::WAITING || transient(s)) {
        return git::WAITING.into();
    }
    reason.into()
}

pub(super) fn actionable(reason: &str) -> bool {
    !matches!(reason, git::WAITING | git::PENDING | git::CHILD)
}

fn description(reason: &str) -> &'static str {
    match git::category(reason) {
        "incomplete" => git::INCOMPLETE,
        "modified" => "有未提交修改",
        "residual" => "有未跟踪或忽略的文件",
        "occupied" => "目录被占用",
        "replaced" => "目录或仓库归属已变更",
        "registered" => "目录缺失，Git 登记仍在",
        "branch" => "目录已移除，本地分支仍在",
        _ => "无法安全核实工作树状态",
    }
}

// This runs in the same transaction as the transition. If it rolls back,
// neither the notice nor the new state survives. A→B→A is three transitions.
pub(crate) fn changed(
    c: &Connection,
    scope: &str,
    tasks: &[String],
    item: Option<&str>,
    reason: Option<&str>,
) -> Result<()> {
    let text = reason.filter(|s| actionable(s)).map(|s| {
        if s == git::INCOMPLETE {
            format!("{s}。请核对原任务。")
        } else {
            format!("工作树清理受阻，{}。请核对原任务。", description(s))
        }
    });
    mailbox::resolve_issue(c, scope)?;
    notify(
        c,
        tasks,
        item,
        &mailbox::issue_event(scope),
        text.as_deref(),
    )
}
pub(crate) fn unverified(c: &Connection, tasks: &[String], item: Option<&str>) -> Result<()> {
    notify(
        c,
        tasks,
        item,
        &format!("cleanup:{}", new_id()),
        Some("工作树已在外部移除，仅解除登记。合入未核实，请核对交付提交。"),
    )
}
pub(super) fn notify(
    c: &Connection,
    tasks: &[String],
    item: Option<&str>,
    event: &str,
    text: Option<&str>,
) -> Result<()> {
    let mut notified = HashSet::new();
    for task in tasks {
        task_flow::touch(c, task)?;
        let Some(text) = text else { continue };
        let lead: Option<String> = c
            .query_row(
                "SELECT w.lead_session_id FROM workstreams w JOIN sessions s ON s.id=w.lead_session_id WHERE w.id=? AND w.visibility='normal'",
                [task],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(lead) = lead else { continue };
        if !notified.insert(lead.clone()) {
            continue;
        }
        crate::storage::mailbox::insert_task_notice(c, &lead, event, text, task, item)?;
    }
    Ok(())
}

pub(crate) fn transition(previous: Option<&str>, next: Option<&str>) -> bool {
    let label = |reason: Option<&str>| reason.filter(|s| actionable(s)).map(git::category);
    label(previous) != label(next)
}

pub(super) fn task_reason(c: &Connection, root: &str, reason: Option<&str>) -> Result<bool> {
    let mut q=c.prepare("SELECT task_id,reason FROM task_worktrees WHERE root_id=? AND phase='ready' AND owned=1 ORDER BY task_id")?;
    let rows = q
        .query_map([root], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let previous = rows.iter().find_map(|(_, s)| s.as_deref());
    let next = reason.map(|s| next_reason(previous, s));
    if rows.iter().all(|(_, s)| s == &next) {
        return Ok(false);
    }
    c.execute(
        "UPDATE task_worktrees SET reason=?1 WHERE root_id=?2 AND phase='ready' AND owned=1",
        params![next, root],
    )?;
    if transition(previous, next.as_deref()) {
        let tasks = rows.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        changed(c, &format!("tree:{root}"), &tasks, None, next.as_deref())?;
    }
    Ok(true)
}

// Select a single representative per shared root. No filesystem reads or
// absolute paths on the overview / session discovery path.
#[derive(serde::Serialize)]
pub(crate) struct Issue(&'static str);
impl Issue {
    pub(crate) fn project(&self, task: &mut Value) {
        if self.0 == git::INCOMPLETE {
            task["delivery_incomplete"] = true.into();
        }
        task["cleanup_issue"] = self.0.into();
    }
}
pub(crate) fn pending(c: &Connection, who: Option<&str>) -> Result<BTreeMap<String, Issue>> {
    let mut q=c.prepare(
        "WITH affected AS (
         SELECT b.root_id,b.task_id,b.reason FROM task_worktrees b
         WHERE b.phase='ready' AND b.owned=1 AND b.reason IS NOT NULL AND b.root_id IS NOT NULL
         AND NOT EXISTS(SELECT 1 FROM task_worktrees s JOIN workstreams w ON w.id=s.task_id
           WHERE s.root_id=b.root_id AND (w.status NOT IN ('completed','cancelled') OR EXISTS(
             SELECT 1 FROM dispatches d WHERE d.task_id=s.task_id AND (d.active=1 OR
             (d.stop_verified=0 AND d.delivery IN ('uncertain','delivered'))))))
         UNION ALL
         SELECT i.root_id,d.task_id,i.reason FROM item_worktrees i JOIN dispatches d ON d.message_id=i.message_id
         WHERE i.origin='' AND i.state='retained' AND i.root_id IS NOT NULL AND i.reason IS NOT NULL AND d.active=0
        ) SELECT a.root_id,a.task_id,a.reason FROM affected a JOIN workstreams w ON w.id=a.task_id
        WHERE w.visibility='normal' AND (?1 IS NULL OR w.lead_session_id=?1)
        ORDER BY a.root_id,a.task_id")?;
    let mut rows = q.query([who])?;
    let mut roots = HashSet::new();
    let mut tasks = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let reason = row.get::<_, String>(2)?;
        if actionable(&reason) && roots.insert(row.get::<_, String>(0)?) {
            tasks
                .entry(row.get::<_, String>(1)?)
                .or_insert_with(|| Issue(description(&reason)));
        }
    }
    Ok(tasks)
}
