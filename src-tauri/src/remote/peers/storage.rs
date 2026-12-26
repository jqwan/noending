//! One durable delivery history per authenticated link; credentials remain in
//! their protected store. The existing per-Home lease serializes snapshots.
use super::*;
use rusqlite::{params, Connection};

pub(super) trait QueueStore {
    fn visit(&mut self, f: &mut dyn FnMut(&mut Link) -> CliResult<()>) -> CliResult<()>;
}
impl QueueStore for Store {
    fn visit(&mut self, f: &mut dyn FnMut(&mut Link) -> CliResult<()>) -> CliResult<()> {
        for link in &mut self.links {
            f(link)?;
        }
        Ok(())
    }
}
impl QueueStore for personal::Channels {
    fn visit(&mut self, f: &mut dyn FnMut(&mut Link) -> CliResult<()>) -> CliResult<()> {
        for channel in self.values_mut() {
            f(&mut channel.link)?;
        }
        Ok(())
    }
}

impl Link {
    pub(super) fn init_mail(&mut self) {
        if self.mail_epoch.is_empty() {
            self.mail_epoch = new_id();
        }
    }
}

// The hot set is the bounded outgoing queue, its last receipt and unread
// transitions awaiting confirmation. Historical records use indexed lookups.
#[derive(Default)]
pub(super) struct Loaded {
    link: Option<(String, Option<String>, u64, u64, Vec<u64>)>,
    pub(super) sent: BTreeMap<u64, Status>,
    pub(super) received: BTreeMap<u64, (Status, bool, bool)>,
}

