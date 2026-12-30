//! Paired workspaces exchange only shared mailbox cards, letters and receipts.
//! All writers (including a short-lived ne) take the same Home/file leases.
//! HTTP is never performed while holding either a file lease or the DB writer.
pub(in crate::remote) mod personal;
pub(crate) use personal::sender_contact;
mod directory;
mod protocol;
mod storage;
#[cfg(test)]
mod tests;
pub(super) mod transport;

use super::{desktop_work, fail, unavailable, RemoteState};
use crate::{
    cli::{CliError, CliResult},
    commands::AppState,
    platform::file_lock,
    storage::{new_id, now, Db},
    workspace::home::NoEndingHome,
};
use chrono::{DateTime, Utc};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tauri::State;

const MAX_LINKS: usize = 8;
const MAX_CARDS: usize = 32;
const QUEUE: usize = 64;
const HISTORY: usize = 128;
const TTL: i64 = 300;
type Key = [u8; 32];

fn invalid() -> CliError {
    fail(
        "invalid_arguments",
        "工作区互联参数无效，请检查会话、地址或邀请码。",
    )
}
fn denied() -> CliError {
    fail(
        "permission_denied",
        "工作区未配对，或双方尚未共享对应的会话。",
    )
}
fn full() -> CliError {
    fail(
        "operation_rejected",
        "工作区连接、共享会话或待投递信件已达上限。",
    )
}
fn stamp() -> i64 {
    Utc::now().timestamp()
}
fn expires(at: i64) -> String {
    DateTime::from_timestamp(at, 0)
        .unwrap_or_default()
        .to_rfc3339()
}
fn uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|u| !u.is_nil() && u.to_string() == id)
}
fn name_ok(s: &str) -> bool {
    !s.trim().is_empty()
        && s.trim() == s
        && s.chars().count() <= 48
        && !s.chars().any(char::is_control)
}
fn body_ok(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 16 * 1024 && !s.contains('\0')
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Card {
    id: String,
    title: String,
    project: Option<String>,
}

const CARDS: &str = "SELECT s.id,CASE WHEN a.agent_id IS NOT NULL THEN substr(p.name,1,100)
 ELSE substr(coalesce(s.custom_title,nullif(trim(s.title),''),'未命名会话'),1,160) END,substr(p.name,1,100)
 FROM sessions s LEFT JOIN project_session_membership m ON m.session_id=s.id
 LEFT JOIN projects p ON m.project_id=p.id
 LEFT JOIN project_agents a ON a.project_id=p.id
 WHERE s.archived_at IS NULL AND (p.id IS NULL OR p.visibility='normal')";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Card> {
    Ok(Card {
        id: r.get(0)?,
        title: r.get(1)?,
        project: r.get(2)?,
    })
}
fn card(db: &Db, id: &str) -> CliResult<Option<Card>> {
    if !uuid(id) {
        return Ok(None);
    }
    Ok(db
        .read()
        .query_row(&format!("{CARDS} AND s.id=?1"), [id], row)
        .optional()?)
}
fn candidates(db: &Db, query: &str) -> CliResult<Vec<Card>> {
    let conn = db.read();
    let mut stmt = conn.prepare(&format!(
        "{CARDS} AND (instr(lower(s.id),lower(?1)) OR instr(lower(COALESCE(s.custom_title,s.title)),lower(?1))
                       OR instr(lower(p.name),lower(?1)))
         ORDER BY coalesce(s.last_activity_at,s.started_at) DESC,s.id LIMIT 50"
    ))?;
    let cards = stmt
        .query_map([query.trim()], row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(cards.into_iter().filter(|c| uuid(&c.id)).collect())
}

