//! Coalesce current dispatch issues and unattended reviews for the verified lead.
//! Never submit terminal input or turn a reminder into another work order.
use crate::{
    error::Result,
    storage::{
        mailbox::{insert_notice_with_fields, DispatchRef, LetterFields},
        Db,
    },
    workspace::task_space::can_manage_task_conn,
};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

struct Alert {
    task: String,
    dispatch: String,
    title: String,
    // Remember each distinct exception even if an issue clears
    // and later recurs. Never copy private diagnostics into the inbox.
    notified: BTreeSet<String>,
    pending: Vec<String>,
    summary: String,
}

// The board and inbox use the same eligibility rules. Notification history
// controls wake-ups, never the visibility of an unresolved problem.
const CURRENT: &str = "SELECT d.sender_session_id,d.task_id,d.id,d.delivery,d.issue,d.notified,
                d.delivery='delivered' AND d.accepted_at IS NULL
                  AND julianday(d.confirmed_at)<=julianday('now','-5 minutes') AS overdue,w.title,i.title,d.reason,d.feedback,d.item_id
         FROM dispatch_state d
         JOIN workstreams w ON w.id=d.task_id AND w.lead_session_id=d.sender_session_id
         JOIN task_items i ON i.id=d.item_id AND i.task_id=w.id
         WHERE w.status='active' AND w.visibility='normal' AND d.task_id!=''
           AND i.status IN ('pending','active')
           AND d.stop_verified=0 AND d.delivery!='revoked'
           AND (d.active=1 OR d.delivery='failed')
           AND (d.delivery IN ('failed','uncertain') OR overdue OR trim(d.issue)!='')
           AND NOT EXISTS(SELECT 1 FROM dispatches n WHERE n.item_id=d.item_id AND n.round>d.round)";

fn current(c: &Connection, row: &rusqlite::Row<'_>) -> Result<bool> {
    super::should_monitor(c, &row.get::<_, String>(2)?, &row.get::<_, String>(10)?)
}

// Uncertain deliveries already have their own mandatory stop check.
pub(in crate::workspace) fn issues(c: &Connection, task: &str) -> Result<BTreeMap<String, String>> {
    let mut stmt = c.prepare_cached(&format!(
        "{CURRENT} AND d.task_id=? AND d.delivery!='uncertain'"
    ))?;
    let mut rows = stmt.query([task])?;
    let mut result = BTreeMap::new();
    while let Some(row) = rows.next()? {
        if !current(c, row)? {
            continue;
        }
        let delivery: String = row.get(3)?;
        let issue: String = row.get(4)?;
        let reason: String = row.get(9)?;
        let cause = super::issue::cause(&delivery, &issue, &reason);
        let message = if row.get::<_, Option<bool>>(6)? == Some(true) {
            "送达 5 分钟未接单"
        } else if cause.is_empty() {
            "派工异常"
        } else {
            cause
        };
        result.insert(row.get(11)?, message.to_string());
    }
    Ok(result)
}

type Groups = BTreeMap<(String, bool), Vec<Alert>>;

