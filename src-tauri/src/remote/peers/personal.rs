//! Same-account workspaces pull each other's queues over device-authenticated
//! Serve. A client can pull mail addressed to it, never submit a sender or a receipt.
//! Keep these channels out of the invitation/key store and its exchange API.
use super::directory::Details;
use super::protocol::Frame;
use super::*;
use crate::remote::{
    auth::{digest, Access, Device},
    client, Inner,
};
use crate::terminal::TerminalSummary;
use crate::workspace::linked_tasks;
use std::collections::BTreeSet;
use tauri::{AppHandle, Manager};

// An old server ignores this header. An old client never receives new fields
// in its strict Packet. Live metadata has its own revision so changing activity
// doesn't resend every ordinary session in a large directory.
// Version 3 omits the old profile field. Other versions still exchange the
// base directory, messages and receipts without optional contact metadata.
pub(in crate::remote) const CONTACTS_PREFIX: &str = "3-";
// Keep the revision cursor intact: older peers ignore this opt-in and
// can still return incremental directory updates.
pub(in crate::remote) const STOP_CHECK_HEADER: &str = "x-noending-stop-check";
pub(in crate::remote) const EXCLUSIONS_HEADER: &str = "x-noending-session-exclusions";
pub(in crate::remote) const CONTACTS_HEADER: &str = "x-noending-contacts";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    revision: String,
    entries: Option<Details>,
}

#[derive(Serialize, Deserialize, Default)]
pub(super) struct Channel {
    #[serde(default)]
    detail_revision: String,
    #[serde(default)]
    details: Details,
    remote_grant: String,
    revision: String,
    agents: BTreeSet<String>,
    pub(super) link: Link,
}
pub(super) type Channels = BTreeMap<String, Channel>;

fn channels<T>(
    home: &NoEndingHome,
    write: bool,
    f: impl FnOnce(&mut Channels) -> CliResult<T>,
) -> CliResult<T> {
    leased(None, home, "personal-mail", write, f)
}
pub(super) fn channels_db<T>(
    db: &Db,
    home: &NoEndingHome,
    write: bool,
    f: impl FnOnce(&mut Channels) -> CliResult<T>,
) -> CliResult<T> {
    leased(Some(db), home, "personal-mail", write, f)
}
fn exists(home: &NoEndingHome) -> bool {
    home.remote_dir.join("personal-mail.json").is_file()
}