#[derive(Serialize, Deserialize)]
struct Share {
    generation: String,
    wake: bool,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Contact {
    card: Card,
    generation: String,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Status {
    Queued,
    Delivered,
    Read,
    Rejected,
}
#[derive(Serialize, Deserialize)]
struct Sent {
    #[serde(skip)]
    event_key: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reply_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    feedback: Option<crate::mailbox::Feedback>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review_through: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
    #[serde(skip)]
    id: String,
    #[serde(skip)]
    seq: u64,
    #[serde(skip)]
    from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sender_grant: Option<String>,
    target_epoch: String,
    to: String,
    generation: String,
    created_at: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
}
#[derive(Serialize, Deserialize, Clone)]
struct Received {
    // Local mailbox identity is assigned only on delivery. The authenticated
    // remote ID and sequence belong to this link, never to the local session.
    id: Option<String>,
    #[serde(skip)]
    remote_id: String,
    fingerprint: String,
    #[serde(skip)]
    seq: u64,
    to: String,
    status: Status,
    generation: String,
    wake: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pending_read: bool,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Invitation {
    host: String,
    name: String,
    secret: Key,
    until: i64,
}

#[derive(Serialize, Deserialize, Default)]
struct Link {
    id: String,
    key: Key,
    // Only the joining workspace initiates requests.
    host: Option<String>,
    bootstrap: Option<String>,
    local: String,
    name: String,
    until: i64,
    approved: bool,
    linked: bool,
    last_seen: i64,
    round: u64,
    shared: BTreeMap<String, Share>,
    contacts: BTreeMap<String, Contact>,
    #[serde(skip)]
    mail_epoch: String,
    #[serde(skip)]
    remote_mail_epoch: Option<String>,
    #[serde(skip)]
    namespace: String,
    #[serde(skip)]
    loaded: storage::Loaded,
    #[serde(skip)]
    read_acks: Vec<u64>,
    #[serde(skip)]
    disable_wake: Vec<String>,
    #[serde(skip)]
    next: u64,
    #[serde(skip)]
    through: u64,
    #[serde(skip)]
    sent: Vec<Sent>,
    #[serde(skip)]
    received: Vec<Received>,
}
#[derive(Serialize, Deserialize)]
struct Revoked {
    id: String,
    key: Key,
    host: Option<String>,
    round: u64,
    until: i64,
}
#[derive(Serialize, Deserialize, Default)]
struct Store {
    invitation: Option<Invitation>,
    links: Vec<Link>,
    revoked: Vec<Revoked>,
}

impl Store {
    fn cleanup(&mut self) {
        let t = stamp();
        if self.invitation.as_ref().is_some_and(|v| v.until <= t) {
            self.invitation = None;
        }
        self.links.retain(|l| l.linked || l.until > t);
        self.revoked.retain(|r| r.until > t);
    }
    fn retire(&mut self, index: usize) {
        let l = self.links.remove(index);
        // Keep only what is needed to authenticate a final disconnect. Once
        // discarded, an unknown key can never re-create the pairing.
        self.revoked.push(Revoked {
            id: l.id,
            key: l.key,
            host: l.host,
            round: l.round,
            until: if l.linked {
                stamp() + 7 * 86400
            } else {
                l.until
            },
        });
        if self.revoked.len() > 32 {
            self.revoked.remove(0);
        }
    }
    fn view(&self, db: &Db, enabled: bool) -> CliResult<Value> {
        let mut links = vec![];
        let mut pending = None;
        for l in &self.links {
            if !l.linked {
                pending = Some(
                    json!({"id":l.id,"name":l.name,"expires_at":expires(l.until),"approved":l.approved,"incoming":l.host.is_none(),"verification":protocol::verification(l)}),
                );
                continue;
            }
            let mut shared = vec![];
            for (id, share) in &l.shared {
                if let Some(c) = card(db, id)? {
                    let mut item = json!(c);
                    item["wake"] = json!(share.wake);
                    shared.push(item);
                }
            }
            let contacts = l.contacts.values().map(|c| &c.card).collect::<Vec<_>>();
            links.push(json!({"id":l.id,"name":l.name,"online":enabled && l.online(),"shared":shared,"contacts":contacts,"queued":l.queued()}));
        }
        let invitation = self
            .invitation
            .as_ref()
            .map(|v| json!({"code":protocol::code(v),"expires_at":expires(v.until)}));
        Ok(json!({"links":links,"pending":pending,"invitation":invitation}))
    }
}
impl Link {
    fn permits_wake(&self, db: &Db, session: &str, local_id: &str) -> CliResult<bool> {
        let Some(share) = self.shared.get(session).filter(|s| self.linked && s.wake) else {
            return Ok(false);
        };
        storage::wake(db, self, session, local_id, &share.generation)
    }
    fn online(&self) -> bool {
        (0..16).contains(&(stamp() - self.last_seen))
    }
    fn queued(&self) -> usize {
        self.sent
            .iter()
            .filter(|s| s.status == Status::Queued)
            .count()
    }
    fn address(&self, id: &str) -> String {
        format!("peer:{}:{id}", self.id)
    }
    // Resolve titles only from the current grant, never from a saved receipt.
    fn receipt(&self, msg: &Sent, personal_agent: bool) -> Value {
        let title = self
            .contacts
            .get(&msg.to)
            .filter(|c| c.generation == msg.generation)
            .map(|c| {
                if personal_agent {
                    c.card.project.as_deref().unwrap_or("智能体")
                } else {
                    c.card.title.as_str()
                }
            })
            .filter(|title| !title.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| receipt_placeholder(&msg.to));
        json!({"message_id":msg.id,"address":self.address(&msg.to),"workspace":self.name,
            "title":title,"created_at":msg.created_at,"status":msg.status,"reply_to":msg.reply_to,"reply_required":msg.reply_required,"feedback":msg.feedback})
    }

    fn unshare(&mut self, id: &str) {
        self.shared.remove(id);
        for msg in &mut self.sent {
            if msg.from == id && msg.status == Status::Queued {
                msg.status = Status::Rejected;
                msg.body = None;
            }
        }
    }
}

// Resolve only the platform's known vault alias, not arbitrary redirects.
fn store<T>(
    home: &NoEndingHome,
    write: bool,
    f: impl FnOnce(&mut Store) -> CliResult<T>,
) -> CliResult<T> {
    store_with(None, home, write, f)
}
fn store_db<T>(
    db: &Db,
    home: &NoEndingHome,
    write: bool,
    f: impl FnOnce(&mut Store) -> CliResult<T>,
) -> CliResult<T> {
    store_with(Some(db), home, write, f)
}
fn store_with<T>(
    db: Option<&Db>,
    home: &NoEndingHome,
    write: bool,
    f: impl FnOnce(&mut Store) -> CliResult<T>,
) -> CliResult<T> {
    leased(db, home, "peers", write, |data: &mut Store| {
        data.cleanup();
        f(data)
    })
}

// Local writers must not race the OS lock on a polling timer. Under load one
// thread can repeatedly reacquire it while another exhausts its entire wait.
// Only the lookup is global. Separate stores and Homes can progress in parallel.
fn local_store_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(lock) = locks.get(path).and_then(Weak::upgrade) {
        return lock;
    }
    locks.retain(|_, lock| lock.strong_count() != 0);
    let lock = Arc::new(Mutex::new(()));
    locks.insert(path.to_owned(), Arc::downgrade(&lock));
    lock
}

fn leased<S: Default + Serialize + serde::de::DeserializeOwned + storage::QueueStore, T>(
    db: Option<&Db>,
    home: &NoEndingHome,
    name: &str,
    write: bool,
    f: impl FnOnce(&mut S) -> CliResult<T>,
) -> CliResult<T> {
    let _access = home.acquire_access()?;
    let root = home.root.canonicalize()?;
    let dir = root.join(crate::workspace::home::REMOTE_DIR_NAME);
    if !dir.try_exists()? && !write {
        return f(&mut S::default());
    }
    if !dir.try_exists()? {
        let parent = dir.parent().ok_or_else(denied)?;
        if parent.canonicalize()? != parent {
            return Err(denied());
        }
        std::fs::create_dir(&dir).or_else(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Ok(())
            } else {
                Err(e)
            }
        })?;
    }
    if dir.canonicalize()? != dir || !dir.is_dir() {
        return Err(denied());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if dir.metadata()?.permissions().mode() & 0o077 != 0 {
            crate::cli::transport::private_dir(&dir)?;
        }
    }
    let path = dir.join(format!("{name}.json"));
    let lock = dir.join(format!("{name}.lock"));
    #[cfg(windows)]
    let _pin = file_lock::pin_store(&path)?;
    fn check(path: &Path) -> CliResult<()> {
        let meta = match path.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() {
            return Err(denied());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
                return Err(denied());
            }
        }
        Ok(())
    }
    let local = local_store_lock(&lock);
    let _local = local.lock().unwrap_or_else(|e| e.into_inner());
    check(&lock)?;
    let _lock = file_lock::exclusive_wait(&lock, Duration::from_secs(2))?;
    check(&path)?;
    let prior = match file_lock::read_control(&path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut data: S = match &prior {
        Some(bytes) => serde_json::from_slice(bytes)
            .map_err(|_| fail("invalid_peer_store", "工作区互联记录不可读，已保留原文件。"))?,
        None => S::default(),
    };
    let opened;
    let db = if let Some(db) = db {
        db
    } else {
        opened = Db::open(&home.db_path)?;
        &opened
    };
    let mut removed = std::collections::BTreeSet::new();
    data.visit(&mut |link| {
        if write {
            removed.insert(link.id.clone());
        }
        storage::load(db, name, link)
    })?;
    let result = f(&mut data)?;
    if write {
        data.visit(&mut |link| {
            removed.remove(&link.id);
            storage::save(db, name, link)
        })?;
        let text = serde_json::to_string(&data)?;
        if prior.as_deref() != Some(text.as_bytes()) {
            crate::cli::transport::publish_private(&path, &text)?;
        }
        for id in removed {
            storage::forget(db, name, &id)?;
        }
    }
    Ok(result)
}