fn collect(c: &Connection) -> Result<Groups> {
    let mut stmt = c.prepare_cached(&format!(
        "{CURRENT} ORDER BY d.sender_session_id,d.task_id,d.id"
    ))?;
    let mut rows = stmt.query([])?;
    let mut by_lead = BTreeMap::<(String, bool), Vec<Alert>>::new();
    while let Some(row) = rows.next()? {
        if !current(c, row)? {
            continue;
        }
        let lead: String = row.get(0)?;
        let task: String = row.get(1)?;
        let history: String = row.get(5)?;
        let notified: BTreeSet<String> = serde_json::from_str(&history)?;
        let delivery: String = row.get(3)?;
        let issue: String = row.get(4)?;
        let reason: String = row.get(9)?;
        let mut pending = Vec::new();
        let label = match delivery.as_str() {
            "failed" => {
                pending.push("failed".into());
                "投递失败"
            }
            "uncertain" => {
                pending.push("uncertain".into());
                "投递存疑"
            }
            "delivered" if row.get::<_, Option<bool>>(6)? == Some(true) => {
                pending.push("unaccepted".into());
                "送达 5 分钟未接单"
            }
            _ => "执行异常",
        };
        if !issue.trim().is_empty() {
            pending.push(format!("issue-{:x}", Sha256::digest(issue.trim())));
        }
        pending.retain(|key| !notified.contains(key));
        let cause = super::issue::cause(&delivery, &issue, &reason);
        let summary = if cause.is_empty() || cause == "派工异常" || cause == label {
            label.to_owned()
        } else {
            format!("{label} · {cause}")
        };
        if can_manage_task_conn(c, &lead, &task)? {
            by_lead.entry((lead, false)).or_default().push(Alert {
                task,
                title: super::subject(&row.get::<_, String>(7)?, &row.get::<_, String>(8)?),
                dispatch: row.get(2)?,
                notified,
                pending,
                summary,
            });
        }
    }
    // An unread submission already has an inbox reminder. If the lead read
    // it but never reviewed it, send at most one nudge on this exact round.
    let mut reviews = c.prepare_cached(
        "SELECT d.sender_session_id,d.task_id,d.id,w.title,i.title,d.notified
         FROM dispatch_review_candidate candidate
         JOIN dispatches d ON d.id=candidate.id
         JOIN mailbox_messages m ON m.id=candidate.reply_id
         JOIN workstreams w ON w.id=d.task_id JOIN task_items i ON i.id=d.item_id
         WHERE m.feedback='review' AND m.read_at IS NOT NULL
           AND julianday(m.read_at)<=julianday('now','-30 minutes')
           AND w.change_seq>w.reviewed_through
         ORDER BY d.sender_session_id,d.task_id,d.id",
    )?;
    let mut due = reviews.query([])?;
    while let Some(row) = due.next()? {
        let lead: String = row.get(0)?;
        let task: String = row.get(1)?;
        if !can_manage_task_conn(c, &lead, &task)? {
            continue;
        }
        let notified: BTreeSet<String> = serde_json::from_str(&row.get::<_, String>(5)?)?;
        let pending = if notified.contains("review") {
            vec![]
        } else {
            vec!["review".into()]
        };
        by_lead.entry((lead, true)).or_default().push(Alert {
            task,
            dispatch: row.get(2)?,
            title: super::subject(&row.get::<_, String>(3)?, &row.get::<_, String>(4)?),
            notified,
            pending,
            summary: "已送验，待验收".into(),
        });
    }
    Ok(by_lead)
}

