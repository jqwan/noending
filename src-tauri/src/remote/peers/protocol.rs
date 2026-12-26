//! One authenticated POST carries both directions. A joining desktop wraps a
//! fresh pair key for a single invitation; the inviter discards the invitation
//! on the first valid request. Retransmissions then use the stored pair key.
//! No network field can select a local caller, wake policy or user credential.
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use chacha20poly1305::{
    aead::{Aead, OsRng, Payload},
    KeyInit, XChaCha20Poly1305,
};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

pub(super) fn secret() -> Key {
    XChaCha20Poly1305::generate_key(&mut OsRng).into()
}
fn pair_id(inv: &Invitation, key: &Key) -> String {
    let digest = Sha256::new()
        .chain_update(inv.secret)
        .chain_update(key)
        .finalize();
    uuid::Uuid::from_slice(&digest[..16]).unwrap().to_string()
}
pub(super) fn verification(l: &Link) -> String {
    let digest = Sha256::new()
        .chain_update(b"noending:mailbox:verify:v1")
        .chain_update(l.key)
        .chain_update(&l.id)
        .finalize();
    format!(
        "{:06}",
        u32::from_be_bytes(digest[..4].try_into().unwrap()) % 1_000_000
    )
}
pub(super) fn code(inv: &Invitation) -> String {
    format!(
        "NE1.{}",
        B64.encode(serde_json::to_vec(inv).expect("plain invitation"))
    )
}

