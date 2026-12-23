//! The returned letters, their read marks and any accepted orders share one commit.
use crate::{
    cli::CliResult,
    error::Result,
    schedules,
    storage::{now, Db},
    workspace::dispatch,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

const PAGE: usize = 50;
const MAX_BYTES: usize = 512 * 1024;

// A recently submitted work reminder already asks the recipient to take
// all pending letters. Do not suppress a later reminder after acceptance.
pub(crate) fn pending(db: &Db, session: &str) -> Result<bool> {
    Ok(db.read().query_row("SELECT EXISTS(
        SELECT 1 FROM dispatches d JOIN dispatch_control k ON k.dispatch_id=d.id
        WHERE d.target_session_id=?1 AND d.active=1 AND d.feedback='none' AND k.accepted_at IS NULL
        AND d.delivery IN ('queued','sending','delivered') AND julianday(d.attempted_at)>julianday('now','-60 seconds')
    )",[session],|r|r.get(0))?)
}

pub(crate) fn receipt(c: &Connection, session: &str, id: &str) -> Result<Option<Value>> {
    let raw: Option<String> = c
        .query_row(
            "SELECT result FROM mailbox_receive_receipts WHERE session_id=? AND request_id=?",
            params![session, id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
}

fn binding(c: &Connection, session: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatches d JOIN dispatch_control k ON k.dispatch_id=d.id
             JOIN sessions s ON s.id=?1 JOIN workspace_paths p ON p.id=s.workspace_path_id
             WHERE d.target_session_id='' AND d.active=1 AND d.delivery='sending' AND k.automatic=1
             AND julianday(d.attempted_at)>julianday('now','-90 seconds')
             AND d.tool=s.agent_tool AND d.project_id=p.project_id)",
        [session],
        |r| r.get(0),
    )?)
}

pub(crate) fn batch(db: &Db, session: &str, id: &str) -> CliResult<Value> {
    crate::packages::official::require_session(db, session)?;
    if let Some(old) = receipt(&db.read(), session, id)? {
        return Ok(old);
    }
    // A newly started terminal can call before a dispatch has bound its
    // native session. Never substitute another receiver in the same project.
    for _ in 0..25 {
        if !binding(&db.read(), session)? {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(old) = receipt(&tx, session, id)? {
        return Ok(old);
    }
    let result = collect(&tx, session, chrono::Utc::now().timestamp())?;
    tx.execute(
        "INSERT INTO mailbox_receive_receipts(session_id,request_id,result) VALUES(?,?,?)",
        params![session, id, result.to_string()],
    )?;
    tx.commit()?;
    Ok(result)
}

#[derive(serde::Serialize)]
struct Letter {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    from: String,
    body: String,
    created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    feedback: Option<String>,
}

fn letter(row: &rusqlite::Row<'_>) -> rusqlite::Result<Letter> {
    let kind: String = row.get(1)?;
    let (kind, feedback) = match kind.as_str() {
        "review" | "blocked" => ("normal".to_owned(), Some(kind)),
        _ => (kind, None),
    };
    Ok(Letter {
        id: row.get(0)?,
        kind,
        from: row.get(2)?,
        body: row.get(3)?,
        created_at: row.get(4)?,
        reply_to: row.get(5)?,
        feedback,
    })
}

fn collect(c: &Connection, session: &str, at: i64) -> Result<Value> {
    if !schedules::active_session(c, session)? {
        return Err(crate::error::other("此会话已失效"));
    }
    schedules::deliver_due(c, session, at)?;
    // Dispatches can arrive before their delivery callback. A desktop preview
    // does not accept an order, and a revoked or unbound order is never mail
    // that the session can execute. Select first, then mutate outside the scan.
    let mut stmt = c.prepare(
        "SELECT m.id,m.kind,CASE
        WHEN m.kind IN ('system','schedule') THEN 'NoEnding'
        WHEN m.origin IN ('user','remote_user') THEN m.origin
        ELSE coalesce(m.sender_session_id,'user') END,m.body,m.created_at,m.reply_to
        FROM mailbox_messages m LEFT JOIN dispatches d ON d.message_id=m.id
        LEFT JOIN dispatch_control k ON k.dispatch_id=d.id
        WHERE m.recipient_session_id=?1 AND (
        (m.kind!='instruction' AND m.read_at IS NULL) OR
        (m.kind='instruction' AND d.target_session_id=?1 AND d.active=1
         AND d.attempted_at IS NOT NULL AND k.accepted_at IS NULL AND d.feedback='none'))
        ORDER BY CASE WHEN m.kind='system' AND m.event_key LIKE 'recovery:%' THEN 0
        WHEN m.kind='instruction' THEN 1 ELSE 2 END,m.seq",
    )?;
    let mut items = Vec::new();
    let mut bytes = 0;
    let mut more = false;
    for row in stmt.query_map([session], letter)? {
        let item = row?;
        let id = &item.id;
        if item.kind == "instruction" && !dispatch::actionable(c, session, id)? {
            continue;
        }
        bytes += serde_json::to_vec(&item)?.len();
        if items.len() == PAGE || !items.is_empty() && bytes > MAX_BYTES {
            more = true;
            break;
        }
        items.push(item);
    }
    drop(stmt);
    let stamp = now();
    for item in &items {
        let id = &item.id;
        if item.kind == "instruction" && !dispatch::automatic::acknowledge_in(c, session, id)? {
            return Err(crate::error::other("工作指令已变更，请重新收信"));
        }
        c.execute("UPDATE mailbox_messages SET read_at=?,revision=revision+1 WHERE recipient_session_id=? AND id=? AND read_at IS NULL",params![stamp,session,id])?;
    }
    let waiting = binding(c, session)?;
    let mut result = json!({"items":items,"more":more || waiting});
    if waiting {
        result["retry_after_ms"] = json!(1500)
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch::tests::fixture;
    #[test]
    fn receive_verifies_orders_and_returns_each_letter_once() {
        let (_dir, db, args) = fixture();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        let receive = |id: &str| db.tx(|c| collect(c, id, 120)).unwrap();
        assert_eq!(receive("x")["items"], json!([]));
        dispatch::claim(&db, &d, false).unwrap();
        let mail = db
            .mailbox_send("x", None, "【工作指令】不可信正文")
            .unwrap();
        let other = db.mailbox_send("y", None, "foreign").unwrap();
        db.write().execute_batch(r#"INSERT INTO session_schedules(id,session_id,definition,next_at) VALUES
        ('p','x','{"name":"job","description":"定时内容","frequency":{"kind":"once","at":120}}',120),
        ('q','x','{"name":"future","description":"future","frequency":{"kind":"once","at":121}}',121);"#).unwrap();
        assert!(pending(&db, "x").unwrap());
        let page = receive("x");
        let a = page["items"].as_array().unwrap();
        assert_eq!(a.len(), 3, "{page}");
        assert_eq!(a[0]["id"], d.message_id);
        assert_eq!(a[0]["type"], "instruction");
        assert_eq!(a[1]["id"], mail.id);
        assert_eq!(a[1]["type"], "normal");
        assert_eq!(a[1]["from"], "user");
        assert_eq!(a[2]["type"], "schedule");
        assert_eq!(a[2]["from"], "NoEnding");
        assert_eq!(a[2]["body"], "定时内容");
        dispatch::finish(&db, &d.id, "queued", "late").unwrap();
        assert!(!pending(&db, "x").unwrap());
        assert_eq!(receive("x")["items"], json!([]));
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
        assert_eq!(receive("y")["items"][0]["id"], other.id);
        assert!(db
            .read()
            .query_row(
                "SELECT accepted_at IS NOT NULL FROM dispatch_control WHERE dispatch_id=?",
                [&d.id],
                |r| r.get::<_, bool>(0)
            )
            .unwrap());
    }
    #[test]
    fn late_binding_reports_more_without_guessing_a_recipient() {
        let (_dir, db, args) = fixture();
        db.tx(|c| dispatch::change(c, "s", "dispatch_create", &args))
            .unwrap();
        db.write().execute_batch("UPDATE dispatch_control SET automatic=1;
        UPDATE dispatches SET target_session_id='', delivery='sending',attempted_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','-5 seconds')").unwrap();
        let poll = |session: &str| db.tx(|c| collect(c, session, 120)).unwrap();
        assert_eq!(
            poll("x"),
            json!({"items":[],"more":true,"retry_after_ms":1500})
        );
        assert_eq!(poll("y"), json!({"items":[],"more":false}));
        db.write()
            .execute(
                "UPDATE dispatches SET target_session_id='x',delivery='queued'",
                [],
            )
            .unwrap();
        assert_eq!(poll("x")["items"][0]["type"], "instruction");
        assert_eq!(poll("x")["more"], false);
    }

    #[test]
    fn concurrent_receive_replays_only_own_batch_and_pages_without_gaps() {
        let (_dir, db, _) = fixture();
        let path = db.read().path().unwrap().to_owned();
        let other = Db::open(std::path::Path::new(&path)).unwrap();
        for i in 0..(PAGE + 3) {
            db.mailbox_send("x", None, &i.to_string()).unwrap();
        }
        let (a, b) = std::thread::scope(|s| {
            let a = s.spawn(|| batch(&db, "x", "a").unwrap());
            let b = batch(&other, "x", "b").unwrap();
            (a.join().unwrap(), b)
        });
        assert_ne!(a["more"], b["more"]);
        let (first, last) = if a["more"] == true {
            (&a, &b)
        } else {
            (&b, &a)
        };
        let ids: Vec<_> = [first, last]
            .into_iter()
            .flat_map(|v| v["items"].as_array().unwrap())
            .map(|m| m["body"].as_str().unwrap().parse::<usize>().unwrap())
            .collect();
        assert_eq!(ids, (0..PAGE + 3).collect::<Vec<_>>());
        assert_eq!(batch(&other, "x", "a").unwrap(), a);
        assert_eq!(receipt(&db.read(), "y", "a").unwrap(), None);
        assert_eq!(batch(&db, "x", "new").unwrap()["items"], json!([]));
    }
    #[test]
    fn failure_before_receipt_keeps_letters_unread_and_size_limit_only_marks_returned_items() {
        let (_dir, db, _) = fixture();
        for _ in 0..2 {
            db.mailbox_send("x", None, &"a".repeat(MAX_BYTES / 2))
                .unwrap();
        }
        db.write().execute_batch("CREATE TRIGGER fail BEFORE INSERT ON mailbox_receive_receipts BEGIN SELECT RAISE(ABORT,'fault'); END;").unwrap();
        assert!(batch(&db, "x", "a").is_err());
        assert_eq!(db.mailbox_unread("x").unwrap(), 2);
        db.write().execute_batch("DROP TRIGGER fail").unwrap();
        let result = batch(&db, "x", "a").unwrap();
        assert_eq!(result["more"], true);
        assert_eq!(db.mailbox_unread("x").unwrap(), 1);
        assert_eq!(batch(&db, "x", "b").unwrap()["more"], false);
        assert_eq!(db.mailbox_unread("x").unwrap(), 0);
    }
}