// A pause preserves established links and their queues. A short-lived
// pairing cannot be completed after the user has stopped the listener.
pub(super) fn pause(home: &NoEndingHome) {
    personal::pause(home);
    if !home.remote_dir.join("peers.json").is_file() {
        return;
    }
    let _ = store(home, true, |s| {
        s.invitation = None;
        if let Some(i) = s.links.iter().position(|l| !l.linked) {
            s.retire(i);
        }
        for l in &mut s.links {
            l.last_seen = 0
        }
        Ok(())
    });
}

pub(crate) fn routes(db: &Db, home: &NoEndingHome, session: &str) -> CliResult<Value> {
    let mut result = store_db(db, home, false, |s| {
        let mut contacts = vec![];
        let mut sent = vec![];
        if card(db, session)?.is_none() {
            return Err(denied());
        }
        for l in s
            .links
            .iter()
            .filter(|l| l.linked && l.shared.contains_key(session))
        {
            for c in l.contacts.values() {
                let mut item = json!(c.card);
                item["address"] = json!(l.address(&c.card.id));
                item["workspace"] = json!(l.name);
                item["online"] = json!(l.online());
                contacts.push(item);
            }
            for msg in storage::history(db, l, session)? {
                sent.push(l.receipt(&msg, false));
            }
        }
        sent.sort_by(|a, b| b["created_at"].as_str().cmp(&a["created_at"].as_str()));
        Ok(json!({"contacts":contacts,"sent":sent}))
    })?;
    personal::extend_routes(db, home, session, &mut result)?;
    Ok(result)
}