// Random 192-bit XChaCha nonce. Bind direction, pair and request round to
// every envelope so a response cannot be accepted as a request or vice versa.
fn seal<T: Serialize>(key: &Key, aad: &str, data: &T) -> CliResult<String> {
    let random = secret();
    let (nonce, _) = random.split_at(24);
    let bytes = serde_json::to_vec(data)?;
    let encrypted = XChaCha20Poly1305::new(key.into())
        .encrypt(
            nonce.into(),
            Payload {
                msg: &bytes,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| invalid())?;
    Ok(B64.encode([nonce, &encrypted].concat()))
}
fn open<T: DeserializeOwned>(key: &Key, aad: &str, token: &str) -> CliResult<T> {
    let bytes = B64.decode(token).map_err(|_| denied())?;
    if bytes.len() < 40 {
        return Err(denied());
    }
    let (nonce, body) = bytes.split_at(24);
    let plain = XChaCha20Poly1305::new(key.into())
        .decrypt(
            nonce.into(),
            Payload {
                msg: body,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| denied())?;
    serde_json::from_slice(&plain).map_err(|_| invalid())
}
pub(super) fn join(code: &str, name: String) -> CliResult<Link> {
    if !name_ok(&name) || code.len() > 2048 {
        return Err(invalid());
    }
    let raw = B64
        .decode(code.trim().strip_prefix("NE1.").ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    let inv: Invitation = serde_json::from_slice(&raw).map_err(|_| invalid())?;
    if !super::super::tailscale::valid_dns(&inv.host)
        || !name_ok(&inv.name)
        || inv.until <= stamp()
        || inv.until > stamp() + TTL + 30
    {
        return Err(invalid());
    }
    let key = secret();
    let id = pair_id(&inv, &key);
    let bootstrap = seal(&inv.secret, &format!("invite:{id}"), &key)?;
    Ok(Link {
        id,
        key,
        host: Some(inv.host),
        local: name,
        name: inv.name,
        until: inv.until,
        bootstrap: Some(bootstrap),
        ..Link::default()
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Letter {
    reply_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    feedback: Option<crate::mailbox::Feedback>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review_through: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
    id: String,
    seq: u64,
    from: String,
    to: String,
    generation: String,
    body: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    id: String,
    seq: u64,
    status: Status,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Frame {
    Pair {
        from: String,
        to: String,
        accepted: bool,
    },
    Sync {
        epoch: String,
        target_epoch: Option<String>,
        cards: Vec<Contact>,
        letter: Option<Letter>,
        receipts: Vec<Receipt>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        read_acks: Vec<u64>,
    },
    Disconnect,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    round: u64,
    bootstrap: Option<String>,
    content: String,
}

impl Link {
    fn send_frame(&mut self, db: &Db) -> CliResult<Frame> {
        if !self.linked {
            return Ok(Frame::Pair {
                from: self.local.clone(),
                to: self.name.clone(),
                accepted: self.approved,
            });
        }
        let mut cards = vec![];
        for id in self.shared.keys().cloned().collect::<Vec<_>>() {
            if let Some(card) = card(db, &id)? {
                cards.push(Contact {
                    card,
                    generation: self.shared[&id].generation.clone(),
                });
            } else {
                self.unshare(&id)
            }
        }
        self.sync_frame(db, cards)
    }
    pub(super) fn sync_frame(&mut self, _db: &Db, cards: Vec<Contact>) -> CliResult<Frame> {
        self.init_mail();
        // Stop-and-wait per direction. A newer letter is never sent until the
        // previous one has a durable receipt or its local grant was withdrawn.
        let letter = self
            .sent
            .iter()
            .find(|m| m.status == Status::Queued)
            .map(|m| Letter {
                reply_required: m.reply_required,
                reply_to: m.reply_to.clone(),
                feedback: m.feedback,
                review_through: m.review_through.clone(),
                id: m.id.clone(),
                seq: m.seq,
                from: m.from.clone(),
                to: m.to.clone(),
                generation: m.generation.clone(),
                body: m.body.clone().unwrap_or_default(),
            });
        let mut receipts = vec![];
        for r in self.received.iter_mut().rev() {
            if receipts.len() == HISTORY {
                break;
            }
            if r.seq != self.through && !r.pending_read {
                continue;
            }
            if r.pending_read
                && !self
                    .shared
                    .get(&r.to)
                    .is_some_and(|g| g.generation == r.generation)
            {
                r.pending_read = false;
            }
            if r.status == Status::Read && !r.pending_read {
                continue;
            }
            // The local read transaction queued this transition. A dropped
            // frame must not lose it, even if the letter has since been removed.
            if r.status == Status::Delivered && r.pending_read {
                r.status = Status::Read;
            }
            receipts.push(Receipt {
                id: r.remote_id.clone(),
                seq: r.seq,
                status: r.status,
            });
        }
        Ok(Frame::Sync {
            epoch: self.mail_epoch.clone(),
            target_epoch: self.remote_mail_epoch.clone(),
            cards,
            letter,
            receipts,
            read_acks: self.read_acks.clone(),
        })
    }

    fn receive(&mut self, db: &Db, frame: Frame) -> CliResult<bool> {
        self.apply_frame(db, frame, None)
    }

    pub(super) fn apply_frame(
        &mut self,
        db: &Db,
        frame: Frame,
        personal_grant: Option<&str>,
    ) -> CliResult<bool> {
        let mut inserted = false;
        match frame {
            Frame::Pair { from, to, accepted }
                if !self.linked && self.name == from && self.local == to =>
            {
                self.linked = self.host.is_none() && self.approved && accepted;
            }
            Frame::Sync {
                epoch,
                target_epoch,
                cards,
                mut letter,
                mut receipts,
                mut read_acks,
            } if self.linked || (self.host.is_some() && self.approved) => {
                self.init_mail();
                self.namespace = if personal_grant.is_some() {
                    "personal-mail"
                } else {
                    "peers"
                }
                .into();
                if !uuid(&epoch) || target_epoch.as_deref().is_some_and(|v| !uuid(v)) {
                    return Err(invalid());
                }
                // A stale response must not roll the receiver back to an old
                // delivery space. Directory/grant sync cannot confer mail access.
                let confirmed = target_epoch.as_deref() == Some(&self.mail_epoch);
                if target_epoch.is_some() && !confirmed {
                    letter = None;
                    receipts.clear();
                } else if self.remote_mail_epoch.as_deref() != Some(&epoch) {
                    if storage::retired(db, self, &epoch)? {
                        return Err(denied());
                    }
                    for sent in &mut self.sent {
                        if sent.status == Status::Queued {
                            sent.status = Status::Rejected;
                            sent.body = None;
                        }
                    }
                    self.received.clear();
                    self.loaded.received.clear();
                    self.read_acks.clear();
                    self.through = 0;
                    self.remote_mail_epoch = Some(epoch.clone());
                }
                if !confirmed {
                    read_acks.clear();
                    letter = None;
                    receipts.clear();
                }
                if (personal_grant.is_none() && cards.len() > MAX_CARDS)
                    || receipts.len() > HISTORY
                    || read_acks.len() > HISTORY
                    || read_acks.contains(&0)
                {
                    return Err(invalid());
                }
                let mut contacts = BTreeMap::new();
                for c in cards {
                    if !uuid(&c.card.id)
                        || !uuid(&c.generation)
                        || c.card.title.chars().count() > 160
                        || c.card
                            .project
                            .as_ref()
                            .is_some_and(|p| p.chars().count() > 100)
                        || contacts.insert(c.card.id.clone(), c).is_some()
                    {
                        return Err(invalid());
                    }
                }
                self.linked = true;
                self.contacts = contacts;
                if confirmed && self.remote_mail_epoch.as_ref() == Some(&epoch) {
                    for r in &mut self.received {
                        if r.status == Status::Read && read_acks.contains(&r.seq) {
                            r.pending_read = false
                        }
                    }
                    self.read_acks.clear();
                }
                for r in receipts {
                    if !uuid(&r.id)
                        || r.seq == 0
                        || r.seq > i64::MAX as u64
                        || r.status == Status::Queued
                    {
                        return Err(invalid());
                    }
                    if !self.sent.iter().any(|s| s.seq == r.seq || s.id == r.id) {
                        if let Some(m) = storage::sent(db, self, Some(&r.id), Some(r.seq))? {
                            self.loaded.sent.insert(m.seq, m.status);
                            self.sent.push(m);
                        }
                    }
                    if let Some(m) = self
                        .sent
                        .iter_mut()
                        .find(|s| s.seq == r.seq || s.id == r.id)
                    {
                        if m.id != r.id || m.seq != r.seq {
                            return Err(CliError::new("request_conflict", "互联回执与原信不一致"));
                        }
                        if m.target_epoch != epoch {
                            continue;
                        }
                        if r.status == Status::Read && m.status != Status::Rejected {
                            self.read_acks.push(r.seq);
                        }
                        if m.status == Status::Queued
                            || (m.status == Status::Delivered && r.status == Status::Read)
                        {
                            m.status = r.status;
                            m.body = None;
                        }
                    }
                }
                for msg in self.sent.iter_mut().filter(|s| s.status == Status::Queued) {
                    if !self
                        .contacts
                        .get(&msg.to)
                        .is_some_and(|c| c.generation == msg.generation)
                    {
                        msg.status = Status::Rejected;
                        msg.body = None;
                    }
                }
                if let Some(m) = letter {
                    if !uuid(&m.id)
                        || !uuid(&m.from)
                        || !uuid(&m.to)
                        || !uuid(&m.generation)
                        || !body_ok(&m.body)
                        || m.seq == 0
                        || m.seq > i64::MAX as u64
                        || m.reply_to.as_deref().is_some_and(|id| !uuid(id))
                    {
                        return Err(invalid());
                    }
                    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&m)?));
                    if let Some(old) = storage::replay_digest(db, self, &m.id, m.seq)? {
                        if old != digest {
                            return Err(CliError::new(
                                "request_conflict",
                                "互联投递标识与原信不一致",
                            ));
                        }
                    } else if m.seq > self.through {
                        let mut receipt = Received {
                            id: None,
                            remote_id: m.id.clone(),
                            fingerprint: digest,
                            seq: m.seq,
                            to: m.to.clone(),
                            status: Status::Rejected,
                            generation: m.generation.clone(),
                            wake: false,
                            pending_read: false,
                        };
                        // Only the receiving workspace can confer this grant.
                        // A paired mailbox still uses its explicit per-session setting.
                        let personal = personal_grant.map(|id| Share {
                            generation: id.to_owned(),
                            wake: true,
                        });
                        let work_reply = if let Some(id) =
                            m.reply_to.as_deref().filter(|_| personal_grant.is_some())
                        {
                            crate::workspace::linked_tasks::reply_route(
                                &db.read(),
                                &self.id,
                                id,
                                &self.address(&m.from),
                                &m.to,
                            )?
                        } else {
                            false
                        };
                        let valid_reply = match &m.reply_to {
                            Some(id) if !work_reply => {
                                let valid = |sent: &Sent| {
                                    sent.feedback.is_none()
                                        && sent.target_epoch == epoch
                                        && sent.from == m.to
                                        && sent.to == m.from
                                        && sent.status != Status::Rejected
                                };
                                match self.sent.iter().find(|sent| sent.id == *id) {
                                    Some(sent) => valid(sent),
                                    None => storage::sent(db, self, Some(id), None)?
                                        .as_ref()
                                        .is_some_and(valid),
                                }
                            }
                            _ => true,
                        };
                        if let Some(grant) = personal
                            .as_ref()
                            .or_else(|| self.shared.get(&m.to))
                            .filter(|g| {
                                g.generation == m.generation
                                    && (m.feedback.is_none() || work_reply)
                                    && self.contacts.contains_key(&m.from)
                                    && valid_reply
                            })
                        {
                            let wake = grant.wake;
                            if let Some((id, fresh)) = db.accept_peer_mail_epoch(
                                &self.id,
                                &m.id,
                                m.seq,
                                &m.to,
                                &self.address(&m.from),
                                &m.body,
                                m.reply_required,
                                m.reply_to.as_deref(),
                                m.feedback,
                                m.review_through.as_deref(),
                                &epoch,
                                |tx, id| storage::accept(tx, self, &receipt, id, wake),
                            )? {
                                receipt.id = Some(id);
                                inserted = fresh;
                                receipt.status = Status::Delivered;
                                receipt.wake = wake;
                                self.loaded
                                    .received
                                    .insert(receipt.seq, (receipt.status, wake, false));
                                if let Some(share) = personal {
                                    self.shared.insert(m.to.clone(), share);
                                }
                            }
                        }
                        self.through = m.seq;
                        self.received.push(receipt);
                    } else {
                        // A sequence gap with no durable receipt cannot authenticate a retry.
                        return Err(invalid());
                    }
                }
            }
            _ => return Err(denied()),
        }
        self.last_seen = stamp();
        self.bootstrap = None;
        Ok(inserted)
    }
}

pub(super) struct Outbound {
    pub host: String,
    pub body: Vec<u8>,
    pub(super) id: String,
    round: u64,
}
fn outgoing(
    host: &str,
    id: &str,
    key: &Key,
    round: u64,
    bootstrap: Option<String>,
    frame: Frame,
) -> CliResult<Outbound> {
    let content = seal(key, &format!("request:{id}:{round}"), &frame)?;
    let body = serde_json::to_vec(&Request {
        id: id.to_owned(),
        round,
        bootstrap,
        content,
    })?;
    Ok(Outbound {
        host: host.to_owned(),
        id: id.to_owned(),
        round,
        body,
    })
}
pub(super) fn prepare(
    db: &Db,
    home: &NoEndingHome,
    ready: impl Fn(&str) -> bool,
) -> CliResult<Vec<Outbound>> {
    store_db(db, home, true, |s| {
        let mut work = vec![];
        for l in s
            .links
            .iter_mut()
            .filter(|l| l.host.is_some() && ready(&l.id))
        {
            let frame = l.send_frame(db)?;
            l.round = l.round.checked_add(1).ok_or_else(invalid)?;
            work.push(outgoing(
                l.host.as_ref().unwrap(),
                &l.id,
                &l.key,
                l.round,
                l.bootstrap.clone(),
                frame,
            )?);
        }
        for r in s.revoked.iter_mut().filter(|r| ready(&r.id)) {
            if let Some(host) = &r.host {
                r.round = r.round.checked_add(1).ok_or_else(invalid)?;
                work.push(outgoing(
                    host,
                    &r.id,
                    &r.key,
                    r.round,
                    None,
                    Frame::Disconnect,
                )?);
            }
        }
        Ok(work)
    })
}

pub(super) fn finish(
    db: &Db,
    home: &NoEndingHome,
    work: &Outbound,
    response: &[u8],
) -> CliResult<bool> {
    let token = std::str::from_utf8(response).map_err(|_| invalid())?;
    let aad = format!("response:{}:{}", work.id, work.round);
    store_db(db, home, true, |s| {
        if let Some(r) = s
            .revoked
            .iter()
            .find(|r| r.id == work.id && r.round == work.round)
        {
            if matches!(open::<Frame>(&r.key, &aad, token)?, Frame::Disconnect) {
                s.revoked.retain(|r| r.id != work.id);
            }
            return Ok(false);
        }
        let i = s
            .links
            .iter()
            .position(|l| l.id == work.id && l.host.is_some() && l.round == work.round)
            .ok_or_else(denied)?;
        let frame = open(&s.links[i].key, &aad, token)?;
        if matches!(frame, Frame::Disconnect) {
            s.links.remove(i);
            return Ok(false);
        }
        s.links[i].receive(db, frame)
    })
}

pub(super) fn incoming(
    db: &Db,
    home: &NoEndingHome,
    host: &str,
    bytes: &[u8],
) -> CliResult<(String, bool)> {
    let req: Request = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if !uuid(&req.id) || req.round == 0 {
        return Err(invalid());
    }
    let aad = format!("request:{}:{}", req.id, req.round);
    let reply = format!("response:{}:{}", req.id, req.round);
    store_db(db, home, true, |s| {
        if let Some(r) = s
            .revoked
            .iter()
            .find(|r| r.id == req.id && r.host.is_none())
        {
            let _: Frame = open(&r.key, &aad, &req.content)?;
            return Ok((seal(&r.key, &reply, &Frame::Disconnect)?, false));
        }
        let index = s
            .links
            .iter()
            .position(|l| l.id == req.id && l.host.is_none());
        let (i, frame) = if let Some(i) = index {
            let link = &s.links[i];
            if req.round <= link.round {
                return Err(denied());
            }
            (i, open(&link.key, &aad, &req.content)?)
        } else {
            let inv = s
                .invitation
                .take()
                .filter(|v| v.host == host && s.links.len() < MAX_LINKS)
                .ok_or_else(denied)?;
            let key: Key = open(
                &inv.secret,
                &format!("invite:{}", req.id),
                req.bootstrap.as_deref().ok_or_else(denied)?,
            )?;
            if pair_id(&inv, &key) != req.id {
                return Err(denied());
            }
            let frame = open(&key, &aad, &req.content)?;
            let Frame::Pair { from, to, .. } = &frame else {
                return Err(denied());
            };
            if !name_ok(from) || *to != inv.name {
                return Err(denied());
            }
            s.links.push(Link {
                id: req.id.clone(),
                key,
                local: inv.name,
                name: from.clone(),
                until: inv.until,
                ..Link::default()
            });
            (s.links.len() - 1, frame)
        };
        if matches!(frame, Frame::Disconnect) {
            let response = seal(&s.links[i].key, &reply, &Frame::Disconnect)?;
            s.retire(i);
            return Ok((response, false));
        }
        let l = &mut s.links[i];
        // A lost reply to the final approval must not strand the joiner.
        let arrived = if l.linked
            && matches!(&frame,Frame::Pair{from,to,accepted:true} if *from==l.name && *to==l.local)
        {
            false
        } else {
            l.receive(db, frame)?
        };
        l.round = req.round;
        let response = l.send_frame(db)?;
        Ok((seal(&l.key, &reply, &response)?, arrived))
    })
}
