use super::*;
use crate::terminal::activity::DispatchActivity;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use super::availability::{self, Fault, Observation};
use crate::workspace::dispatch::issue::{AUTH, NETWORK};
use crate::workspace::dispatch::issue::{EXIT, FAILED, LIMIT, OFFLINE, STALE, WAIT};

/// Only an observed, matching turn on the current terminal can change
/// a model's availability. The signal is never a new claim or a submission.
pub(crate) fn observe_runtime<'a>(
    db: &Db,
    session: &str,
    terminal: &str,
    event: impl Into<availability::RuntimeEvent<'a>>,
) -> Result<Option<AgentTool>> {
    let availability::RuntimeEvent {
        observation,
        native,
        launch,
        turn,
    } = event.into();
    let mut observed = None;
    db.tx(|c| {
        let mut q = c.prepare(
            "SELECT d.id,d.model,d.issue,d.feedback FROM dispatch_state d
            WHERE d.target_session_id=?1 AND d.active=1 AND d.attempted_at IS NOT NULL
              AND d.terminal_id=?2",
        )?;
        let orders = q
            .query_map(params![session, terminal], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if orders.is_empty() {
            if let Some((native, key)) = native.zip(turn.or(launch)) {
                if availability::standalone(c, session, native, key)? {
                    observation.apply(c, key)?;
                    observed = Some(key.to_owned());
                }
            }
            return Ok(());
        }
        for (id, key, issue, feedback) in orders {
            if !should_monitor(c, &id, &feedback)? {
                continue;
            }
            // A later turn of the same assignment can use a different model.
            // Keep the dispatch receipt untouched; charge only the observed turn.
            let actual = turn.unwrap_or(&key);
            observation.apply(c, actual)?;
            observed = Some(actual.to_owned());
            let status = match observation {
                Observation::LimitUntil(_) | Observation::Failure(Fault::Limit) => LIMIT,
                Observation::Failure(Fault::Auth) => AUTH,
                Observation::Failure(Fault::Network) => NETWORK,
                Observation::Success if matches!(issue.as_str(), LIMIT | AUTH | NETWORK) => "",
                Observation::Success => continue,
            };
            if status != issue {
                c.execute(
                    "UPDATE dispatches SET issue=? WHERE id=?",
                    params![status, id],
                )?;
                record(c, &id, "dispatch_issue")?;
            }
        }
        Ok(())
    })?;
    if let Some(key) = observed {
        db.model_cache
            .observed(&key, matches!(observation, Observation::Success));
        return Ok(key
            .split_once(':')
            .and_then(|(name, _)| AgentTool::parse(name)));
    }
    Ok(None)
}

// Only a verified resume can move the observer. Never claim or resubmit work.
// A plan written by the first updater has no previous terminal ID.
pub(crate) fn follow_recovery(
    c: &rusqlite::Transaction<'_>,
    session: &str,
    previous: Option<&str>,
    terminal: &str,
    runtime: Option<&str>,
    original_orders: Option<&BTreeSet<String>>,
) -> Result<()> {
    // A restart can use different overrides. Never attribute its failure to
    // the old model if the replacement launch has no trustworthy identity.
    let mut q = c.prepare(
        "SELECT id,message_id FROM dispatches
        WHERE terminal_id IS NOT NULL AND (?2 IS NULL OR terminal_id=?2)
        AND target_session_id=?1 AND active=1 AND attempted_at IS NOT NULL",
    )?;
    let orders = q
        .query_map(params![session, previous], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, mid) in orders {
        if original_orders.is_none_or(|ids| ids.contains(&id)) && !submitted(c, &mid)? {
            // A replacement has no activity signal yet. Start its stale
            // timer once, preserving acceptance and alert history.
            c.execute(
                "UPDATE dispatches SET terminal_id=?1,model=?2,
                 last_progress=CASE WHEN accepted_at IS NOT NULL AND terminal_id<>?1
                                    THEN ?3 ELSE last_progress END WHERE id=?4",
                params![terminal, runtime.unwrap_or_default(), now(), id],
            )?;
        }
    }
    Ok(())
}

// Both peers invalidate the directory on restart. Keep its authority check
// immediate, but only report an uninterrupted outage to the work order lead.
const OFFLINE_GRACE: Duration = Duration::from_secs(45);

#[derive(Default)]
pub(crate) struct Monitor {
    offline_since: BTreeMap<String, Instant>,
    pub(super) last_skips: BTreeMap<String, (chrono::NaiveDate, u64)>,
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

// Only consult an active note when the acceptance window has already
// elapsed. Neither the note nor its timestamp needs to survive a restart.
fn has_recent_progress(c: &Connection, id: &str, now: i64) -> bool {
    crate::workspace::task_progress::get_conn(c, id)
        .and_then(|note| chrono::DateTime::parse_from_rfc3339(&note.updated_at).ok())
        .is_some_and(|stamp| (0..1800).contains(&(now - stamp.timestamp())))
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
    let mut q=c.prepare("SELECT d.id,d.target_session_id,d.delivery,d.issue,d.terminal_id,d.accepted_at,
 coalesce(unixepoch()-unixepoch(coalesce(d.last_progress,d.accepted_at)),0),
 d.project_id LIKE 'peer:%',NOT EXISTS(SELECT 1 FROM task_peer_cache p WHERE d.project_id LIKE 'peer:'||p.link||':%' AND unixepoch()-p.seen BETWEEN 0 AND 15),
 d.exclusion_scope,d.model,d.attempted_at,d.feedback FROM dispatch_state d
 WHERE d.active=1 OR (d.delivery='failed' AND d.notified='[]')")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        if !should_monitor(c, &id, &r.get::<_, String>(12)?)? {
            continue;
        }
        let to: String = r.get(1)?;
        let state: String = r.get(2)?;
        let issue: String = r.get(3)?;
        let terminal: Option<String> = r.get(4)?;
        let accepted: Option<String> = r.get(5)?;
        let age: i64 = r.get(6)?;
        let remote: bool = r.get(7)?;
        let offline: bool = r.get(8)?;
        let scope: String = r.get(9)?;
        let key: String = r.get(10)?;
        let attempted: Option<String> = r.get(11)?;
        if state == "failed" {
            if issue.is_empty() && !remote && !to.is_empty() && !scope.is_empty() {
                c.execute("INSERT OR IGNORE INTO dispatch_exclusions(scope,kind,subject) VALUES(?,'session',?)",params![scope,to])?;
            }
            continue;
        }
        let current = live.iter().find(|t| {
            Some(&t.terminal_id) == terminal.as_ref()
                && t.session_id.as_deref() == Some(to.as_str())
                && t.live
        });
        let track = !remote && accepted.is_some();
        let activity = current.map(|t| {
            if track {
                t.activity.execution_activity()
            } else {
                t.activity.state.dispatch_activity()
            }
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
        } else if let Some(state) = activity {
            next = match state {
                // A cooldown controls future assignments. It must not hide a
                // new approval request or interruption on this terminal.
                DispatchActivity::Waiting => WAIT,
                DispatchActivity::Interrupted => FAILED,
                _ if matches!(issue.as_str(), LIMIT | AUTH | NETWORK)
                    && (state == DispatchActivity::Failed
                        || availability::blocked(c, &key)?.is_some()) =>
                {
                    // Do not penalize a session for the model failure itself.
                    continue;
                }
                DispatchActivity::Failed => FAILED,
                _ => "",
            }
        } else if terminal.is_some() && !to.is_empty() {
            next = EXIT
        }
        if track
            && activity != Some(DispatchActivity::Working)
            && next.is_empty()
            && age >= 1800
            && !has_recent_progress(c, &id, chrono::Utc::now().timestamp())
        {
            next = STALE;
        }
        if issue != next {
            c.execute(
                "UPDATE dispatches SET issue=? WHERE id=?",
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
    use crate::terminal::activity::ActivityState;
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
                "UPDATE dispatches SET terminal_id='old',accepted_at=? WHERE id=?",
                params![now(), d.id],
            )
            .unwrap();
        (_dir, db)
    }

    fn live_terminal(state: ActivityState) -> crate::terminal::TerminalSummary {
        let mut activity = crate::terminal::TerminalActivity::default();
        activity.state = state;
        crate::terminal::TerminalSummary {
            terminal_id: "old".into(),
            session_id: Some("x".into()),
            identity_revision: 1,
            activity,
            agent: AgentTool::Codex,
            cwd: None,
            created_at: now(),
            live: true,
            exit_code: None,
            session_title: None,
        }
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
                .query_row("SELECT issue FROM dispatches", [], |r| {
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
        assert!(poll(91));
        assert!(db.mailbox_unread_ids("s").unwrap().is_empty());
        assert_eq!(issue(), "");
    }

    #[test]
    fn failed_recovery_leaves_the_original_exit_visible() {
        let (_dir, db) = accepted_order();
        db.write()
            .execute(
                "UPDATE dispatches SET last_progress='kept-progress',last_seq=8",
                [],
            )
            .unwrap();
        Monitor::default()
            .poll(&db, &[], &BTreeSet::from(["x".into()]))
            .unwrap();
        assert!(!dispatch::alerts::sweep(&db).unwrap());
        // Recovery ended without launching a replacement.
        assert!(Monitor::default().poll(&db, &[], &BTreeSet::new()).unwrap());
        let (issue, last_seq, last_progress): (String, i64, String) = db
            .read()
            .query_row(
                "SELECT issue,last_seq,last_progress FROM dispatches",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(issue, EXIT);
        assert_eq!(last_seq, 8);
        assert_eq!(last_progress, "kept-progress");
        assert!(dispatch::alerts::sweep(&db).unwrap());
    }

    #[test]
    fn waiting_and_failed_activity_alert_once_and_clear_when_execution_recovers() {
        let (_dir, db) = accepted_order();
        let mut monitor = Monitor::default();
        let poll = |monitor: &mut Monitor, state| {
            monitor
                .poll(&db, &[live_terminal(state)], &BTreeSet::new())
                .unwrap()
        };
        let issue = || {
            db.read()
                .query_row("SELECT issue FROM dispatches", [], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap()
        };

        assert!(poll(&mut monitor, ActivityState::Waiting));
        assert_eq!(issue(), WAIT);
        assert!(dispatch::alerts::sweep(&db).unwrap());
        assert!(!dispatch::alerts::sweep(&db).unwrap());
        assert!(!poll(&mut monitor, ActivityState::Waiting));
        assert!(poll(&mut monitor, ActivityState::Working));
        assert_eq!(issue(), "");
        assert!(poll(&mut monitor, ActivityState::Waiting));
        assert_eq!(issue(), WAIT);
        assert!(!dispatch::alerts::sweep(&db).unwrap());

        assert!(poll(&mut monitor, ActivityState::Failed));
        assert_eq!(issue(), FAILED);
        assert!(dispatch::alerts::sweep(&db).unwrap());
        assert!(!dispatch::alerts::sweep(&db).unwrap());
        assert!(poll(&mut monitor, ActivityState::Idle));
        assert_eq!(issue(), "");
        assert!(dispatch::alerts::sweep(&db).unwrap());
        assert!(db.mailbox_unread_ids("s").unwrap().is_empty());
    }

    #[test]
    fn monitoring_resumes_after_help_is_read_and_stops_on_submission() {
        use crate::mailbox::Feedback;
        let (_dir, db) = accepted_order();
        let mid: String = db
            .read()
            .query_row("SELECT message_id FROM dispatches", [], |r| r.get(0))
            .unwrap();
        let question = db
            .report_for_test("x", &mid, "which branch?", Feedback::Blocked)
            .unwrap();
        let mut monitor = Monitor::default();
        let mut poll = |state| {
            let mut t = live_terminal(state);
            t.terminal_id = "resumed".into();
            monitor.poll(&db, &[t], &BTreeSet::new()).unwrap()
        };
        crate::workspace::task_space::write(
            &db,
            Some("s"),
            "task_append",
            &json!({"reply_to":question.id,"instruction":"current branch"}),
            &new_id(),
        )
        .unwrap();
        db.tx(|tx| follow_recovery(tx, "x", Some("old"), "resumed", Some("codex:p:m"), None))
            .unwrap();
        db.write()
            .execute(
                "UPDATE dispatches SET last_progress=datetime('now','-1 hour')",
                [],
            )
            .unwrap();
        assert!(!poll(ActivityState::Waiting), "answer has not been read");
        crate::mailbox::receive::batch(&db, "x", "read-answer").unwrap();
        assert!(
            !poll(ActivityState::Idle),
            "waiting for the answer is not a stall"
        );
        assert!(
            poll(ActivityState::Waiting),
            "waiting after resuming must be reported"
        );
        assert!(dispatch::alerts::sweep(&db).unwrap());
        assert!(!dispatch::alerts::sweep(&db).unwrap());
        observe_runtime(&db, "x", "resumed", Some(Fault::Limit)).unwrap();
        assert_eq!(
            availability::blocked(&db.read(), "codex:p:m").unwrap(),
            Some(Fault::Limit)
        );
        observe_runtime(&db, "x", "resumed", None).unwrap();
        db.report_for_test("x", &mid, "done", Feedback::Review)
            .unwrap();
        assert!(!poll(ActivityState::Failed), "review must stop monitoring");
        assert!(dispatch::alerts::sweep(&db).unwrap());
        assert!(!dispatch::alerts::sweep(&db).unwrap());
    }

    #[test]
    fn working_compile_suppresses_stale_and_message_growth_does_not_refresh_progress() {
        let (_dir, db) = accepted_order();
        db.write()
            .execute(
                "UPDATE dispatches SET last_progress=datetime('now','-31 minutes'),last_seq=6",
                [],
            )
            .unwrap();
        let prior: (String, i64) = db
            .read()
            .query_row("SELECT last_progress,last_seq FROM dispatches", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(
            db.write()
                .execute(
                    "UPDATE sessions SET latest_message_seq=latest_message_seq+1 WHERE id='x'",
                    [],
                )
                .unwrap(),
            1
        );

        let mut monitor = Monitor::default();
        assert!(!monitor
            .poll(
                &db,
                &[live_terminal(ActivityState::Working)],
                &BTreeSet::new()
            )
            .unwrap());
        assert_eq!(
            db.read()
                .query_row("SELECT last_progress,last_seq FROM dispatches", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap(),
            prior
        );
        assert!(monitor
            .poll(&db, &[live_terminal(ActivityState::Idle)], &BTreeSet::new())
            .unwrap());
        assert_eq!(
            db.read()
                .query_row("SELECT issue FROM dispatches", [], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            STALE
        );
        assert_eq!(
            db.read()
                .query_row("SELECT last_progress,last_seq FROM dispatches", [], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })
                .unwrap(),
            prior
        );
        assert!(dispatch::alerts::sweep(&db).unwrap());
        assert!(!dispatch::alerts::sweep(&db).unwrap());
        assert!(!monitor
            .poll(&db, &[live_terminal(ActivityState::Idle)], &BTreeSet::new())
            .unwrap());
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
            db.write()
                .execute(
                    "UPDATE dispatches SET model='codex:provider:old',
                     accepted_at=datetime('now','-31 minutes'),last_progress=datetime('now','-31 minutes')",
                    [],
                )
                .unwrap();
            assert!(!check(&[live_terminal(ActivityState::Working)], &[]));
            assert!(
                !check(&[], &["x"]),
                "do not alert before the replacement PTY exists"
            );
            let runtime = previous.map(|_| "codex:provider:new");
            db.tx(|tx| follow_recovery(tx, "x", previous, "new", runtime, None))
                .unwrap();
            db.tx(|tx| {
                follow_recovery(
                    tx,
                    "x",
                    Some("old"),
                    "stale",
                    Some("codex:provider:stale"),
                    None,
                )
            })
            .unwrap();
            assert_eq!(
                db.read()
                    .query_row("SELECT model FROM dispatches", [], |r| r
                        .get::<_, String>(0))
                    .unwrap(),
                runtime.unwrap_or_default()
            );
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
            assert!(
                !check(std::slice::from_ref(&resumed), &[]),
                "the replacement PTY has not emitted its first activity signal yet"
            );
            db.write()
                .execute("UPDATE dispatches SET last_progress=accepted_at", [])
                .unwrap();
            db.tx(|tx| follow_recovery(tx, "x", None, "new", runtime, None))
                .unwrap();
            assert!(check(&[resumed], &[]), "a replay must not postpone a stall");
            assert!(dispatch::next(&db).unwrap().is_none());
            assert!(check(&[], &["unrelated"]), "a real exit still alerts");
            assert!(!check(&[], &[]));
        }
    }
    #[test]
    fn runtime_limit_tracks_the_reset_and_only_matching_success_clears_it() {
        let (_dir, db) = accepted_order();
        let key = "codex:p:m";
        db.write()
            .execute("UPDATE dispatches SET model=?", [key])
            .unwrap();
        let deadline = chrono::Utc::now().timestamp() + 3600;
        let expiry = || {
            let sql = "SELECT expires FROM dispatch_exclusions WHERE scope='' AND kind='model' AND subject=?";
            db.read()
                .query_row(sql, [key], |r| r.get::<_, i64>(0))
                .optional()
                .unwrap()
        };
        observe_runtime(
            &db,
            "x",
            "old",
            Observation::LimitUntil(deadline).with_launch(None, None),
        )
        .unwrap();
        assert_eq!(expiry(), Some(deadline));
        observe_runtime(&db, "x", "old", Some(Fault::Limit)).unwrap();
        observe_runtime(&db, "x", "stale", None).unwrap();
        assert_eq!(expiry(), Some(deadline));
        let sooner = chrono::Utc::now().timestamp() + 90;
        observe_runtime(
            &db,
            "x",
            "old",
            Observation::LimitUntil(sooner).with_launch(None, None),
        )
        .unwrap();
        observe_runtime(&db, "x", "old", Some(Fault::Limit)).unwrap();
        assert_eq!(expiry(), Some(sooner));
        observe_runtime(&db, "x", "old", None).unwrap();
        assert_eq!(expiry(), None);
        assert!(db
            .read()
            .query_row(
                "SELECT active AND issue='' AND attempt=1 FROM dispatches",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap());
    }

    #[test]
    fn scoped_failures_do_not_replace_workers_or_penalize_the_session() {
        let (_dir, db) = accepted_order();
        let key = "codex:p:m";
        db.write()
            .execute("UPDATE dispatches SET model=?", [key])
            .unwrap();
        let mut monitor = Monitor::default();
        for (fault, label) in [
            (Fault::Limit, LIMIT),
            (Fault::Auth, AUTH),
            (Fault::Network, NETWORK),
        ] {
            observe_runtime(&db, "x", "stale", Some(fault)).unwrap();
            assert_eq!(availability::blocked(&db.read(), key).unwrap(), None);
            observe_runtime(&db, "x", "old", Some(fault)).unwrap();
            assert_eq!(availability::blocked(&db.read(), key).unwrap(), Some(fault));
            assert!(!monitor
                .poll(
                    &db,
                    &[live_terminal(ActivityState::Failed)],
                    &BTreeSet::new()
                )
                .unwrap());
            assert!(db.read().query_row("SELECT active AND issue=? AND target_session_id='x' AND attempt=1 FROM dispatches",[label],|r|r.get::<_,bool>(0)).unwrap());
            assert_eq!(
                db.read()
                    .query_row(
                        "SELECT count(*) FROM dispatch_exclusions WHERE kind='session'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
            // A subsequent approval request needs a response even while
            // the model is still excluded from new automatic assignments.
            let waiting = [live_terminal(ActivityState::Waiting)];
            assert!(
                monitor.poll(&db, &waiting, &BTreeSet::new()).unwrap(),
                "the previous {fault:?} must not hide a new approval request"
            );
            assert_eq!(
                db.read()
                    .query_row("SELECT issue FROM dispatches", [], |r| r
                        .get::<_, String>(0))
                    .unwrap(),
                WAIT
            );
            assert!(!monitor.poll(&db, &waiting, &BTreeSet::new()).unwrap());
            assert!(monitor
                .poll(
                    &db,
                    &[live_terminal(ActivityState::Working)],
                    &BTreeSet::new()
                )
                .unwrap());
            assert_eq!(availability::blocked(&db.read(), key).unwrap(), Some(fault));
            observe_runtime(&db, "x", "old", None).unwrap();
            assert_eq!(availability::blocked(&db.read(), key).unwrap(), None);
            assert!(dispatch::next(&db).unwrap().is_none());
        }
    }

    #[test]
    fn interruption_during_cooldown_is_reported_once_without_redelivery() {
        let (_dir, db) = accepted_order();
        let key = "codex:p:m";
        db.write()
            .execute("UPDATE dispatches SET model=?", [key])
            .unwrap();
        observe_runtime(&db, "x", "old", Some(Fault::Network)).unwrap();
        assert!(dispatch::alerts::sweep(&db).unwrap());
        let mut monitor = Monitor::default();
        use crate::terminal::activity::ActivitySignal;
        let mut terminal = live_terminal(ActivityState::Working);
        terminal.activity.apply(&ActivitySignal {
            state: ActivityState::Interrupted,
            turn_id: None,
            starts_turn: false,
        });
        // A focused chat may send its read receipt before the next poll.
        assert!(terminal.activity.mark_seen(terminal.activity.revision));
        assert_eq!(terminal.activity.state, ActivityState::Idle);
        let mut poll = |t: &crate::terminal::TerminalSummary| {
            monitor
                .poll(&db, std::slice::from_ref(t), &BTreeSet::new())
                .unwrap()
        };
        assert!(poll(&terminal));
        assert_eq!(
            db.read()
                .query_row("SELECT issue FROM dispatches", [], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            FAILED
        );
        assert!(dispatch::alerts::sweep(&db).unwrap());
        assert!(!dispatch::alerts::sweep(&db).unwrap());
        assert_eq!(
            availability::blocked(&db.read(), key).unwrap(),
            Some(Fault::Network)
        );
        assert!(!poll(&terminal));
        terminal.activity.apply(&ActivitySignal {
            state: ActivityState::Working,
            turn_id: Some("next".into()),
            starts_turn: true,
        });
        assert!(poll(&terminal), "new work clears the interruption");
        assert!(dispatch::next(&db).unwrap().is_none());
    }

    #[test]
    fn progress_refreshes_once_but_a_receipt_replay_cannot_hide_staleness() {
        let (_dir, db) = accepted_order();
        let id: String = db
            .read()
            .query_row("SELECT id FROM dispatches", [], |r| r.get(0))
            .unwrap();
        let expire = || {
            db.write()
                .execute(
                    "UPDATE dispatches SET last_progress=datetime('now','-31 minutes')",
                    [],
                )
                .unwrap()
        };
        let send = || {
            crate::workspace::task_progress::update(&db, "x", &id, "still building", "unique")
                .unwrap()
        };
        let mut monitor = Monitor::default();
        let idle = [live_terminal(ActivityState::Idle)];
        expire();
        let ack = send();
        assert!(!monitor.poll(&db, &idle, &BTreeSet::new()).unwrap());
        assert_eq!(ack, send());
        let received = chrono::DateTime::parse_from_rfc3339(ack["updated_at"].as_str().unwrap())
            .unwrap()
            .timestamp();
        assert!(has_recent_progress(&db.read(), &id, received + 1799));
        assert!(!has_recent_progress(&db.read(), &id, received + 1800));
    }
}