#[derive(Clone, Copy)]
pub(crate) enum Outgoing<'a> {
    Instruction { reply_required: bool },
    Reply(&'a str, Option<crate::mailbox::Feedback>, bool),
}
#[cfg(test)]
pub(crate) fn enqueue(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    address: &str,
    message: &str,
    outgoing: Outgoing<'_>,
) -> CliResult<Value> {
    enqueue_with_event(db, home, session, address, message, outgoing, None)
}

pub(crate) fn enqueue_with_event(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    address: &str,
    message: &str,
    outgoing: Outgoing<'_>,
    event_key: Option<&str>,
) -> CliResult<Value> {
    let (pair, to) = address
        .strip_prefix("peer:")
        .and_then(|s| s.split_once(':'))
        .filter(|(p, t)| uuid(p) && uuid(t))
        .ok_or_else(invalid)?;
    if !body_ok(message) {
        return Err(invalid());
    }
    if let Outgoing::Reply(id, feedback, _) = outgoing {
        if !uuid(id) {
            return Err(invalid());
        }
        if let Some(kind) = feedback {
            if !crate::workspace::dispatch::can_send_feedback(&db.read(), session, id, kind)? {
                return Err(CliError::new(
                    "invalid_state",
                    "送验或受阻必须回复本人当前有效的工作指令",
                ));
            }
        }
    }
    if let Some(result) =
        personal::enqueue(db, home, session, pair, to, message, outgoing, event_key)?
    {
        return Ok(result);
    }
    if matches!(outgoing, Outgoing::Reply(_, Some(_), _)) {
        return Err(denied());
    }
    store_db(db, home, true, |s| {
        let link = s
            .links
            .iter_mut()
            .find(|l| l.id == pair && l.linked && l.shared.contains_key(session))
            .ok_or_else(denied)?;
        queue(db, link, session, to, message, outgoing, event_key)
    })
}

fn receipt_placeholder(id: &str) -> String {
    format!("会话 · {:.8}", id)
}