fn sent_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Sent> {
    let json: String = r.get(4)?;
    let mut m: Sent = serde_json::from_str(&json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    m.id = r.get(0)?;
    m.seq = r.get(1)?;
    m.from = r.get(2)?;
    m.event_key = r.get(3)?;
    Ok(m)
}

pub(super) fn history(db: &Db, l: &Link, actor: &str) -> CliResult<Vec<Sent>> {
    let conn = db.read();
    let mut st = conn.prepare(
        "SELECT message_id,seq,actor,event_key,payload FROM remote_mail_sent
        WHERE namespace=? AND peer_id=? AND actor=? AND json_extract(payload,'$.feedback') IS NULL
          AND NOT EXISTS(SELECT 1 FROM mailbox_messages m WHERE m.remote_id=json_extract(remote_mail_sent.payload,'$.reply_to')
            AND m.peer_id=remote_mail_sent.peer_id AND m.remote_epoch=json_extract(remote_mail_sent.payload,'$.target_epoch')
            AND m.recipient_session_id=remote_mail_sent.actor AND m.feedback IS NOT NULL)
          ORDER BY seq DESC",
    )?;
    let rows = st.query_map(params![l.namespace, l.id, actor], sent_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
pub(super) fn sent(
    db: &Db,
    l: &Link,
    id: Option<&str>,
    seq: Option<u64>,
) -> CliResult<Option<Sent>> {
    let c = db.read();
    // Separate probes keep SQLite on the two unique keys, including on long histories.
    let by_id = c
        .query_row(
            "SELECT message_id,seq,actor,event_key,payload FROM remote_mail_sent
      WHERE namespace=? AND peer_id=? AND message_id=?",
            params![l.namespace, l.id, id],
            sent_row,
        )
        .optional()?;
    if by_id.is_some() || seq.is_none() {
        return Ok(by_id);
    }
    Ok(c.query_row(
        "SELECT message_id,seq,actor,event_key,payload FROM remote_mail_sent
      WHERE namespace=? AND peer_id=? AND seq=?",
        params![l.namespace, l.id, seq],
        sent_row,
    )
    .optional()?)
}

pub(super) fn wake(
    db: &Db,
    l: &Link,
    session: &str,
    id: &str,
    generation: &str,
) -> CliResult<bool> {
    Ok(db.read().query_row("SELECT EXISTS(SELECT 1 FROM mailbox_messages m JOIN remote_mail_received r
        ON r.namespace=? AND r.peer_id=m.peer_id AND r.remote_id=m.remote_id AND r.remote_epoch=m.remote_epoch
        WHERE m.id=? AND m.peer_id=? AND m.remote_epoch=? AND m.recipient_session_id=?
          AND json_extract(r.payload,'$.id')=m.id AND json_extract(r.payload,'$.generation')=?
          AND json_extract(r.payload,'$.wake')=1)",params![l.namespace,id,l.id,l.remote_mail_epoch,session,generation],|r|r.get(0))?)
}

pub(super) fn replay_digest(db: &Db, l: &Link, id: &str, seq: u64) -> CliResult<Option<String>> {
    let c = db.read();
    let mut st = c.prepare_cached(
        "SELECT json_extract(payload,'$.fingerprint') FROM remote_mail_received
        WHERE namespace=?1 AND peer_id=?2 AND remote_epoch=?3 AND remote_id=?4
        UNION ALL SELECT json_extract(payload,'$.fingerprint') FROM remote_mail_received
        WHERE namespace=?1 AND peer_id=?2 AND remote_epoch=?3 AND seq=?5",
    )?;
    Ok(st
        .query_row(
            params![l.namespace, l.id, l.remote_mail_epoch, id, seq],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn load(db: &Db, namespace: &str, link: &mut Link) -> CliResult<()> {
    link.namespace = namespace.into();
    let conn = db.read();
    if let Some((epoch,remote,next,through,acks))=conn.query_row(
       "SELECT epoch,remote_epoch,next_seq,through_seq,read_acks FROM remote_mail_links WHERE namespace=? AND peer_id=?",
       params![namespace,link.id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,u64>(2)?,r.get::<_,u64>(3)?,r.get::<_,String>(4)?))
    ).optional()?{
        link.mail_epoch=epoch;
        link.remote_mail_epoch=remote;
        link.next=next;
        link.through=through;
        link.read_acks=serde_json::from_str(&acks)?;
        link.loaded.link=Some(head(link));
        let mut st=conn.prepare_cached("SELECT message_id,seq,actor,event_key,payload FROM remote_mail_sent
            WHERE namespace=? AND peer_id=? AND json_extract(payload,'$.status')='queued' ORDER BY seq")?;
        for row in st.query_map(params![namespace,link.id],sent_row)?{
            let m=row?;
            link.loaded.sent.insert(m.seq,m.status);
            link.sent.push(m);
        }
        // Reserve one slot for stop-and-wait delivery. A lost acknowledgement
        // cannot starve an older read or prevent the next queued send.
        let mut st=conn.prepare_cached("SELECT remote_id,seq,payload FROM (
            SELECT remote_id,seq,payload FROM remote_mail_received
            WHERE namespace=?1 AND peer_id=?2 AND remote_epoch=?3 AND seq<>?4
              AND json_extract(payload,'$.pending_read')=1 ORDER BY seq LIMIT ?5)
            UNION ALL SELECT remote_id,seq,payload FROM remote_mail_received
            WHERE namespace=?1 AND peer_id=?2 AND remote_epoch=?3 AND seq=?4")?;
        let mut rows=st.query(params![namespace,link.id,link.remote_mail_epoch,through,HISTORY-1])?;
        while let Some(r)=rows.next()? {
            let mut m:Received=serde_json::from_str(&r.get::<_,String>(2)?)?;
            m.remote_id=r.get(0)?;
            m.seq=r.get(1)?;
            link.loaded.received.insert(m.seq,(m.status,m.wake,m.pending_read));
            link.received.push(m);
        }
    }
    link.init_mail();
    Ok(())
}

fn head(l: &Link) -> (String, Option<String>, u64, u64, Vec<u64>) {
    (
        l.mail_epoch.clone(),
        l.remote_mail_epoch.clone(),
        l.next,
        l.through,
        l.read_acks.clone(),
    )
}

pub(super) fn retired(db: &Db, link: &Link, epoch: &str) -> CliResult<bool> {
    Ok(db.read().query_row("SELECT EXISTS(SELECT 1 FROM remote_mail_epochs WHERE namespace=? AND peer_id=? AND remote_epoch=?)",
        params![link.namespace,link.id,epoch],|r|r.get(0))?)
}

fn changed_sent(link: &Link, m: &Sent) -> bool {
    link.loaded.sent.get(&m.seq) != Some(&m.status)
}
fn changed_received(link: &Link, r: &Received) -> bool {
    link.loaded.received.get(&r.seq) != Some(&(r.status, r.wake, r.pending_read))
}

fn checkpoint(conn: &Connection, namespace: &str, link: &Link) -> crate::error::Result<()> {
    conn.execute("INSERT INTO remote_mail_links(namespace,peer_id,epoch,remote_epoch,next_seq,through_seq,read_acks)
        VALUES(?,?,?,?,?,?,?) ON CONFLICT(namespace,peer_id) DO UPDATE SET epoch=excluded.epoch,
        remote_epoch=excluded.remote_epoch,next_seq=excluded.next_seq,through_seq=excluded.through_seq,read_acks=excluded.read_acks",
        params![namespace,link.id,link.mail_epoch,link.remote_mail_epoch,link.next,link.through,serde_json::to_string(&link.read_acks)?])?;
    if let Some(epoch) = &link.remote_mail_epoch {
        conn.execute("INSERT OR IGNORE INTO remote_mail_epochs(namespace,peer_id,remote_epoch) VALUES(?,?,?)",params![namespace,link.id,epoch])?;
    }
    for m in link.sent.iter().filter(|m| changed_sent(link, m)) {
        conn.execute("INSERT INTO remote_mail_sent(namespace,peer_id,message_id,seq,actor,event_key,payload) VALUES(?,?,?,?,?,?,?)
            ON CONFLICT(namespace,peer_id,message_id) DO UPDATE SET payload=excluded.payload WHERE payload<>excluded.payload",
            params![namespace,link.id,m.id,m.seq,m.from,m.event_key,serde_json::to_string(m)?])?;
        if link.loaded.sent.get(&m.seq) == Some(&Status::Queued)
            && matches!(m.status, Status::Delivered | Status::Read)
        {
            if let Some(original) = &m.reply_to {
                conn.execute("UPDATE mailbox_messages SET remote_reply_id=?1 WHERE peer_id=?2 AND remote_id=?3
                   AND recipient_session_id=?4 AND sender_session_id=?5 AND remote_epoch=?6 AND remote_reply_id IS NULL",
                   params![m.id,link.id,original,m.from,link.address(&m.to),m.target_epoch])?;
            }
        }
    }
    for r in link.received.iter().filter(|r| changed_received(link, r)) {
        put_receipt(conn, link, r)?;
    }
    for id in &link.disable_wake {
        conn.execute("UPDATE remote_mail_received SET payload=json_set(payload,'$.wake',json('false'))
          WHERE namespace=? AND peer_id=? AND remote_epoch=? AND json_extract(payload,'$.to')=? AND json_extract(payload,'$.wake')=1",
          params![namespace,link.id,link.remote_mail_epoch,id])?;
    }
    Ok(())
}

fn put_receipt(conn: &Connection, link: &Link, r: &Received) -> crate::error::Result<()> {
    conn.execute("INSERT INTO remote_mail_received(namespace,peer_id,remote_epoch,remote_id,seq,payload) VALUES(?,?,?,?,?,?)
        ON CONFLICT(namespace,peer_id,remote_epoch,remote_id) DO UPDATE SET payload=excluded.payload WHERE payload<>excluded.payload",
        params![link.namespace,link.id,link.remote_mail_epoch,r.remote_id,r.seq,serde_json::to_string(r)?])?;
    Ok(())
}

pub(super) fn save(db: &Db, namespace: &str, link: &mut Link) -> CliResult<()> {
    link.namespace = namespace.into();
    link.init_mail();
    if link.loaded.link.as_ref() == Some(&head(link))
        && link.disable_wake.is_empty()
        && !link.sent.iter().any(|m| changed_sent(link, m))
        && !link.received.iter().any(|m| changed_received(link, m))
    {
        return Ok(());
    }
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    checkpoint(&tx, namespace, link)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn accept(
    conn: &Connection,
    link: &Link,
    receipt: &Received,
    id: &str,
    wake: bool,
) -> crate::error::Result<()> {
    checkpoint(conn, &link.namespace, link)?;
    let mut receipt = receipt.clone();
    receipt.id = Some(id.into());
    receipt.status = Status::Delivered;
    receipt.wake = wake;
    conn.execute(
        "UPDATE remote_mail_links SET through_seq=? WHERE namespace=? AND peer_id=?",
        params![receipt.seq, link.namespace, link.id],
    )?;
    put_receipt(conn, link, &receipt)
}

// Invoked only on permanent grant removal, never an offline transition.
// The request claim survives so a stale ID cannot trigger a second write.
pub(super) fn forget(db: &Db, namespace: &str, id: &str) -> CliResult<()> {
    db.tx(|tx| {
        for table in [
            "remote_mail_sent",
            "remote_mail_received",
            "remote_mail_epochs",
            "remote_mail_links",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE namespace=? AND peer_id=?"),
                params![namespace, id],
            )?;
        }
        if namespace == "personal-mail" {
            tx.execute("DELETE FROM task_peer_cache WHERE link=?", [id])?;
        }
        Ok(())
    })?;
    Ok(())
}
