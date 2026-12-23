use super::*;
use crate::terminal::activity::ActivityState;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

const EXIT: &str = "执行终端已退出，先核实工作进度";
const FAILED: &str = "执行中断，先核实工作进度";
const WAIT: &str = "执行会话等待确认";
const STALE: &str = "长时间未观察到进展，请核实";
const LIMIT: &str = "模型限流，等待恢复";
const OFFLINE: &str = "对端暂时离线，等待恢复";
pub(crate) fn public_issue(issue: &str) -> &'static str {
    match issue {
        EXIT => EXIT,
        FAILED => FAILED,
        WAIT => WAIT,
        STALE => STALE,
        LIMIT => LIMIT,
        "新建会话失败，未绑定接收方" => "对端新建会话失败",
        "没有可用的工具或安全项目目录" => "对端暂无可用工具或安全目录",
        "无法向候选会话安全投递" => "对端无法安全投递",
        "" => "",
        _ => "对端执行异常，请核实",
    }
}
pub(crate) fn limited(db: &Db, session: &str, terminal: &str) -> Result<()> {
    db.tx(|c| limit_conn(c, session, terminal))
}
fn limit_conn(c: &Connection, session: &str, terminal: &str) -> Result<()> {
    let ids=c.prepare("SELECT d.id,k.model FROM dispatch_state d JOIN dispatch_control k ON d.id=k.dispatch_id
 WHERE d.target_session_id=?1 AND d.active=1 AND d.attempted_at IS NOT NULL AND d.feedback='none' AND k.terminal_id=?2")?
 .query_map(params![session,terminal],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, key) in ids {
        if !key.is_empty() {
            c.execute(
                "INSERT OR REPLACE INTO dispatch_exclusions VALUES('','model',?,unixepoch()+300)",
                [key],
            )?;
        }
        c.execute(
            "UPDATE dispatch_control SET issue=? WHERE dispatch_id=?",
            params![LIMIT, id],
        )?;
    }
    Ok(())
}

// Only a verified resume can move the observer. Never claim or resubmit work.
// A plan written by the first updater has no previous terminal ID.
pub(crate) fn follow_recovery(
    db: &Db,
    session: &str,
    previous: Option<&str>,
    terminal: &str,
) -> Result<()> {
    db.write().execute(
        "UPDATE dispatch_control SET terminal_id=?3
         WHERE terminal_id IS NOT NULL AND (?2 IS NULL OR terminal_id=?2)
           AND dispatch_id IN (SELECT id FROM dispatch_state WHERE target_session_id=?1
               AND active=1 AND feedback='none' AND attempted_at IS NOT NULL)",
        params![session, previous, terminal],
    )?;
    Ok(())
}

// Both peers invalidate the directory on restart. Keep its authority check
// immediate, but only report an uninterrupted outage to the work order lead.
const OFFLINE_GRACE: Duration = Duration::from_secs(45);

#[derive(Default)]
pub(crate) struct Monitor {
    offline_since: BTreeMap<String, Instant>,
}
impl Monitor {
    pub(crate) fn poll(
        &mut self,
        db: &Db,
        live: &[crate::terminal::TerminalSummary],
        restoring: &BTreeSet<String>,
    ) -> Result<bool> {
        self.poll_at(db, live, restoring, Instant::now())
    }

    fn poll_at(
        &mut self,
        db: &Db,
        live: &[crate::terminal::TerminalSummary],
        restoring: &BTreeSet<String>,
        at: Instant,
    ) -> Result<bool> {
        let mut outages = BTreeMap::new();
        let changed = db.tx(|c| {
            observe(c, live, restoring, |id| {
                let since = self.offline_since.get(id).copied().unwrap_or(at);
                outages.insert(id.to_owned(), since);
                at.duration_since(since) >= OFFLINE_GRACE
            })
        })?;
        self.offline_since = outages;
        Ok(changed)
    }
}

fn observe(
    c: &Connection,
    live: &[crate::terminal::TerminalSummary],
    restoring: &BTreeSet<String>,
    mut prolonged: impl FnMut(&str) -> bool,
) -> Result<bool> {
    let mut changed = false;
    c.execute("DELETE FROM dispatch_exclusions WHERE expires<=unixepoch() OR
 (scope!='' AND scope NOT LIKE 'peer:%' AND NOT EXISTS(SELECT 1 FROM workstreams w WHERE w.id=scope AND w.status IN ('active','paused') AND w.visibility='normal'))",[])?;
    // Only the originating device can observe process state. A missing receipt
    // on the lead's device never permits a second claim.
    let mut q=c.prepare("SELECT d.id,d.target_session_id,d.delivery,k.issue,k.terminal_id,k.accepted_at,
 coalesce(s.latest_message_seq,0),k.last_seq,coalesce(unixepoch()-unixepoch(k.last_progress),0),
 d.project_id LIKE 'peer:%',NOT EXISTS(SELECT 1 FROM task_peer_cache p WHERE d.project_id LIKE 'peer:'||p.link||':%' AND unixepoch()-p.seen BETWEEN 0 AND 15),
 d.exclusion_scope,k.model,d.attempted_at FROM dispatch_state d JOIN dispatch_control k ON k.dispatch_id=d.id LEFT JOIN sessions s ON d.target_session_id=s.id
 WHERE d.feedback='none' AND (d.active=1 OR (d.delivery='failed' AND k.notified='[]'))")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let to: String = r.get(1)?;
        let state: String = r.get(2)?;
        let issue: String = r.get(3)?;
        let terminal: Option<String> = r.get(4)?;
        let accepted: Option<String> = r.get(5)?;
        let seq: i64 = r.get(6)?;
        let last: i64 = r.get(7)?;
        let age: i64 = r.get(8)?;
        let remote: bool = r.get(9)?;
        let offline: bool = r.get(10)?;
        let scope: String = r.get(11)?;
        let key: String = r.get(12)?;
        let attempted: Option<String> = r.get(13)?;
        if state == "failed" {
            if !remote && !to.is_empty() && !scope.is_empty() {
                c.execute("INSERT OR IGNORE INTO dispatch_exclusions(scope,kind,subject) VALUES(?,'session',?)",params![scope,to])?;
            }
            continue;
        }
        let current = live.iter().find(|t| {
            Some(&t.terminal_id) == terminal.as_ref()
                && t.session_id.as_deref() == Some(to.as_str())
                && t.live
        });
        let mut next = "";
        if remote {
            if offline {
                if issue == OFFLINE || !prolonged(&id) {
                    continue;
                }
                next = OFFLINE
            } else if issue != OFFLINE {
                continue;
            }
        } else if to.is_empty() || attempted.is_none() || restoring.contains(&to) {
            continue;
        } else if issue == LIMIT && blocked(c, "model", &key)? {
            continue;
        } else if let Some(t) = current {
            next = match t.activity.state {
                ActivityState::Failed | ActivityState::Interrupted => FAILED,
                ActivityState::Waiting => WAIT,
                _ => "",
            }
        } else if terminal.is_some() && !to.is_empty() {
            next = EXIT
        }
        if !remote && accepted.is_some() {
            if seq != last {
                c.execute(
                    "UPDATE dispatch_control SET last_seq=?,last_progress=? WHERE dispatch_id=?",
                    params![seq, now(), id],
                )?;
            } else if next.is_empty() && age >= 1800 {
                next = STALE
            }
        }
        if issue != next {
            c.execute(
                "UPDATE dispatch_control SET issue=? WHERE dispatch_id=?",
                params![next, id],
            )?;
            if !remote && !to.is_empty() && matches!(next, EXIT | FAILED) {
                c.execute("INSERT OR REPLACE INTO dispatch_exclusions VALUES('','session',?,unixepoch()+300)",[&to])?;
            }
            record(c, &id, "dispatch_issue")?;
            changed = true;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch;

    fn accepted_order() -> (tempfile::TempDir, Db) {
        let (_dir, db, args) = dispatch::tests::fixture();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        dispatch::verify_submission(&db, &d).unwrap();
        dispatch::finish(&db, &d.id, "delivered", "native").unwrap();
        db.write()
            .execute(
                "UPDATE dispatch_control SET terminal_id='old',accepted_at=? WHERE dispatch_id=?",
                params![now(), d.id],
            )
            .unwrap();
        (_dir, db)
    }

    #[test]
    fn transient_peer_disconnect_resets_grace_and_sustained_outage_alerts_once() {
        let (_dir, db) = accepted_order();
        db.write()
            .execute_batch(
                "UPDATE dispatches SET project_id='peer:win:';
            INSERT INTO task_peer_cache VALUES('win','g','Windows',0,'r','{}');",
            )
            .unwrap();
        let mut monitor = Monitor::default();
        let start = Instant::now();
        let mut poll = |seconds| {
            monitor
                .poll_at(
                    &db,
                    &[],
                    &BTreeSet::new(),
                    start + Duration::from_secs(seconds),
                )
                .unwrap();
            dispatch::alerts::sweep(&db).unwrap()
        };
        let online = |yes: bool| {
            db.write()
                .execute(
                    "UPDATE task_peer_cache SET seen=CASE WHEN ? THEN unixepoch() ELSE 0 END",
                    [yes],
                )
                .unwrap();
        };
        let issue = || {
            db.read()
                .query_row("SELECT issue FROM dispatch_control", [], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap()
        };
        assert!(!poll(0));
        assert!(!poll(30));
        assert_eq!(issue(), "");
        online(true);
        assert!(!poll(31));
        online(false);
        assert!(!poll(32));
        assert!(!poll(76));
        assert!(poll(77));
        assert_eq!(issue(), OFFLINE);
        assert!(!poll(90));
        online(true);
        assert!(!poll(91));
        assert_eq!(issue(), "");
    }

    #[test]
    fn failed_recovery_leaves_the_original_exit_visible() {
        let (_dir, db) = accepted_order();
        Monitor::default()
            .poll(&db, &[], &BTreeSet::from(["x".into()]))
            .unwrap();
        assert!(!dispatch::alerts::sweep(&db).unwrap());
        // Recovery ended without launching a replacement.
        Monitor::default().poll(&db, &[], &BTreeSet::new()).unwrap();
        assert!(dispatch::alerts::sweep(&db).unwrap());
    }

    #[test]
    fn planned_restart_follows_original_order_and_still_alerts_on_real_exit() {
        for previous in [None, Some("old")] {
            let (_dir, db) = accepted_order();
            let check = |live: &[crate::terminal::TerminalSummary], pending: &[&str]| {
                Monitor::default()
                    .poll(&db, live, &pending.iter().map(|s| s.to_string()).collect())
                    .unwrap();
                dispatch::alerts::sweep(&db).unwrap()
            };
            assert!(
                !check(&[], &["x"]),
                "do not alert before the replacement PTY exists"
            );
            follow_recovery(&db, "x", previous, "new").unwrap();
            follow_recovery(&db, "x", Some("old"), "stale").unwrap();
            let resumed = crate::terminal::TerminalSummary {
                terminal_id: "new".into(),
                session_id: Some("x".into()),
                identity_revision: 1,
                activity: Default::default(),
                agent: AgentTool::Codex,
                cwd: None,
                created_at: now(),
                live: true,
                exit_code: None,
                session_title: None,
            };
            assert!(!check(&[resumed], &[]));
            assert!(dispatch::next(&db).unwrap().is_none());
            assert!(check(&[], &["unrelated"]), "a real exit still alerts");
            assert!(!check(&[], &[]));
        }
    }
}