fn queue(
    db: &Db,
    link: &mut Link,
    session: &str,
    to: &str,
    message: &str,
    outgoing: Outgoing<'_>,
    event_key: Option<&str>,
) -> CliResult<Value> {
    link.init_mail();
    if link.remote_mail_epoch.is_none() {
        return Err(denied());
    }
    let reply_to = if let Outgoing::Reply(local_id, _, _) = outgoing {
        Some(db.read().query_row(
            "SELECT remote_id FROM mailbox_messages WHERE peer_id=? AND remote_epoch=? AND id=? AND recipient_session_id=? AND sender_session_id=?",
            rusqlite::params![link.id,link.remote_mail_epoch,local_id,session,link.address(to)], |r|r.get::<_,String>(0)).optional()?.ok_or_else(denied)?)
    } else {
        None
    };
    let address = link.address(to);
    let contact = link.contacts.get(to).ok_or_else(denied)?;
    if card(db, session)?.is_none() {
        return Err(denied());
    }
    if link.queued() >= QUEUE {
        return Err(full());
    }
    let created_at = now();
    let id = new_id();
    link.next = link.next.checked_add(1).ok_or_else(full)?;
    let (reply_required, feedback) = match outgoing {
        Outgoing::Instruction { reply_required } => (reply_required, None),
        Outgoing::Reply(_, feedback, required) => (required, feedback),
    };
    let review_through = match outgoing {
        Outgoing::Reply(id, feedback, _) => {
            crate::storage::mailbox::reply_checkpoint(&db.read(), session, id, feedback)?
        }
        _ => None,
    };
    link.sent.push(Sent {
        review_through,
        event_key: event_key.map(str::to_owned),
        reply_required,
        reply_to,
        feedback,
        id: id.clone(),
        seq: link.next,
        from: session.into(),
        target_epoch: link.remote_mail_epoch.clone().ok_or_else(denied)?,
        sender_grant: link.shared.get(session).map(|s| s.generation.clone()),
        to: to.into(),
        generation: contact.generation.clone(),
        created_at: created_at.clone(),
        status: Status::Queued,
        body: Some(message.into()),
    });
    Ok(json!({"message_id":id,"session":address,"created_at":created_at,"status":"queued"}))
}