// Keep each unread batch aligned with its live rounds. A new alert for
// the same round supersedes the old line. Never rewrite a read receipt.
fn refresh_unread(c: &Connection, groups: &Groups) -> Result<bool> {
    let mut q = c.prepare_cached(
        "SELECT id,recipient_session_id,headers,body FROM mailbox_messages
        WHERE read_at IS NULL AND sender_session_id='system' AND event_key GLOB 'dispatch-alert:*'",
    )?;
    let rows = q
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                LetterFields::read(r, 2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut changed = false;
    for (id, lead, mut fields, body) in rows {
        let group = groups.get(&(lead, fields.task_notice));
        let mut lines = Vec::new();
        fields.dispatch_refs.retain(|r| {
            let Some(alert) = group.and_then(|g| {
                g.iter()
                    .find(|a| a.dispatch == r.dispatch_id && a.pending.is_empty())
            }) else {
                return false;
            };
            lines.push(format!("{} · {}", alert.title, alert.summary));
            true
        });
        if lines.is_empty() {
            c.execute("DELETE FROM mailbox_messages WHERE id=? AND sender_session_id='system' AND read_at IS NULL",[id])?;
        } else {
            let updated = lines.join("\n");
            if updated == body {
                continue;
            }
            c.execute("UPDATE mailbox_messages SET body=?, headers=?, revision=revision+1 WHERE id=? AND read_at IS NULL",
                params![updated,serde_json::to_string(&fields)?,id])?;
        }
        changed = true;
    }
    Ok(changed)
}

pub(crate) fn sweep(db: &Db) -> Result<bool> {
    db.tx(|c| {
        let groups = collect(c)?;
        let mut changed = refresh_unread(c, &groups)?;
        for ((lead, review), mut alerts) in groups {
            alerts.retain(|a| !a.pending.is_empty());
            if alerts.is_empty() {
                continue;
            }
            let mut lines = Vec::new();
            let mut fields = LetterFields::titled(if review {
                "任务跟进"
            } else {
                "派工异常"
            });
            fields.task_notice = review;
            let mut digest = Sha256::new();
            for alert in &alerts {
                for key in &alert.pending {
                    digest.update(serde_json::to_vec(&(&alert.dispatch, key))?);
                }
                lines.push(format!("{} · {}", alert.title, alert.summary));
                fields.dispatch_refs.push(DispatchRef {
                    task_id: alert.task.clone(),
                    dispatch_id: alert.dispatch.clone(),
                });
            }
            let event = format!("dispatch-alert:{:x}", digest.finalize());
            let (_, fresh) =
                insert_notice_with_fields(c, &lead, &event, &lines.join("\n"), Some(&fields))?;
            changed |= fresh;
            for mut alert in alerts {
                for key in alert.pending {
                    alert.notified.insert(key);
                }
                c.execute(
                    "UPDATE dispatches SET notified=? WHERE id=?",
                    params![serde_json::to_string(&alert.notified)?, alert.dispatch],
                )?;
            }
        }
        Ok(changed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch::{change, tests::fixture};
    use serde_json::Value;

    fn order(db: &Db, args: &Value) -> String {
        let result = db.tx(|c| change(c, "s", "dispatch_create", args)).unwrap();
        result["dispatch_id"].as_str().unwrap().to_owned()
    }

    #[test]
    fn read_submissions_get_one_batched_followup_without_unread_or_stale_work() {
        use crate::mailbox::{receive::batch, Feedback};
        use crate::workspace::{dispatch, task_space};
        use serde_json::json;
        let (_dir, db, mut args) = fixture();
        let mut ids = Vec::new();
        for item in ["i", "j"] {
            args["item_id"] = item.into();
            let id = order(&db, &args);
            let d = dispatch::next(&db).unwrap().unwrap();
            dispatch::claim(&db, &d, false).unwrap();
            dispatch::finish(&db, &id, "delivered", "native").unwrap();
            batch(&db, "x", item).unwrap();
            db.reply_feedback("x", &d.message_id, "private proof", Some(Feedback::Review))
                .unwrap();
            ids.push(id);
        }
        db.write().execute("UPDATE mailbox_messages SET created_at=datetime('now','-2 hours') WHERE feedback='review'",[]).unwrap();
        assert!(!sweep(&db).unwrap());
        let received = batch(&db, "s", "opened").unwrap();
        assert_eq!(received["items"].as_array().unwrap().len(), 2);
        assert!(!sweep(&db).unwrap());
        db.write().execute("UPDATE mailbox_messages SET read_at=datetime('now','-31 minutes') WHERE feedback='review'",[]).unwrap();
        db.write()
            .execute("UPDATE workstreams SET reviewed_through=change_seq", [])
            .unwrap();
        assert!(!sweep(&db).unwrap());
        db.write()
            .execute("UPDATE workstreams SET reviewed_through=0", [])
            .unwrap();
        assert!(sweep(&db).unwrap());
        assert!(!sweep(&db).unwrap());
        let approve = |id: &str| {
            let recovered =
                task_space::read(&db, Some("s"), "task_get", &json!({"dispatch_id":id})).unwrap();
            assert_eq!(recovered["letter"]["body"], "private proof");
            task_space::write(&db,Some("s"),"task_review",&json!({"task_id":"t","item_id":recovered["item_id"],"reply_id":recovered["letter"]["id"],"approved":true}),&crate::storage::new_id()).unwrap();
        };
        assert_eq!(db.mailbox_unread_ids("s").unwrap().len(), 1);
        db.write()
            .execute("UPDATE workstreams SET reviewed_through=change_seq", [])
            .unwrap();
        assert!(db.mailbox_unread_ids("s").unwrap().is_empty());
        assert!(batch(&db, "s", "no-longer-pending").unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty());
        db.write()
            .execute("UPDATE workstreams SET reviewed_through=0", [])
            .unwrap();
        approve(&ids[0]);
        let notices = batch(&db, "s", "followup").unwrap();
        assert_eq!(notices["items"].as_array().unwrap().len(), 1);
        let notice = &notices["items"][0];
        assert_eq!(notice["type"], "task_notice");
        assert_eq!(notice["dispatch_refs"].as_array().unwrap().len(), 1);
        assert_eq!(notice["dispatch_refs"][0]["dispatch_id"], ids[1]);
        assert!(!notice.to_string().contains(&ids[0]));
        assert_eq!(notice["body"].as_str().unwrap().lines().count(), 1);
        assert!(!notice.to_string().contains("private proof"));
        assert!(notices["hint"]
            .as_str()
            .unwrap()
            .contains("task_get {dispatch_id}"));
        approve(&ids[1]);
        assert!(!sweep(&db).unwrap());
        assert_eq!(notices, batch(&db, "s", "followup").unwrap());
        assert!(db.mailbox_unread_ids("s").unwrap().is_empty());
        assert!(dispatch::next(&db).unwrap().is_none());
    }

    #[test]
    fn failed_and_uncertain_rounds_share_one_non_user_arrival_and_receipt() {
        let (_dir, db, mut args) = fixture();
        let failed = order(&db, &args);
        args["item_id"] = "j".into();
        let uncertain = order(&db, &args);
        db.write().execute_batch(
            "UPDATE dispatches SET delivery='failed',active=0,proof='private' WHERE item_id='i';
             UPDATE dispatches SET delivery='uncertain',reason='private' WHERE item_id='j';
             CREATE TRIGGER fail_receipt BEFORE UPDATE OF notified ON dispatches
             BEGIN SELECT raise(ABORT,'test rollback'); END;",
        ).unwrap();
        assert!(sweep(&db).is_err());
        assert!(db.mailbox_arrivals(0).unwrap().is_empty());
        db.write()
            .execute_batch("DROP TRIGGER fail_receipt")
            .unwrap();
        assert!(sweep(&db).unwrap());
        assert!(!sweep(&db).unwrap());

        let arrivals = db.mailbox_arrivals(0).unwrap();
        assert_eq!(arrivals.len(), 1);
        let (_, lead, id) = &arrivals[0];
        assert_eq!(lead, "s");
        let mail = db.mailbox_read(lead, id).unwrap();
        assert_eq!(mail.sender_session_id, "system");
        assert!(db
            .mailbox_edit(lead, id, mail.revision, "replacement")
            .is_err());
        assert!(db.mailbox_delete(lead, id, mail.revision).is_err());
        let letters = crate::mailbox::receive::batch(&db, lead, "issues").unwrap();
        assert_eq!(letters["items"][0]["from"], "system");
        assert_eq!(letters["items"][0]["id"], *id);
        assert!(!sweep(&db).unwrap());

        assert!(mail.dispatch_id.is_none() && mail.reply_to.is_none());
        assert!(mail.body.contains("投递失败 · 无法向会话提交指令"));
        assert!(mail.body.contains("投递存疑 · 未收到送达确认"));
        assert_eq!(mail.fields.subject.as_deref(), Some("派工异常"));
        assert!(!mail.body.contains(&failed) && !mail.body.contains(&uncertain));
        let refs = &mail.fields.dispatch_refs;
        assert_eq!(refs.len(), 2);
        assert_eq!(mail.body.lines().count(), refs.len());
        for (line, loc) in mail.body.lines().zip(refs) {
            assert_eq!(loc.task_id, "t");
            assert_eq!(
                loc.dispatch_id,
                if line.contains("投递失败") {
                    failed.as_str()
                } else {
                    uncertain.as_str()
                }
            );
        }
        assert_eq!(
            letters["items"][0]["dispatch_refs"],
            serde_json::json!(refs)
        );
        assert!(letters["items"][0].get("dispatch_id").is_none());
        assert!(letters["hint"].as_str().unwrap().contains("task_get"));
        assert_eq!(
            crate::mailbox::receive::batch(&db, lead, "issues").unwrap(),
            letters
        );
        assert!(!mail.body.contains("原文") && !mail.body.contains("private"));
        let count: i64 = db
            .read()
            .query_row(
                "SELECT count(*) FROM dispatches d, json_each(d.notified) n WHERE n.value IN ('failed','uncertain')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn acceptance_deadline_uses_confirmation_and_issues_are_deduplicated_across_changes() {
        let (_dir, db, mut args) = fixture();
        let waiting = order(&db, &args);
        args["item_id"] = "j".into();
        let accepted = order(&db, &args);
        db.write()
            .execute_batch(
                "UPDATE dispatches SET delivery='delivered',created_at=datetime('now','-1 day'),
             confirmed_at=datetime('now','-4 minutes'),
             accepted_at=CASE WHEN item_id='j' THEN datetime('now') END;",
            )
            .unwrap();
        assert!(!sweep(&db).unwrap());
        db.write()
            .execute(
                "UPDATE dispatches SET confirmed_at=datetime('now','-5 minutes')",
                [],
            )
            .unwrap();
        assert!(sweep(&db).unwrap());
        let mail = db
            .mailbox_read("s", &db.mailbox_unread_ids("s").unwrap()[0])
            .unwrap();
        assert!(mail.body.contains("未接单"));
        crate::mailbox::receive::batch(&db, "s", "review-late-acceptance").unwrap();
        let read = || {
            crate::workspace::task_space::read(
                &db,
                Some("s"),
                "task_get",
                &serde_json::json!({"task_id":"t"}),
            )
            .unwrap()
        };
        let view = read();
        assert_eq!(view["counts"]["issues"], 1);
        let desktop = || {
            crate::workspace::task_space::read(
                &db,
                None,
                "task_list",
                &serde_json::json!({"scope":"overview"}),
            )
            .unwrap()
        };
        let incident = desktop()["items"][0]["incident"].clone();
        assert_eq!(incident["item_id"], "i");
        assert_eq!(incident["cause"], "送达 5 分钟未接单");
        assert!(view["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "i" && item["issue"] == "送达 5 分钟未接单"));
        assert_eq!(mail.fields.dispatch_refs.len(), 1);
        assert_eq!(mail.fields.dispatch_refs[0].dispatch_id, waiting);

        for issue in ["进程退出", "", "长时间未反馈", "进程退出"] {
            db.write()
                .execute(
                    "UPDATE dispatches SET issue=? WHERE id=?",
                    params![issue, accepted],
                )
                .unwrap();
            assert!(sweep(&db).unwrap());
            assert!(!sweep(&db).unwrap());
            assert_eq!(
                db.mailbox_unread_ids("s").unwrap().len(),
                usize::from(!issue.is_empty())
            );
            assert_eq!(
                read()["counts"]["issues"],
                if issue.is_empty() { 1 } else { 2 }
            );
        }
        assert!(desktop()["items"][0]["incident"].is_null());
        let ids = db.mailbox_unread_ids("s").unwrap();
        assert!(db
            .mailbox_read("s", &ids[0])
            .unwrap()
            .body
            .ends_with("执行异常 · 进程退出"));
    }

    #[test]
    fn unread_batch_loses_only_resolved_rounds_then_stops_waking() {
        let (_dir, db, mut args) = fixture();
        let first = order(&db, &args);
        args["item_id"] = "j".into();
        let second = order(&db, &args);
        db.write()
            .execute("UPDATE dispatches SET issue='进程退出'", [])
            .unwrap();
        assert!(sweep(&db).unwrap());
        let batch = db.mailbox_unread_ids("s").unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(
            db.mailbox_read("s", &batch[0])
                .unwrap()
                .fields
                .dispatch_refs
                .len(),
            2
        );
        db.write()
            .execute("UPDATE dispatches SET issue='' WHERE id=?", [first])
            .unwrap();
        assert!(sweep(&db).unwrap());
        assert_eq!(db.mailbox_unread_ids("s").unwrap(), batch);
        let mail = db.mailbox_read("s", &batch[0]).unwrap();
        assert_eq!(mail.body.lines().count(), 1);
        assert_eq!(mail.fields.dispatch_refs.len(), 1);
        assert_eq!(mail.fields.dispatch_refs[0].dispatch_id, second);
        db.write()
            .execute("UPDATE dispatches SET issue=''", [])
            .unwrap();
        assert!(sweep(&db).unwrap());
        assert!(!crate::terminal::notifications::allows_cold_wake(
            &db, None, "s", &batch
        ));
        assert_eq!(
            crate::mailbox::receive::batch(&db, "s", "after").unwrap()["items"],
            serde_json::json!([])
        );
    }

    #[test]
    fn resolved_or_superseded_work_and_lost_authority_never_wake_the_lead() {
        let (_dir, db, args) = fixture();
        order(&db, &args);
        db.write()
            .execute("UPDATE dispatches SET issue='工具不可用'", [])
            .unwrap();
        for state in [
            "closure='superseded',active=0,delivery='uncertain'",
            "closure='ended',verified_stop='checked'",
        ] {
            db.write()
                .execute(&format!("UPDATE dispatches SET {state}"), [])
                .unwrap();
            assert!(!sweep(&db).unwrap());
        }
        db.write()
            .execute(
                "UPDATE dispatches SET closure=NULL,verified_stop='',delivery='failed',active=0",
                [],
            )
            .unwrap();
        order(&db, &args);
        assert!(!sweep(&db).unwrap());
        db.write()
            .execute_batch(
                "UPDATE dispatches SET issue='进程退出';
             UPDATE workstreams SET lead_session_id='s2';",
            )
            .unwrap();
        assert!(!sweep(&db).unwrap());
        assert!(db.mailbox_arrivals(0).unwrap().is_empty());
        db.write()
            .execute("UPDATE workstreams SET lead_session_id='s'", [])
            .unwrap();
        assert!(sweep(&db).unwrap());
    }

    #[test]
    fn separate_leads_receive_only_their_own_dispatch_ids() {
        use crate::workspace::task_space::write;
        use serde_json::json;
        let (_dir, db, args) = fixture();
        let first = order(&db, &args);
        let task = write(
            &db,
            Some("x"),
            "task_create",
            &json!({"title":"another","project_ids":["q"],"items":[{"title":"test"}]}),
            "create",
        )
        .unwrap();
        let batch = write(&db, Some("x"), "task_assign",
            &json!({"task_id":task["task_id"],"assignments":[{"instruction":"check","item_id":task["items"][0]["item_id"],"session_id":"y"}]}), "assign").unwrap();
        let second = batch["assignments"][0]["dispatch_id"].as_str().unwrap();
        db.write()
            .execute("UPDATE dispatches SET issue='private diagnostic'", [])
            .unwrap();
        assert!(sweep(&db).unwrap());
        let arrivals = db.mailbox_arrivals(0).unwrap();
        assert_eq!(arrivals.len(), 2);
        for (_, lead, id) in arrivals {
            let mail = db.mailbox_read(&lead, &id).unwrap();
            assert_eq!(mail.fields.dispatch_refs.len(), 1);
            assert_eq!(
                mail.fields.dispatch_refs[0].dispatch_id,
                if lead == "s" { first.as_str() } else { second }
            );
            assert!(!mail.body.contains("private diagnostic"));
        }
    }
}
