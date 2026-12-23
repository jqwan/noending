//! Coalesce dispatch exceptions into ordinary inbox arrivals for the current lead.
//! Never submit terminal input or turn a reminder into another work order.
use crate::{
    error::Result,
    storage::{mailbox::insert_notice, Db},
    workspace::task_space::can_manage_task_conn,
};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

// Use a non-routable address, never the lead or the worker's identity.
const SYSTEM: &str = "noending:dispatch";

struct Alert {
    task: String,
    dispatch: String,
    // Keep the receipt for each distinct exception even if an issue clears
    // and later recurs. Never copy private diagnostics into the inbox.
    notified: BTreeMap<String, String>,
    pending: Vec<(String, &'static str)>,
}

fn collect(c: &Connection) -> Result<BTreeMap<String, Vec<Alert>>> {
    // A failed delivery retires its round, so active=1 alone would miss it.
    // A newer round or a committed reply (even pending reconciliation) wins.
    let mut stmt = c.prepare(
        "SELECT d.sender_session_id,d.task_id,d.id,d.delivery,k.issue,k.notified,
                d.delivery='delivered' AND k.accepted_at IS NULL
                  AND julianday(d.confirmed_at)<=julianday('now','-5 minutes') AS overdue
         FROM dispatches d JOIN dispatch_control k ON k.dispatch_id=d.id
         JOIN workstreams w ON w.id=d.task_id AND w.lead_session_id=d.sender_session_id
         JOIN task_items i ON i.id=d.item_id AND i.task_id=w.id
         WHERE w.status='active' AND w.visibility='normal' AND d.task_id!=''
           AND i.status IN ('pending','active')
           AND d.feedback='none' AND d.stop_verified=0 AND d.delivery!='revoked'
           AND (d.active=1 OR d.delivery='failed')
           AND (d.delivery IN ('failed','uncertain') OR overdue OR trim(k.issue)!='')
           AND NOT EXISTS(SELECT 1 FROM dispatches n WHERE n.item_id=d.item_id AND n.round>d.round)
           AND NOT EXISTS(SELECT 1 FROM dispatch_reconcile r WHERE r.original_id=d.message_id)
           AND NOT EXISTS(SELECT 1 FROM dispatch_replies r WHERE r.dispatch_id=d.id)
         ORDER BY d.sender_session_id,d.task_id,d.id",
    )?;
    let mut rows = stmt.query([])?;
    let mut by_lead = BTreeMap::<String, Vec<Alert>>::new();
    while let Some(row) = rows.next()? {
        let lead: String = row.get(0)?;
        let task: String = row.get(1)?;
        let history: String = row.get(5)?;
        let notified: BTreeMap<String, String> = if history.is_empty() {
            BTreeMap::new()
        } else {
            serde_json::from_str(&history)?
        };
        let mut pending = Vec::new();
        match row.get::<_, String>(3)?.as_str() {
            "failed" => pending.push(("failed".into(), "投递失败")),
            "uncertain" => pending.push(("uncertain".into(), "投递存疑")),
            "delivered" if row.get::<_, Option<bool>>(6)? == Some(true) => {
                pending.push(("unaccepted".into(), "送达 5 分钟未接单"));
            }
            _ => {}
        }
        let issue: String = row.get(4)?;
        if !issue.trim().is_empty() {
            let key = format!("issue-{:x}", Sha256::digest(issue.trim()));
            pending.push((key, "执行异常，详见 issue"));
        }
        pending.retain(|(key, _)| !notified.contains_key(key));
        if !pending.is_empty() && can_manage_task_conn(c, &lead, &task)? {
            by_lead.entry(lead).or_default().push(Alert {
                task,
                dispatch: row.get(2)?,
                notified,
                pending,
            });
        }
    }
    Ok(by_lead)
}

pub(crate) fn sweep(db: &Db) -> Result<bool> {
    db.tx(|c| {
        let mut sent = false;
        for (lead, alerts) in collect(c)? {
            let mut body = String::from(
                "【NoEnding 调度异常提醒】请用 task_get 核对投递、接单和反馈，可能已发出时勿重发。无需回复本信。",
            );
            let mut digest = Sha256::new();
            for alert in &alerts {
                let mut reasons = Vec::new();
                for (key, label) in &alert.pending {
                    digest.update(serde_json::to_vec(&(&alert.dispatch, key))?);
                    reasons.push(*label);
                }
                body.push_str(&format!(
                    "\ntask_id={} dispatch_id={} · {}",
                    alert.task, alert.dispatch, reasons.join("、")
                ));
            }
            let event = format!("dispatch-alert:{:x}", digest.finalize());
            let (mail, fresh) = insert_notice(c, &lead, &event, SYSTEM, &body)?;
            sent |= fresh;
            for mut alert in alerts {
                for (key, _) in alert.pending {
                    alert.notified.insert(key, mail.clone());
                }
                c.execute(
                    "UPDATE dispatch_control SET notified=? WHERE dispatch_id=?",
                    params![serde_json::to_string(&alert.notified)?, alert.dispatch],
                )?;
            }
        }
        Ok(sent)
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
    fn failed_and_uncertain_rounds_share_one_non_user_arrival_and_receipt() {
        let (_dir, db, mut args) = fixture();
        let failed = order(&db, &args);
        args["item_id"] = "j".into();
        let uncertain = order(&db, &args);
        db.write().execute_batch(
            "UPDATE dispatches SET delivery='failed',active=0,proof='private' WHERE item_id='i';
             UPDATE dispatches SET delivery='uncertain',reason='private' WHERE item_id='j';
             CREATE TRIGGER fail_receipt BEFORE UPDATE OF notified ON dispatch_control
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
        assert_eq!(mail.origin, "local");
        assert!(db
            .mailbox_edit(lead, id, mail.revision, "replacement")
            .is_err());
        assert!(db.mailbox_delete(lead, id, mail.revision).is_err());
        let letters = crate::mailbox::receive::batch(&db, lead, "issues").unwrap();
        assert_eq!(letters["items"][0]["type"], "system");
        assert_eq!(letters["items"][0]["from"], "NoEnding");
        assert_eq!(letters["items"][0]["id"], *id);
        assert!(!sweep(&db).unwrap());
        assert!(!db.has_unread_user_mail(lead).unwrap());
        assert!(mail.dispatch_id.is_none() && mail.reply_to.is_none());
        assert!(mail.body.contains("投递失败") && mail.body.contains("投递存疑"));
        assert!(mail.body.contains(&failed) && mail.body.contains(&uncertain));
        assert!(!mail.body.contains("原文") && !mail.body.contains("private"));
        let count: i64 = db
            .read()
            .query_row(
                "SELECT count(*) FROM dispatch_control k, json_each(k.notified) n WHERE n.value=?",
                [id],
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
             confirmed_at=datetime('now','-4 minutes');
             UPDATE dispatch_control SET accepted_at=datetime('now') WHERE dispatch_id IN
             (SELECT id FROM dispatches WHERE item_id='j');",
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
            .mailbox_list("s", "all", None, 10)
            .unwrap()
            .items
            .remove(0);
        assert!(mail.body.contains("未接单") && mail.body.contains(&waiting));
        assert!(!mail.body.contains(&accepted));

        for (issue, fresh) in [
            ("进程退出", true),
            ("", false),
            ("长时间未反馈", true),
            ("进程退出", false),
        ] {
            db.write()
                .execute(
                    "UPDATE dispatch_control SET issue=? WHERE dispatch_id=?",
                    params![issue, accepted],
                )
                .unwrap();
            assert_eq!(sweep(&db).unwrap(), fresh);
        }
        assert_eq!(db.mailbox_arrivals(0).unwrap().len(), 3);
    }

    #[test]
    fn resolved_or_superseded_work_and_lost_authority_never_wake_the_lead() {
        let (_dir, db, args) = fixture();
        order(&db, &args);
        db.write()
            .execute_batch(
                "UPDATE dispatch_control SET issue='工具不可用';
             INSERT INTO dispatch_reconcile SELECT 'reply',message_id,created_at FROM dispatches;",
            )
            .unwrap();
        assert!(!sweep(&db).unwrap());
        db.write()
            .execute_batch("DELETE FROM dispatch_reconcile")
            .unwrap();
        for state in [
            "feedback='replied'",
            "feedback='superseded',active=0,delivery='uncertain'",
            "feedback='ended',verified_stop='checked'",
        ] {
            db.write()
                .execute(&format!("UPDATE dispatches SET {state}"), [])
                .unwrap();
            assert!(!sweep(&db).unwrap());
        }
        db.write()
            .execute(
                "UPDATE dispatches SET feedback='none',verified_stop='',delivery='failed',active=0",
                [],
            )
            .unwrap();
        order(&db, &args);
        assert!(!sweep(&db).unwrap());
        db.write()
            .execute_batch(
                "UPDATE dispatch_control SET issue='进程退出';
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
            &json!({"task_id":task["task_id"],"assignments":[{"item_id":task["items"][0]["item_id"],"session_id":"y"}]}), "assign").unwrap();
        let second = batch["assignments"][0]["dispatch_id"].as_str().unwrap();
        db.write()
            .execute("UPDATE dispatch_control SET issue='private diagnostic'", [])
            .unwrap();
        assert!(sweep(&db).unwrap());
        let arrivals = db.mailbox_arrivals(0).unwrap();
        assert_eq!(arrivals.len(), 2);
        for (_, lead, id) in arrivals {
            let mail = db.mailbox_read(&lead, &id).unwrap();
            assert_eq!(mail.body.contains(&first), lead == "s");
            assert_eq!(mail.body.contains(second), lead == "x");
            assert!(!mail.body.contains("private diagnostic"));
        }
    }
}