pub(crate) fn can_wake(db: &Db, home: &NoEndingHome, session: &str, id: &str) -> bool {
    personal::can_wake(db, home, session, id)
        || store_db(db, home, false, |s| {
            for l in &s.links {
                if l.permits_wake(db, session, id)? {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .unwrap_or(false)
}

pub(crate) fn can_replay_mail(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    message_id: &str,
    address: &str,
) -> CliResult<bool> {
    if card(db, session)?.is_none() {
        return Ok(false);
    }
    let Some((link, to)) = address
        .strip_prefix("peer:")
        .and_then(|s| s.split_once(':'))
    else {
        return Ok(false);
    };
    let check = |l: &Link, personal: bool| -> CliResult<bool> {
        if !l.linked || l.id != link || (personal && !l.online()) {
            return Ok(false);
        }
        let Some(m) = storage::sent(db, l, Some(message_id), None)? else {
            return Ok(false);
        };
        if !personal
            && !l
                .shared
                .get(session)
                .is_some_and(|s| Some(&s.generation) == m.sender_grant.as_ref())
        {
            return Ok(false);
        }
        Ok(l.remote_mail_epoch.as_ref() == Some(&m.target_epoch)
            && m.from == session
            && m.to == to
            && l.contacts
                .get(to)
                .is_some_and(|c| c.generation == m.generation))
    };
    if store_db(db, home, false, |s| {
        for l in &s.links {
            if check(l, false)? {
                return Ok(true);
            }
        }
        Ok(false)
    })? {
        return Ok(true);
    }
    personal::channels_db(db, home, false, |channels| {
        for c in channels.values() {
            if check(&c.link, true)? {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum Edit {
    Invite {
        name: String,
    },
    Join {
        name: String,
        code: String,
    },
    Decide {
        id: String,
        accept: bool,
    },
    Cancel,
    Revoke {
        id: String,
    },
    Share {
        id: String,
        session: String,
        wake: bool,
    },
    Unshare {
        id: String,
        session: String,
    },
}

fn edit(
    db: &Db,
    home: &NoEndingHome,
    enabled: bool,
    origin: Option<&str>,
    edit: Edit,
) -> CliResult<Value> {
    store_db(db, home, true, |s| {
        if matches!(edit, Edit::Invite { .. } | Edit::Join { .. }) {
            if !enabled {
                return Err(unavailable());
            }
            if s.links.len() >= MAX_LINKS {
                return Err(full());
            }
            if s.invitation.is_some() || s.links.iter().any(|l| !l.linked) {
                return Err(fail("request_conflict", "请先完成或取消当前配对。"));
            }
        }
        match edit {
            Edit::Invite { name } => {
                let host = origin
                    .and_then(|o| o.strip_prefix("https://"))
                    .filter(|s| super::tailscale::valid_dns(s))
                    .ok_or_else(unavailable)?;
                if !name_ok(&name) {
                    return Err(invalid());
                }
                s.invitation = Some(Invitation {
                    host: host.to_owned(),
                    name,
                    secret: protocol::secret(),
                    until: stamp() + TTL,
                });
            }
            Edit::Join { name, code } => {
                let link = protocol::join(&code, name)?;
                if origin.is_some_and(|v| v.strip_prefix("https://") == link.host.as_deref()) {
                    return Err(invalid());
                }
                s.links.push(link);
            }
            Edit::Decide { id, accept } => {
                let i = s
                    .links
                    .iter()
                    .position(|l| l.id == id && !l.linked)
                    .ok_or_else(invalid)?;
                if accept {
                    if !enabled {
                        return Err(unavailable());
                    }
                    s.links[i].approved = true;
                } else {
                    s.retire(i);
                }
            }
            Edit::Cancel => {
                s.invitation = None;
                if let Some(i) = s.links.iter().position(|l| !l.linked) {
                    s.retire(i);
                }
            }
            Edit::Revoke { id } => {
                let i = s
                    .links
                    .iter()
                    .position(|l| l.id == id && l.linked)
                    .ok_or_else(invalid)?;
                s.retire(i);
            }
            Edit::Share { id, session, wake } => {
                let l = s
                    .links
                    .iter_mut()
                    .find(|l| l.id == id && l.linked)
                    .ok_or_else(invalid)?;
                if card(db, &session)?.is_none() {
                    return Err(invalid());
                }
                if l.shared.len() >= MAX_CARDS && !l.shared.contains_key(&session) {
                    return Err(full());
                }
                if !wake {
                    l.disable_wake.push(session.clone());
                    for receipt in l.received.iter_mut().filter(|r| r.to == session) {
                        receipt.wake = false;
                    }
                }
                l.shared
                    .entry(session)
                    .or_insert_with(|| Share {
                        generation: new_id(),
                        wake,
                    })
                    .wake = wake;
            }
            Edit::Unshare { id, session } => {
                let l = s
                    .links
                    .iter_mut()
                    .find(|l| l.id == id && l.linked)
                    .ok_or_else(invalid)?;
                l.unshare(&session);
            }
        }
        s.view(db, enabled)
    })
}

#[tauri::command]
pub(crate) async fn workspace_links(
    state: State<'_, AppState>,
    remote: State<'_, RemoteState>,
) -> Result<Value, String> {
    let db = state.db.clone();
    desktop_work(remote, move |r| {
        let enabled = r.lock()?.running.is_some();
        store_db(&db, &r.home, false, |s| s.view(&db, enabled))
    })
    .await
}
#[tauri::command]
pub(crate) async fn workspace_link_edit(
    state: State<'_, AppState>,
    remote: State<'_, RemoteState>,
    edit: Edit,
) -> Result<Value, String> {
    let db = state.db.clone();
    desktop_work(remote, move |r| {
        let inner = r.lock()?;
        self::edit(
            &db,
            &r.home,
            inner.running.is_some(),
            inner.origin.as_deref(),
            edit,
        )
    })
    .await
}
#[tauri::command]
pub(crate) async fn workspace_link_candidates(
    state: State<'_, AppState>,
    remote: State<'_, RemoteState>,
    query: String,
) -> Result<Vec<Card>, String> {
    let db = state.db.clone();
    desktop_work(remote, move |_| candidates(&db, &query)).await
}
#[tauri::command]
pub(crate) async fn workspace_mailbox(
    state: State<'_, AppState>,
    remote: State<'_, RemoteState>,
    session: String,
) -> Result<Value, String> {
    let db = state.db.clone();
    desktop_work(remote, move |r| routes(&db, &r.home, &session)).await
}