pub(in crate::remote) fn prune(home: &NoEndingHome, devices: &[Device]) -> CliResult<()> {
    if !exists(home) {
        return Ok(());
    }
    channels(home, true, |all| {
        all.retain(|grant, _| {
            devices
                .iter()
                .any(|d| d.id == *grant && d.own && d.access == Access::Approved)
        });
        Ok(())
    })
}
// A device block removes the channel. A replacement grant must not
// authorize an earlier receipt, even if the session ID has not changed.
pub(super) fn can_wake(db: &Db, home: &NoEndingHome, session: &str, id: &str) -> bool {
    exists(home)
        && channels_db(db, home, false, |all| {
            for (grant, channel) in all.iter() {
                let l = &channel.link;
                // Work mail is delivered by the order snapshot, not the normal
                // peer queue. Require this grant, epoch and live accepted round.
                if l.online() && l.linked {
                    let c=db.read();
                    let original=c.query_row(
                        "SELECT d.message_id FROM mailbox_messages m
                         JOIN dispatches d ON d.message_id=json_extract(m.headers,'$.supplement_to')
                         JOIN task_peer_cache p ON p.link=d.workspace_id AND p.grant_id=?1
                         WHERE m.id=?2 AND m.recipient_session_id=?3 AND m.peer_id=?4 AND m.remote_epoch=?5
                         AND m.read_at IS NULL AND d.workspace_id=m.peer_id AND d.sender_session_id=m.sender_session_id",
                        rusqlite::params![grant,id,session,l.id,l.remote_mail_epoch],|r|r.get::<_,String>(0)).optional()?;
                    if let Some(mid) = original {
                        return Ok(crate::workspace::dispatch::can_report(&c,session,&mid)?);
                    }
                }
                if l.last_seen > 0
                    && l.shared
                        .get(session)
                        .is_some_and(|s| &s.generation == grant)
                    && l.permits_wake(db, session, id)?
                {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .unwrap_or(false)
}

// A transient refusal (e.g. while the peer is restarting) suspends the
// route immediately, but is not proof of a replacement grant. Forgetting
// the receipt history here would reuse sequence 1 on an unchanged grant.
// prune and accept still discard the entire channel on actual grant changes.
fn suspend(home: &NoEndingHome, grant: &str) -> CliResult<()> {
    if !exists(home) {
        return Ok(());
    }
    channels(home, true, |all| {
        if let Some(c) = all.get_mut(grant) {
            c.link.last_seen = 0;
        }
        Ok(())
    })
}

pub(super) fn pause(home: &NoEndingHome) {
    if exists(home) {
        let _ = channels(home, true, |all| {
            for c in all.values_mut() {
                c.link.last_seen = 0;
            }
            Ok(())
        });
    }
}

impl Channel {
    fn contact(&self, id: &str) -> Option<Value> {
        let card = &self.link.contacts.get(id)?.card;
        let mut item = json!(card);
        item["workspace"] = json!(self.link.name);
        item["address"] = json!(self.link.address(id));
        item["online"] = json!(self.link.online());
        item["personal"] = json!(true);
        if self.agents.contains(id) {
            item["agent_name"] = json!(card.project);
            item["title"] = json!(card.project.as_deref().unwrap_or("智能体"));
        }
        Some(item)
    }
}

pub(super) fn extend_routes(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    result: &mut Value,
) -> CliResult<()> {
    if !exists(home) {
        return Ok(());
    }
    channels_db(db, home, false, |all| {
        for c in all.values().filter(|c| c.link.online()) {
            let l = &c.link;
            let contacts = result["contacts"].as_array_mut().ok_or_else(invalid)?;
            for id in l.contacts.keys() {
                let Some(mut item) = c.contact(id) else {
                    continue;
                };
                // Rich hints belong to the contact list only. Inbound mail
                // labels and sender_authority never inherit roles or tasks.
                if let Some(detail) = c
                    .details
                    .get(id)
                    .filter(|d| c.agents.contains(id) && d.valid())
                {
                    item["session_id"] = json!(id);
                    if let (Some(target), Value::Object(fields)) =
                        (item.as_object_mut(), json!(detail))
                    {
                        target.extend(fields);
                    }
                }
                contacts.push(item);
            }
            let sent = result["sent"].as_array_mut().ok_or_else(invalid)?;
            for m in storage::history(db, l, session)? {
                sent.push(l.receipt(&m, c.agents.contains(&m.to)));
            }
            sent.sort_by(|a, b| b["created_at"].as_str().cmp(&a["created_at"].as_str()));
        }
        Ok(())
    })
}

pub(super) fn enqueue(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    pair: &str,
    to: &str,
    message: &str,
    outgoing: Outgoing<'_>,
    event_key: Option<&str>,
) -> CliResult<Option<Value>> {
    if !exists(home) {
        return Ok(None);
    }
    channels_db(db, home, true, |all| {
        let Some(c) = all.values_mut().find(|c| c.link.id == pair) else {
            return Ok(None);
        };
        if !c.link.online() {
            return Err(denied());
        }
        queue(db, &mut c.link, session, to, message, outgoing, event_key).map(Some)
    })
}

fn resolve(all: &Channels, address: &str) -> Option<Value> {
    let (pair, id) = address.strip_prefix("peer:")?.split_once(':')?;
    all.values()
        .find(|c| c.link.id == pair && c.link.online())?
        .contact(id)
}
pub(crate) fn sender_contact(home: &NoEndingHome, address: &str) -> Option<Value> {
    if !exists(home) {
        return None;
    }
    channels(home, false, |all| Ok(resolve(all, address)))
        .ok()
        .flatten()
}
pub(in crate::remote) fn label_inbox(home: &NoEndingHome, page: &mut Value) {
    let Some(items) = page["items"].as_array_mut() else {
        return;
    };
    if !items.iter().any(|m| {
        m["sender_session_id"]
            .as_str()
            .is_some_and(|s| s.starts_with("peer:"))
    }) || !exists(home)
    {
        return;
    }
    let _ = channels(home, false, |all| {
        for m in items {
            if !m["sender_session_id"]
                .as_str()
                .is_some_and(|s| s.starts_with("peer:"))
            {
                continue;
            }
            if let Some(c) = m["sender_session_id"]
                .as_str()
                .and_then(|s| resolve(all, s))
            {
                m["remote_contact"] = c;
            }
        }
        Ok(())
    });
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    #[serde(skip_serializing_if = "Option::is_none")]
    work: Option<linked_tasks::Update>,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Update>,
    grant: String,
    target: Option<String>,
    revision: String,
    agents: Option<BTreeSet<String>>,
    frame: Frame,
}

pub(in crate::remote) fn outbox(
    db: &Db,
    home: &NoEndingHome,
    grant: &str,
    target: Option<&str>,
    known: Option<&str>,
    requested: Option<(&str, Vec<TerminalSummary>, bool, &str)>,
) -> CliResult<Value> {
    let (cards, agents, entries) = directory::read(
        db,
        home,
        requested.as_ref().map(|(_, v, _, _)| v.as_slice()),
    )?;
    let revision = digest(&serde_json::to_string(&(grant, (&cards, &agents)))?);
    let changed = known != Some(&revision);
    // Opt in separately without changing legacy strict packets or invitation mail.
    let (exclusions, checks) = requested
        .as_ref()
        .map(|(_, _, enabled, checks)| (*enabled, *checks))
        .unwrap_or_default();
    let work_known = requested
        .as_ref()
        .and_then(|(h, _, _, _)| h.strip_prefix("w1:")?.split_once(':'));
    let details = if let Some((known_details, _, _, _)) = requested {
        let known_details = work_known.map_or(known_details, |(_, details)| details);
        let encoded = serde_json::to_string(&(&revision, &entries))?;
        let detail_revision = digest(&encoded);
        Some(Update {
            entries: (changed || known_details != detail_revision).then_some(entries),
            revision: detail_revision,
        })
    } else {
        None
    };
    let cards = if changed {
        cards
            .into_iter()
            .map(|card| Contact {
                card,
                generation: grant.into(),
            })
            .collect()
    } else {
        vec![]
    };
    channels_db(db, home, true, |all| {
        all.entry(grant.into())
            .or_insert_with(|| Channel {
                link: Link {
                    id: new_id(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .link
            .init_mail();
        let matched = all
            .get_mut(grant)
            .filter(|c| target == Some(&c.remote_grant));
        let (target, frame) = if let Some(c) = matched {
            // Withdraw queued messages from archived or hidden senders.
            for m in c
                .link
                .sent
                .iter_mut()
                .filter(|m| m.status == Status::Queued)
            {
                if card(db, &m.from)?.is_none() {
                    m.status = Status::Rejected;
                    m.body = None;
                }
            }
            (Some(c.remote_grant.clone()), c.link.sync_frame(db, cards)?)
        } else {
            (
                None,
                Frame::Sync {
                    epoch: all[grant].link.mail_epoch.clone(),
                    target_epoch: None,
                    cards,
                    letter: None,
                    receipts: vec![],
                    read_acks: vec![],
                },
            )
        };
        let work = match (work_known, target.as_ref(), all.get(grant)) {
            (Some((known, _)), Some(_), Some(c)) if c.link.online() => Some(linked_tasks::export(
                db, &c.link.id, known, exclusions, checks,
            )?),
            _ => None,
        };
        let mut packet = json!(Packet {
            work,
            details,
            grant: grant.into(),
            target,
            revision,
            agents: changed.then_some(agents),
            frame
        });
        // Let the base directory, receipts and letter arrive even when the
        // combined snapshot would exceed the HTTPS envelope limit.
        if packet.get("details").is_some()
            && (changed || packet["details"]["entries"].is_object())
            && serde_json::to_vec(&packet)?.len() + 128 > crate::remote::MAX_RESPONSE
        {
            packet.as_object_mut().unwrap().remove("details");
        }
        if packet.get("work").is_some()
            && serde_json::to_vec(&packet)?.len() + 128 > crate::remote::MAX_RESPONSE
        {
            packet.as_object_mut().unwrap().remove("work");
        }
        Ok(packet)
    })
}

fn accept(db: &Db, home: &NoEndingHome, device: &Device, packet: Packet) -> CliResult<bool> {
    let Packet {
        work,
        details,
        grant,
        target,
        revision,
        agents,
        frame,
    } = packet;
    let Frame::Sync {
        epoch,
        target_epoch,
        mut cards,
        letter,
        receipts,
        read_acks,
    } = frame
    else {
        return Err(invalid());
    };
    if !uuid(&grant)
        || !device.own
        || device.access != Access::Approved
        || revision.len() != 64
        || !revision.bytes().all(|b| b.is_ascii_hexdigit())
        || target.as_ref().is_some_and(|id| *id != device.id)
        || (target.is_none()
            && (work.is_some()
                || letter.is_some()
                || !receipts.is_empty()
                || !read_acks.is_empty()))
    {
        return Err(denied());
    }
    channels_db(db, home, true, |all| {
        let c = all.entry(device.id.clone()).or_default();
        if c.remote_grant != grant {
            // A replacement grant is a new address space. Never retarget a
            // pending letter, even if the new workspace has identical IDs.
            let local_epoch = std::mem::take(&mut c.link.mail_epoch);
            *c = Channel {
                remote_grant: grant.clone(),
                link: Link {
                    mail_epoch: local_epoch,
                    id: new_id(),
                    linked: true,
                    ..Default::default()
                },
                ..Default::default()
            };
        }
        c.link.name = device.name.clone();
        let directory_changed = agents.is_some();
        if let Some(ids) = agents {
            if cards.iter().any(|v| v.generation != grant) {
                return Err(invalid());
            }
            c.agents = ids;
            c.revision = revision;
        } else {
            if c.revision != revision || !cards.is_empty() {
                return Err(invalid());
            }
            cards = std::mem::take(&mut c.link.contacts).into_values().collect();
        }
        // Validate before applying any letter. A downgrade, replacement grant
        // or directory change cannot revive details from an older contact.
        if !c.agents.is_empty() {
            let mut seen = 0;
            for contact in &mut cards {
                if c.agents.contains(&contact.card.id) {
                    seen += 1;
                    contact.card.title = contact
                        .card
                        .project
                        .clone()
                        .unwrap_or_else(|| "智能体".into());
                }
            }
            if seen != c.agents.len() {
                return Err(invalid());
            }
        }
        match details {
            Some(Update {
                revision,
                entries: Some(entries),
            }) => {
                if entries
                    .iter()
                    .any(|(id, d)| !c.agents.contains(id) || !d.valid())
                    || revision != digest(&serde_json::to_string(&(&c.revision, &entries))?)
                {
                    return Err(invalid());
                }
                c.details = entries;
                c.detail_revision = revision;
            }
            Some(Update {
                revision,
                entries: None,
            }) if !revision.is_empty() && revision == c.detail_revision && !directory_changed => {}
            None => {
                c.details.clear();
                c.detail_revision.clear();
            }
            _ => return Err(invalid()),
        }
        let confirmed_mail = target_epoch.as_deref() == Some(c.link.mail_epoch.as_str())
            && c.link.remote_mail_epoch.as_deref() == Some(epoch.as_str());
        let changed = if let Some(work) = work.filter(|_| confirmed_mail) {
            linked_tasks::accept(db, &device.id, &c.link.id, &device.name, work)?
        } else {
            linked_tasks::invalidate(db, Some(&device.id))?;
            false
        };
        let last = c.link.last_seen;
        let fresh = c.link.apply_frame(
            db,
            Frame::Sync {
                epoch,
                target_epoch,
                cards,
                letter,
                receipts,
                read_acks,
            },
            Some(&device.id),
        )?;
        // Avoid rewriting the entire directory on every idle poll.
        if (0..9).contains(&(stamp() - last)) {
            c.link.last_seen = last;
        }
        // Older unread letters may become read well after the latest delivery.
        // Keep the per-session grant until it is replaced or revoked.
        Ok(fresh || changed)
    })
}

fn approved(inner: &Inner, epoch: u64, origin: &str) -> Option<Device> {
    if inner.epoch != epoch || !inner.active() {
        return None;
    }
    let net = &inner.tailscale.network;
    let owner = net.owner.as_ref()?;
    let node = net.site(origin)?;
    if node.key == owner.key || node.user != owner.user {
        return None;
    }
    inner
        .auth
        .as_ref()?
        .current(owner, node)
        .filter(|d| d.own && d.access == Access::Approved)
}
async fn pull(remote: RemoteState, app: AppHandle, epoch: u64, origin: String) -> Option<()> {
    let (net, device) = {
        let inner = remote.lock().ok()?;
        (inner.tailscale.clone(), approved(&inner, epoch, &origin)?)
    };
    let grant = device.id.clone();
    let home = remote.home.clone();
    let db = app.state::<AppState>().db.clone();
    let (path, details, checks) = tokio::task::spawn_blocking(move || {
        channels_db(&db, &home, false, |all| {
            let mut path = format!("/personal-mail?target={grant}");
            if let Some(c) = all.get(&grant) {
                path.push_str(&format!("&known={}", c.revision))
            }
            let details = all
                .get(&grant)
                .map(|c| c.detail_revision.as_str())
                .unwrap_or_default();
            let revision:String=db.read().query_row("SELECT revision FROM task_peer_cache WHERE grant_id=? AND unixepoch()-seen BETWEEN 0 AND 15",[&grant],|r|r.get(0)).optional()?.unwrap_or_default();
            let checks = linked_tasks::stop_checks(&db, &grant)?;
            Ok((path, format!("{CONTACTS_PREFIX}w1:auto.subject.append.{revision}:{details}"), checks))
        })
    })
    .await
    .ok()?
    .ok()?;
    let req = client::request(&net, &origin, &path, None)
        .ok()?
        .header(CONTACTS_HEADER, details)
        .header(EXCLUSIONS_HEADER, "1");
    let req = if checks.is_empty() {
        req
    } else {
        req.header(STOP_CHECK_HEADER, checks)
    };
    let mut reply = client::envelope(req.send().await.ok()?).await.ok()?;
    let db = app.state::<AppState>().db.clone();
    let arrived = tokio::task::spawn_blocking(move || -> CliResult<bool> {
        let inner = remote.lock()?;
        if approved(&inner, epoch, &origin).is_none_or(|d| d.id != device.id) {
            return Err(denied());
        }
        if reply["ok"] != true {
            if matches!(
                reply["error"]["code"].as_str(),
                Some("unauthorized" | "forbidden" | "device_mismatch")
            ) && exists(&remote.home)
            {
                linked_tasks::invalidate(&db, Some(&device.id))?;
                suspend(&remote.home, &device.id)?;
            }
            return Err(denied());
        }
        accept(
            &db,
            &remote.home,
            &device,
            serde_json::from_value(reply["data"].take())?,
        )
    })
    .await
    .ok()?
    .ok()?;
    if arrived {
        use tauri::Emitter;
        let _ = app.emit("tasks-changed", ());
        crate::commands::notify_mailbox_changed(&app)
    }
    Some(())
}

pub(in crate::remote) async fn poll(remote: RemoteState, app: AppHandle, epoch: u64) {
    let mut jobs = tokio::task::JoinSet::new();
    use tokio::time::Instant;
    let mut busy = BTreeMap::new();
    loop {
        tokio::time::sleep(Duration::from_secs(4)).await;
        while let Some(result) = jobs.try_join_next() {
            if let Ok((origin, ok)) = result {
                if ok {
                    busy.remove(&origin);
                } else {
                    busy.insert(origin, Instant::now() + Duration::from_secs(20));
                }
            }
        }
        busy.retain(|_, until| *until > Instant::now());
        let origins = {
            let Ok(inner) = remote.lock() else { return };
            if inner.epoch != epoch {
                return;
            }
            inner
                .tailscale
                .network
                .candidates()
                .into_iter()
                .filter(|o| approved(&inner, epoch, o).is_some())
                .collect::<Vec<_>>()
        };
        for origin in origins {
            if busy.contains_key(&origin) {
                continue;
            }
            busy.insert(origin.clone(), Instant::now() + Duration::from_secs(30));
            let r = remote.clone();
            let a = app.clone();
            jobs.spawn(async move {
                let ok = pull(r, a, epoch, origin.clone()).await.is_some();
                (origin, ok)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    mod contacts;
    mod work;
    struct Site {
        db: Db,
        home: NoEndingHome,
        session: String,
        device: Device,
        _dir: tempfile::TempDir,
    }
    impl Site {
        fn new(name: &str) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let home = NoEndingHome::new(
                tmp.path()
                    .canonicalize()
                    .unwrap()
                    .join("test")
                    .to_str()
                    .unwrap(),
                None,
            )
            .unwrap();
            home.ensure_dirs().unwrap();
            let db = Db::open(&home.db_path).unwrap();
            let session = new_id();
            db.write().execute("INSERT INTO sessions(id,title,agent_tool,root_native_session_id,source_kind,source_path) VALUES(?,?,'codex',?,'test','/not-visible')",[&session,name,&session]).unwrap();
            let device = Device {
                id: new_id(),
                name: name.into(),
                account: "me".into(),
                own: true,
                access: Access::Approved,
                created_at: now(),
            };
            Self {
                db,
                home,
                session,
                device,
                _dir: tmp,
            }
        }
        fn pull(&self, other: &Self) -> bool {
            let known = channels(&self.home, false, |all| {
                Ok(all.get(&self.device.id).map(|c| c.revision.clone()))
            })
            .unwrap();
            let raw = outbox(
                &other.db,
                &other.home,
                &other.device.id,
                Some(&self.device.id),
                known.as_deref(),
                None,
            )
            .unwrap();
            assert!(!raw.to_string().contains("/not-visible"));
            accept(
                &self.db,
                &self.home,
                &self.device,
                serde_json::from_value(raw).unwrap(),
            )
            .unwrap()
        }
        fn routes(&self) -> Value {
            super::super::routes(&self.db, &self.home, &self.session).unwrap()
        }
        fn send(&self, address: &str, notification: bool) -> CliResult<Value> {
            super::super::enqueue(
                &self.db,
                &self.home,
                &self.session,
                address,
                "test",
                Outgoing::Instruction {
                    reply_required: !notification,
                },
            )
        }
        fn read(&self) -> Value {
            let page = self
                .db
                .mailbox_list_latest(&self.session, "all", None, 10)
                .unwrap();
            crate::mailbox::read_with_context(
                &self.db,
                &self.home,
                &self.session,
                &page.items[0].id,
            )
            .unwrap()
        }
    }
    #[test]
    fn mutual_delivery_deduplicates_and_replies_to_the_exact_remote_address() {
        let a = Site::new("alpha");
        let b = Site::new("beta");
        a.pull(&b);
        b.pull(&a);
        let address = a.routes()["contacts"][0]["address"]
            .as_str()
            .unwrap()
            .to_owned();
        let sent = a.send(&address, false).unwrap();
        assert!(b.pull(&a));
        assert!(!b.pull(&a));
        assert_eq!(b.db.mailbox_unread(&b.session).unwrap(), 1);
        let msg = b.read();
        assert_eq!(msg["sender_authority"]["kind"], "remote_session");
        assert!(msg["sender_authority"].get("current_positions").is_none());
        assert_eq!(msg["sender_authority"]["remote_session_id"], a.session);
        assert_eq!(msg["remote_contact"]["title"], "alpha");
        assert_eq!(
            msg["sender_session_id"],
            b.routes()["contacts"][0]["address"]
        );
        let reply = msg["sender_session_id"].as_str().unwrap();
        assert!(msg["read_at"].is_string());
        assert_eq!(b.db.mailbox_unread(&b.session).unwrap(), 0);
        let by_id = || {
            crate::mailbox::reply_as(
                &b.db,
                &b.home,
                &b.session,
                crate::mailbox::Reply {
                    reply_required: true,
                    feedback: None,
                    reply_to: msg["id"].as_str().unwrap().into(),
                    message: "reply".into(),
                },
                Some("peer-reply-once"),
                || panic!("a peer reply must not wake a local session"),
            )
            .unwrap()
        };
        let receipt = by_id();
        assert_eq!(receipt["session"], reply);
        assert_eq!(by_id(), receipt);
        assert_eq!(b.routes()["sent"].as_array().unwrap().len(), 1);
        assert!(a.pull(&b));
        assert!(!a.pull(&b));
        assert_eq!(a.db.mailbox_unread(&a.session).unwrap(), 1);
        assert_eq!(a.read()["body"], "reply");
        assert_eq!(a.read()["reply_to"], sent["message_id"]);
        assert_ne!(a.read()["id"], sent["message_id"]);
        assert_eq!(a.read()["sender_session_id"], address);
        assert_eq!(a.routes()["sent"][0]["message_id"], sent["message_id"]);
        assert_eq!(a.routes()["sent"][0]["status"], "read");
        b.pull(&a);
        assert!(b.read()["replied"].as_bool().unwrap());
        let follow = a.read();
        assert_eq!(follow["reply_required"], true);
        crate::mailbox::reply_as(
            &a.db,
            &a.home,
            &a.session,
            crate::mailbox::Reply {
                feedback: None,
                reply_to: follow["id"].as_str().unwrap().into(),
                message: "answer".into(),
                reply_required: false,
            },
            Some("follow-answer"),
            || panic!("remote"),
        )
        .unwrap();
        assert!(b.pull(&a));
        let answer = b.read();
        assert_eq!(answer["reply_to"], receipt["message_id"]);
        assert_eq!(answer["reply_required"], false);
        a.pull(&b);
        assert_eq!(a.read()["replied"], true);
        a.send(&address, true).unwrap();
        assert!(b.pull(&a));
        assert_eq!(b.read()["reply_required"], false);
        assert!(!a.home.remote_dir.join("peers.json").is_file());
    }
    #[test]
    fn personal_wake_requires_a_new_unread_local_receipt_and_current_grant() {
        use crate::terminal::notifications::allows_cold_wake;
        let a = Site::new("alpha");
        let b = Site::new("beta");
        a.pull(&b);
        b.pull(&a);
        let address = a.routes()["contacts"][0]["address"]
            .as_str()
            .unwrap()
            .to_owned();
        let sent = a.send(&address, false).unwrap();
        assert!(b.pull(&a));
        assert!(!b.pull(&a));
        let latest = || {
            b.db.mailbox_list_latest(&b.session, "all", None, 1)
                .unwrap()
                .items[0]
                .id
                .clone()
        };
        let id = latest();
        let wake = |id: &String| {
            allows_cold_wake(&b.db, Some(&b.home), &b.session, std::slice::from_ref(id))
        };
        assert!(wake(&id));
        assert!(!super::super::can_wake(&b.db, &b.home, &a.session, &id));
        assert!(!super::super::can_wake(
            &b.db,
            &b.home,
            &b.session,
            sent["message_id"].as_str().unwrap()
        ));
        // A pre-upgrade receipt must not be re-enabled by a fresh delivery.
        channels(&b.home, true, |all| {
            all.get_mut(&b.device.id)
                .unwrap()
                .link
                .received
                .last_mut()
                .unwrap()
                .wake = false;
            Ok(())
        })
        .unwrap();
        a.pull(&b);
        a.send(&address, true).unwrap();
        assert!(b.pull(&a));
        let next = latest();
        assert_ne!(id, next);
        assert!(!wake(&id));
        assert!(wake(&next));
        assert_eq!(b.read()["id"], next);
        assert!(!wake(&next));
        a.pull(&b);
        a.send(&address, false).unwrap();
        assert!(b.pull(&a));
        let last = latest();
        assert!(wake(&last));
        pause(&b.home);
        assert!(!wake(&last));
        assert!(!b.pull(&a));
        assert!(wake(&last));
        let mut blocked = b.device.clone();
        blocked.access = Access::Blocked;
        prune(&b.home, &[blocked]).unwrap();
        assert!(!wake(&last));
    }

    #[test]
    fn transient_denial_disables_route_without_reusing_mail_sequence() {
        let a = Site::new("alpha");
        let b = Site::new("beta");
        a.pull(&b);
        b.pull(&a);
        let address = a.routes()["contacts"][0]["address"]
            .as_str()
            .unwrap()
            .to_owned();
        a.send(&address, false).unwrap();
        assert!(b.pull(&a));
        a.pull(&b);
        suspend(&a.home, &a.device.id).unwrap();
        assert!(a.routes()["contacts"].as_array().unwrap().is_empty());
        assert!(a.send(&address, false).is_err());
        a.pull(&b);
        a.send(&address, false).unwrap();
        assert!(b.pull(&a));
        assert!(!b.pull(&a));
        assert_eq!(b.db.mailbox_unread(&b.session).unwrap(), 2);
    }

    #[test]
    fn grant_change_discards_old_routes_and_pending_letters_even_for_an_unchanged_directory() {
        let a = Site::new("alpha");
        let mut b = Site::new("beta");
        a.pull(&b);
        b.pull(&a);
        let old = a.routes()["contacts"][0]["address"]
            .as_str()
            .unwrap()
            .to_owned();
        a.send(&old, false).unwrap();
        let delayed = outbox(&a.db, &a.home, &a.device.id, Some(&b.device.id), None, None).unwrap();
        b.device.id = new_id();
        assert!(accept(
            &b.db,
            &b.home,
            &b.device,
            serde_json::from_value(delayed).unwrap()
        )
        .is_err());
        assert!(!b.pull(&a));
        a.pull(&b);
        assert_ne!(a.routes()["contacts"][0]["address"], old);
        assert!(a.send(&old, false).is_err());
        assert!(!b.pull(&a));
        assert_eq!(b.db.mailbox_unread(&b.session).unwrap(), 0);
        prune(&a.home, &[]).unwrap();
        assert_eq!(a.routes()["contacts"], json!([]));
    }
}
