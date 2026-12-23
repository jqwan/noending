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

pub(super) fn load(db: &Db, namespace: &str, link: &mut Link) -> CliResult<()> {
    link.namespace = namespace.into();
    let conn = db.read();
    if let Some((epoch, remote, next, through)) = conn.query_row(
        "SELECT epoch,remote_epoch,next_seq,through_seq FROM remote_mail_links WHERE namespace=? AND peer_id=?",
        params![namespace, link.id],
        |r| Ok((r.get::<_, String>(0)?,r.get::<_, Option<String>>(1)?,r.get::<_, u64>(2)?,r.get::<_, u64>(3)?)),
    ).optional()? {
        link.mail_epoch = epoch;
        link.remote_mail_epoch = remote;
        link.next = next;
        link.through = through;
        for (table, received) in [("remote_mail_sent",false),("remote_mail_received",true)] {
            let filter = if received { " AND remote_epoch=(SELECT remote_epoch FROM remote_mail_links WHERE namespace=?1 AND peer_id=?2)" } else { "" };
            let mut stmt = conn.prepare(&format!("SELECT payload FROM {table} WHERE namespace=?1 AND peer_id=?2{filter} ORDER BY seq"))?;
            for payload in stmt.query_map(params![namespace,link.id],|r|r.get::<_,String>(0))? {
                let payload = payload?;
                if received { link.received.push(serde_json::from_str(&payload)?); }
                else { link.sent.push(serde_json::from_str(&payload)?); }
            }
        }
    }
    let persisted = !link.mail_epoch.is_empty();
    link.init_mail();
    if persisted {
        link.persisted_mail = snapshot(link)?;
    }
    Ok(())
}

fn snapshot(link: &Link) -> CliResult<String> {
    Ok(serde_json::to_string(&(
        &link.mail_epoch,
        &link.remote_mail_epoch,
        link.next,
        link.through,
        &link.sent,
        &link.received,
    ))?)
}

pub(super) fn retired(db: &Db, link: &Link, epoch: &str) -> CliResult<bool> {
    Ok(db.read().query_row("SELECT EXISTS(SELECT 1 FROM remote_mail_epochs WHERE namespace=? AND peer_id=? AND remote_epoch=?)",
        params![link.namespace,link.id,epoch],|r|r.get(0))?)
}

pub(super) fn checkpoint(
    conn: &Connection,
    namespace: &str,
    link: &Link,
) -> crate::error::Result<()> {
    conn.execute("INSERT INTO remote_mail_links(namespace,peer_id,epoch,remote_epoch,next_seq,through_seq) VALUES(?,?,?,?,?,?)
        ON CONFLICT(namespace,peer_id) DO UPDATE SET epoch=excluded.epoch,remote_epoch=excluded.remote_epoch,next_seq=excluded.next_seq,through_seq=excluded.through_seq
        WHERE epoch IS NOT excluded.epoch OR remote_epoch IS NOT excluded.remote_epoch OR next_seq<>excluded.next_seq OR through_seq<>excluded.through_seq",
        params![namespace,link.id,link.mail_epoch,link.remote_mail_epoch,link.next,link.through])?;
    if let Some(epoch) = &link.remote_mail_epoch {
        conn.execute("INSERT OR IGNORE INTO remote_mail_epochs(namespace,peer_id,remote_epoch) VALUES(?,?,?)", params![namespace,link.id,epoch])?;
    }
    // Do not evict immutable receipts on a timer or a presentation history cap.
    for m in &link.sent {
        conn.execute("INSERT INTO remote_mail_sent(namespace,peer_id,message_id,seq,actor,event_key,payload) VALUES(?,?,?,?,?,?,?)
          ON CONFLICT(namespace,peer_id,message_id) DO UPDATE SET payload=excluded.payload WHERE payload<>excluded.payload",
          params![namespace,link.id,m.id,m.seq,m.from,m.event_key,serde_json::to_string(m)?])?;
    }
    for r in &link.received {
        conn.execute("INSERT INTO remote_mail_received(namespace,peer_id,remote_epoch,remote_id,seq,payload) VALUES(?,?,?,?,?,?)
          ON CONFLICT(namespace,peer_id,remote_epoch,remote_id) DO UPDATE SET payload=excluded.payload WHERE payload<>excluded.payload",
          params![namespace,link.id,link.remote_mail_epoch,r.remote_id,r.seq,serde_json::to_string(r)?])?;
    }
    Ok(())
}

pub(super) fn save(db: &Db, namespace: &str, link: &mut Link) -> CliResult<()> {
    link.namespace = namespace.into();
    link.init_mail();
    let state = snapshot(link)?;
    if state == link.persisted_mail {
        return Ok(());
    }
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    checkpoint(&tx, namespace, link)?;
    tx.commit()?;
    link.persisted_mail = state;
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
    conn.execute("INSERT INTO remote_mail_received(namespace,peer_id,remote_epoch,remote_id,seq,payload) VALUES(?,?,?,?,?,?)
        ON CONFLICT(namespace,peer_id,remote_epoch,remote_id) DO UPDATE SET payload=excluded.payload",
        params![link.namespace,link.id,link.remote_mail_epoch,receipt.remote_id,receipt.seq,serde_json::to_string(&receipt)?])?;
    Ok(())
}
