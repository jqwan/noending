mod live;
use super::*;
use protocol::{finish, incoming, prepare};

const HOST: &str = "laptop.example.ts.net";
struct Site {
    db: Db,
    home: NoEndingHome,
    id: String,
    _tmp: tempfile::TempDir,
}
impl Site {
    fn new(title: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(
            tmp.path()
                .canonicalize()
                .unwrap()
                .join("space")
                .to_str()
                .unwrap(),
            None,
        )
        .unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let id = new_id();
        db.write().execute("INSERT INTO sessions(id,title,agent_tool,root_native_session_id,source_kind,source_path) VALUES(?,?,'codex',?,'test','/must/not/leak')", [&id,title,&id]).unwrap();
        Self {
            db,
            home,
            id,
            _tmp: tmp,
        }
    }
    fn edit(&self, body: Value) -> Value {
        edit(
            &self.db,
            &self.home,
            true,
            Some(&format!("https://{HOST}")),
            serde_json::from_value(body).unwrap(),
        )
        .unwrap()
    }
    fn state(&self) -> Value {
        store(&self.home, false, |s| s.view(&self.db, true)).unwrap()
    }
    fn routes(&self) -> Value {
        routes(&self.db, &self.home, &self.id).unwrap()
    }
    fn status(&self) -> Value {
        self.routes()["sent"][0]["status"].clone()
    }
    fn issue(&self) -> String {
        self.edit(json!({"type":"invite","name":"A"}))["invitation"]["code"]
            .as_str()
            .unwrap()
            .to_string()
    }
    fn join(&self, code: &str) -> Value {
        edit(
            &self.db,
            &self.home,
            true,
            None,
            Edit::Join {
                name: "B".into(),
                code: code.into(),
            },
        )
        .unwrap()
    }
    fn allow(&self, id: &str, wake: bool) {
        self.edit(json!({"type":"share","id":id,"session":self.id,"wake":wake}));
    }
    fn outbound(&self) -> protocol::Outbound {
        prepare(&self.db, &self.home, |_| true).unwrap().remove(0)
    }
    fn exchange(&self, a: &Site) {
        let job = self.outbound();
        let (response, _) = incoming(&a.db, &a.home, HOST, &job.body).unwrap();
        finish(&self.db, &self.home, &job, response.as_bytes()).unwrap();
    }
    fn send(&self, text: &str, notification: bool) -> Value {
        let routes = self.routes();
        let to = routes["contacts"][0]["address"].as_str().unwrap();
        enqueue(
            &self.db,
            &self.home,
            &self.id,
            to,
            text,
            Outgoing::Instruction {
                reply_required: !notification,
            },
        )
        .unwrap()
    }
    fn inbox(&self) -> Vec<crate::storage::mailbox::MailboxMessage> {
        self.db
            .mailbox_list(&self.id, "all", None, 50)
            .unwrap()
            .items
    }
}
fn paired() -> (Site, Site, String) {
    let a = Site::new("alpha");
    let b = Site::new("beta");
    let pending = b.join(&a.issue());
    let id = pending["pending"]["id"].as_str().unwrap().to_string();
    b.exchange(&a);
    assert_eq!(
        a.state()["pending"]["verification"],
        pending["pending"]["verification"]
    );
    a.edit(json!({"type":"decide","id":id,"accept":true}));
    b.exchange(&a);
    assert_eq!(a.state()["links"], json!([]));
    assert_eq!(b.state()["links"], json!([]));
    b.edit(json!({"type":"decide","id":id,"accept":true}));
    // Lose the last approval response; the pending client retries its proof.
    let job = b.outbound();
    incoming(&a.db, &a.home, HOST, &job.body).unwrap();
    b.exchange(&a);
    assert_eq!(a.state()["links"][0]["name"], "B");
    assert_eq!(b.state()["links"][0]["name"], "A");
    a.allow(&id, false);
    b.exchange(&a);
    assert_eq!(b.routes()["contacts"], json!([]));
    b.allow(&id, false);
    b.exchange(&a);
    (a, b, id)
}

#[test]
fn pair_only_once_and_never_accept_another_origin_or_modified_request() {
    let a = Site::new("alpha");
    let b = Site::new("beta");
    let other = Site::new("C");
    let code = a.issue();
    let pending = b.join(&code);
    let job = b.outbound();
    assert!(incoming(&a.db, &a.home, "other.example.ts.net", &job.body).is_err());
    let mut altered: Value = serde_json::from_slice(&job.body).unwrap();
    altered["round"] = json!(2);
    assert!(incoming(&a.db, &a.home, HOST, &serde_json::to_vec(&altered).unwrap()).is_err());
    let (response, _) = incoming(&a.db, &a.home, HOST, &job.body).unwrap();
    assert!(a.state()["invitation"].is_null());
    assert!(incoming(&a.db, &a.home, HOST, &job.body).is_err());
    other.join(&code);
    assert!(incoming(&a.db, &a.home, HOST, &other.outbound().body).is_err());
    assert!(finish(&b.db, &b.home, &job, b"bad tag").is_err());
    finish(&b.db, &b.home, &job, response.as_bytes()).unwrap();
    a.edit(json!({"type":"decide","id":pending["pending"]["id"],"accept":false}));
    b.exchange(&a);
    assert!(b.state()["pending"].is_null());
    assert!(a.state()["pending"].is_null());
    assert!(protocol::join(&code.replace("NE1.", "bad."), "B".into()).is_err());
}

#[test]
fn queued_bidirectional_delivery_read_and_no_local_authority() {
    let (a, b, id) = paired();
    assert_eq!(a.routes()["contacts"][0]["title"], "beta");
    assert!(!a.state().to_string().contains("must/not/leak"));
    let queued = b.send("hello 世界", false);
    assert_eq!(b.status(), "queued");
    assert!(a.inbox().is_empty());
    let job = b.outbound();
    assert!(!String::from_utf8_lossy(&job.body).contains("hello"));
    let prior = std::fs::read(a.home.remote_dir.join("peers.json")).unwrap();
    let (_, fresh) = incoming(&a.db, &a.home, HOST, &job.body).unwrap();
    assert!(fresh);
    // Simulate a crash after the SQLite commit, before queue publication.
    std::fs::write(a.home.remote_dir.join("peers.json"), prior).unwrap();
    let (_, fresh) = incoming(&a.db, &a.home, HOST, &job.body).unwrap();
    assert!(!fresh);
    b.exchange(&a);
    assert_eq!(b.status(), "delivered");
    assert_eq!(b.routes()["sent"][0]["message_id"], queued["message_id"]);
    assert_eq!(a.inbox().len(), 1);
    let msg = &a.inbox()[0];
    assert_eq!(msg.body, "hello 世界");
    assert_eq!(msg.sender_session_id, format!("peer:{}:{}", id, b.id));
    assert!(!can_wake(&a.db, &a.home, &a.id, &msg.id));
    assert_eq!(
        crate::mailbox::read_with_context(&a.db, &a.home, &a.id, &msg.id).unwrap()
            ["sender_authority"]["kind"],
        "remote_session"
    );
    assert_eq!(a.db.mailbox_unread(&a.id).unwrap(), 0);
    b.allow(&id, true);
    a.send("reply", true);
    b.exchange(&a);
    assert_eq!(b.status(), "read");
    let reply = &b.inbox()[0];
    assert!(uuid(&reply.id));
    assert_eq!(reply.body, "reply");
    use crate::terminal::notifications::allows_cold_wake;
    let cold =
        |msg: &String| allows_cold_wake(&b.db, Some(&b.home), &b.id, std::slice::from_ref(msg));
    assert!(cold(&reply.id));
    assert!(!allows_cold_wake(
        &b.db,
        None,
        &b.id,
        std::slice::from_ref(&reply.id)
    ));
    b.allow(&id, false);
    assert!(!cold(&reply.id));
    b.allow(&id, true);
    assert!(!cold(&reply.id));
    let mail = crate::mailbox::receive::batch(&b.db, &b.id, "peer-notification").unwrap();
    assert_eq!(mail["items"][0]["from"], format!("peer:{}:{}", id, a.id));
    assert_eq!(mail["items"][0]["reply_required"], false);
    assert_eq!(mail["items"][0]["id"], reply.id);
    b.exchange(&a);
    assert_eq!(a.status(), "read");
    assert_eq!(
        crate::mailbox::receive::batch(&b.db, &b.id, "reconnected").unwrap()["items"],
        json!([])
    );
    assert_eq!(
        crate::mailbox::read_with_context(&b.db, &b.home, &b.id, &reply.id).unwrap()
            ["sender_authority"]["kind"],
        "remote_session"
    );
    let local = b.db.mailbox_send(&b.id, None, "local").unwrap();
    assert!(cold(&local.id));
    b.db.mailbox_mark(&b.id, &local.id, 1, true).unwrap();
    assert!(!allows_cold_wake(
        &b.db,
        Some(&b.home),
        &b.id,
        &[local.id, reply.id.clone()]
    ));
    b.exchange(&a);
    assert_eq!(a.status(), "read");
}

#[test]
fn queue_reopens_from_main_database_without_copying_letters_into_authorization_files() {
    let (a, b, _) = paired();
    let sent = b.send("durable outgoing body", false);
    let file = std::fs::read_to_string(b.home.remote_dir.join("peers.json")).unwrap();
    assert!(!file.contains("durable outgoing body"));
    let file: Value = serde_json::from_str(&file).unwrap();
    assert!(file["links"][0].get("sent").is_none());
    assert!(file["links"][0].get("received").is_none());
    let db = Db::open(&b.home.db_path).unwrap();
    let restored = routes(&db, &b.home, &b.id).unwrap();
    assert_eq!(restored["sent"][0]["message_id"], sent["message_id"]);
    assert_eq!(restored["sent"][0]["status"], "queued");
    let before: i64 = db
        .read()
        .pragma_query_value(None, "data_version", |r| r.get(0))
        .unwrap();
    store(&b.home, true, |_| Ok(())).unwrap();
    let after: i64 = db
        .read()
        .pragma_query_value(None, "data_version", |r| r.get(0))
        .unwrap();
    assert_eq!(
        after, before,
        "an unchanged poll must not commit delivery writes"
    );
    b.exchange(&a);
    assert_eq!(a.inbox()[0].body, "durable outgoing body");
}

fn reset_delivery(site: &Site) {
    site.db
        .write()
        .execute_batch(
            "BEGIN IMMEDIATE;
        DELETE FROM remote_mail_received; DELETE FROM remote_mail_sent;
        DELETE FROM remote_mail_epochs; DELETE FROM remote_mail_links; COMMIT;",
        )
        .unwrap();
}

#[test]
fn observed_sender_reset_cannot_be_rolled_back_by_an_old_delivery_frame() {
    let (a, b, _) = paired();
    b.send("discarded sender epoch", false);
    let old = store_db(&b.db, &b.home, false, |s| {
        s.links[0].sync_frame(&b.db, vec![])
    })
    .unwrap();
    reset_delivery(&b);
    for _ in 0..3 {
        b.exchange(&a);
    }
    let stale = store_db(&a.db, &a.home, true, |s| {
        s.links[0].apply_frame(&a.db, old, None)
    });
    assert_eq!(stale.unwrap_err().code, "permission_denied");
    assert!(a.inbox().is_empty());
    b.send("confirmed sender epoch", false);
    for _ in 0..3 {
        b.exchange(&a);
    }
    assert_eq!(a.inbox().len(), 1);
    assert_eq!(a.inbox()[0].body, "confirmed sender epoch");
}

#[test]
fn either_receiver_reset_fences_old_inflight_letters_then_allows_new_delivery() {
    for host_receives in [true, false] {
        let (a, b, _) = paired();
        let (sender, receiver) = if host_receives { (&b, &a) } else { (&a, &b) };
        sender.send("old queued letter", false);
        let job = b.outbound();
        if host_receives {
            reset_delivery(&a);
            let (response, fresh) = incoming(&a.db, &a.home, HOST, &job.body).unwrap();
            assert!(!fresh);
            finish(&b.db, &b.home, &job, response.as_bytes()).unwrap();
        } else {
            let (response, _) = incoming(&a.db, &a.home, HOST, &job.body).unwrap();
            reset_delivery(&b);
            assert!(!finish(&b.db, &b.home, &job, response.as_bytes()).unwrap());
        }
        for _ in 0..3 {
            b.exchange(&a);
        }
        assert!(receiver.inbox().is_empty());
        assert_eq!(sender.status(), "rejected");
        sender.send("new epoch letter", false);
        for _ in 0..3 {
            b.exchange(&a);
        }
        assert_eq!(receiver.inbox().len(), 1);
        assert_eq!(receiver.inbox()[0].body, "new epoch letter");
    }
}

#[test]
fn withdrawal_rotation_revoke_and_late_response() {
    let (a, b, id) = paired();
    let address = format!("peer:{id}:{}", a.id);
    assert!(enqueue(
        &b.db,
        &b.home,
        &new_id(),
        &address,
        "not shared",
        Outgoing::Instruction {
            reply_required: true
        }
    )
    .is_err());
    assert!(enqueue(
        &b.db,
        &b.home,
        &b.id,
        &address,
        &"x".repeat(16385),
        Outgoing::Instruction {
            reply_required: true
        }
    )
    .is_err());
    b.send("stale", false);
    a.edit(json!({"type":"unshare","id":id,"session":a.id}));
    a.allow(&id, true);
    b.exchange(&a);
    assert!(a.inbox().is_empty());
    assert_eq!(b.status(), "rejected");
    b.send("after revoke", false);
    let job = b.outbound();
    a.edit(json!({"type":"revoke","id":id}));
    let (response, arrived) = incoming(&a.db, &a.home, HOST, &job.body).unwrap();
    assert!(!arrived);
    finish(&b.db, &b.home, &job, response.as_bytes()).unwrap();
    assert_eq!(b.state()["links"], json!([]));
    assert!(enqueue(
        &b.db,
        &b.home,
        &b.id,
        &address,
        "replay",
        Outgoing::Instruction {
            reply_required: true
        }
    )
    .is_err());
    let (a, b, id) = paired();
    a.send("delayed", false);
    let poll = b.outbound();
    let (late, _) = incoming(&a.db, &a.home, HOST, &poll.body).unwrap();
    b.edit(json!({"type":"revoke","id":id}));
    finish(&b.db, &b.home, &poll, late.as_bytes()).unwrap();
    assert!(b.inbox().is_empty());
    b.exchange(&a);
    assert_eq!(a.state()["links"], json!([]));
}

#[test]
fn candidates_archive_and_read_receipts_recheck_current_grant() {
    let (a, b, id) = paired();
    assert_eq!(candidates(&a.db, "ALph").unwrap()[0].id, a.id);
    assert_eq!(candidates(&a.db, &a.id).unwrap().len(), 1);
    assert!(candidates(&a.db, "must/not/leak").unwrap().is_empty());
    b.send("delivered", false);
    b.exchange(&a);
    let msg = &a.inbox()[0];
    a.edit(json!({"type":"unshare","id":id,"session":a.id}));
    a.allow(&id, true);
    a.db.mailbox_mark(&a.id, &msg.id, 1, true).unwrap();
    b.exchange(&a);
    assert_eq!(b.status(), "delivered");
    b.send("archive now", false);
    a.db.write()
        .execute(
            "UPDATE sessions SET archived_at=? WHERE id=?",
            [&now(), &a.id],
        )
        .unwrap();
    assert!(candidates(&a.db, "").unwrap().is_empty());
    assert!(routes(&a.db, &a.home, &a.id).is_err());
    b.exchange(&a);
    assert_eq!(b.status(), "rejected");
    assert_eq!(b.routes()["contacts"], json!([]));
    assert_eq!(a.inbox().len(), 1);
}

#[test]
fn peer_store_lock_is_shared_only_for_the_same_file() {
    let path = Path::new("alpha/peers.lock");
    let lock = local_store_lock(path);
    let held = lock.lock().unwrap();
    assert!(local_store_lock(path).try_lock().is_err());
    for separate in ["alpha/personal-mail.lock", "beta/peers.lock"] {
        assert!(local_store_lock(Path::new(separate)).try_lock().is_ok());
    }
    drop(held);
    assert!(local_store_lock(path).try_lock().is_ok());
}

#[test]
fn concurrent_writers_queue_limits_and_local_withdrawal() {
    let (a, b, id) = paired();
    let address = format!("peer:{id}:{}", a.id);
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                start.wait();
                for _ in 0..QUEUE / 4 {
                    enqueue(
                        &b.db,
                        &b.home,
                        &b.id,
                        &address,
                        "concurrent",
                        Outgoing::Instruction {
                            reply_required: true,
                        },
                    )
                    .unwrap();
                }
            });
        }
    });
    assert_eq!(b.state()["links"][0]["queued"], QUEUE);
    assert!(enqueue(
        &b.db,
        &b.home,
        &b.id,
        &address,
        "overflow",
        Outgoing::Instruction {
            reply_required: true
        }
    )
    .is_err());
    b.edit(json!({"type":"unshare","id":id,"session":b.id}));
    b.exchange(&a);
    assert!(a.inbox().is_empty());
    assert_eq!(b.state()["links"][0]["queued"], 0);
    assert_eq!(a.routes()["contacts"], json!([]));
}

#[cfg(target_os = "macos")]
#[test]
fn queued_mail_survives_vault_move_and_reopening() {
    use crate::workspace::home::{migrate_data_root, BootstrapPointer, PendingMigration};
    let (a, mut b, _) = paired();
    b.send("迁移", false);
    drop(b.db);
    b.home.ensure_dirs().unwrap();
    let base = b._tmp.path().canonicalize().unwrap();
    let pointer_path = base.join("pointer.json");
    let to = base.join("new");
    BootstrapPointer {
        current_home: Some(b.home.root_str()),
        pending_home: Some(to.to_string_lossy().into_owned()),
    }
    .save(&pointer_path)
    .unwrap();
    migrate_data_root(&PendingMigration {
        from: b.home.root.clone(),
        to: to.clone(),
        pointer_path,
    })
    .unwrap();
    b.home = NoEndingHome::new(to.to_str().unwrap(), None).unwrap();
    b.home.ensure_dirs().unwrap();
    b.db = Db::open(&b.home.db_path).unwrap();
    assert!(to.join("vault/remote/peers.json").is_file());
    assert_eq!(b.status(), "queued");
    b.exchange(&a);
    assert_eq!(b.status(), "delivered");
    assert_eq!(a.inbox()[0].body, "迁移");
}

#[test]
fn private_address_ranges_and_expired_invitations() {
    for ip in ["100.64.0.0", "100.127.255.255", "fd7a:115c:a1e0::1"] {
        assert!(transport::private(ip.parse().unwrap()));
    }
    for ip in [
        "100.63.255.255",
        "100.128.0.0",
        "127.0.0.1",
        "::1",
        "fd7a:115c:a1e1::1",
    ] {
        assert!(!transport::private(ip.parse().unwrap()));
    }
    let a = Site::new("A");
    let b = Site::new("B");
    b.join(&a.issue());
    let expired = store(&a.home, true, |s| {
        let invite = s.invitation.as_mut().unwrap();
        invite.until = stamp() - 1;
        Ok(protocol::code(invite))
    })
    .unwrap();
    assert!(protocol::join(&expired, "C".into()).is_err());
    assert!(incoming(&a.db, &a.home, HOST, &b.outbound().body).is_err());
}

#[tokio::test]
async fn http_loopback_rejects_mobile_credentials_and_pauses_with_listener() {
    use crate::remote::{accept_loop, Running};
    use hyper::{header, StatusCode};
    use std::{net::TcpListener, sync::Arc};
    let (a, b, _) = paired();
    b.send("from B", false);
    a.send("from A", false);
    let remote = RemoteState::new(&a.home, &a.db);
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, rx) = tokio::sync::watch::channel(false);
    let (done, stopped) = std::sync::mpsc::channel();
    {
        let mut inner = remote.lock().unwrap();
        inner.origin = Some(format!("https://{HOST}"));
        inner.running = Some(Running {
            port: addr.port(),
            stop,
            stopped,
        });
    }
    let state = remote.clone();
    let db = Arc::new(a.db);
    let local = db.clone();
    let worker = tokio::spawn(async move {
        accept_loop(listener, rx, move |req| {
            let state = state.clone();
            let db = local.clone();
            async move { Ok(transport::handle(req, state, db, 0).await.0) }
        })
        .await;
        let _ = done.send(());
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let job = b.outbound();
    let url = format!("http://{addr}{}", transport::PATH);
    let post = |host: &str| {
        client
            .post(&url)
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/json")
            .body(job.body.clone())
    };
    let login = "tailscale-user-login";
    for bad in [
        post(HOST),
        post("other.example.ts.net").header(login, "local"),
        post(HOST)
            .header(login, "local")
            .header(header::COOKIE, "__Host-noending_remote=mobile"),
        post(HOST)
            .header(login, "local")
            .header(header::ORIGIN, format!("https://{HOST}")),
        client
            .post(format!("{url}?session={}", a.id))
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .header(login, "local")
            .body(job.body.clone()),
        post(HOST).header(login, "local").body("bad envelope"),
    ] {
        assert_eq!(bad.send().await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(db.mailbox_unread(&a.id).unwrap(), 0);
    let res = post(HOST).header(login, "local").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(finish(&b.db, &b.home, &job, &res.bytes().await.unwrap()).unwrap());
    assert_eq!(db.mailbox_unread(&a.id).unwrap(), 1);
    assert_eq!(b.inbox()[0].body, "from A");
    assert_eq!(b.status(), "delivered");
    tokio::task::spawn_blocking(move || remote.stop().unwrap())
        .await
        .unwrap();
    worker.await.unwrap();
    assert!(post(HOST).header(login, "local").send().await.is_err());
    let state = routes(&db, &a.home, &a.id).unwrap();
    assert_eq!(state["contacts"][0]["online"], false);
    assert_eq!(state["sent"][0]["status"], "queued");
}

#[test]
fn cli_mcp_request_receipt_and_remote_address_never_fall_back_to_local_session() {
    let (a, b, id) = paired();
    // A local namesake must still be unreachable by the peer address.
    b.db.write().execute("INSERT INTO sessions(id,title,agent_tool,root_native_session_id,source_kind,source_path) VALUES(?,'namesake','codex',?,'test','/local')",[&a.id,&a.id]).unwrap();
    let address = format!("peer:{id}:{}", a.id);
    let send = |request: &str| {
        crate::mailbox::send_as(
            &b.db,
            &b.home,
            &b.id,
            crate::mailbox::Send {
                refs: vec![],
                reply_required: true,
                to: address.clone(),
                message: "request receipt".into(),
            },
            Some(request),
            || panic!("remote mail must not wake a local recipient"),
        )
    };
    let request = new_id();
    let receipt = send(&request).unwrap();
    let event = crate::cli::receipts::mail_event(&b.id, &request).unwrap();
    // A committed queue entry is sufficient replay evidence even when the
    // CLI has not stored a response; receipt bodies are not copied there.
    let reopened = Db::open(&b.home.db_path).unwrap();
    assert_eq!(
        reopened.mailbox_request_receipt(&b.id, &event).unwrap(),
        Some(receipt.clone())
    );
    assert!(reopened
        .read()
        .query_row(
            "SELECT result IS NULL FROM cli_requests WHERE request_id=?",
            [&request],
            |r| r.get::<_, bool>(0)
        )
        .unwrap());
    assert_eq!(
        crate::cli::receipts::show_for(&reopened, &b.home, &request, &b.id).unwrap()["response"]
            ["data"],
        receipt
    );
    assert_eq!(receipt, send(&request).unwrap());
    assert_eq!(receipt["session"], address);
    assert_eq!(b.state()["links"][0]["queued"], 1);
    b.exchange(&a);
    b.exchange(&a);
    assert_eq!(a.inbox().len(), 1);
    assert_eq!(a.inbox()[0].body, "request receipt");
    assert_eq!(b.status(), "delivered");
    b.edit(json!({"type":"unshare","id":id,"session":b.id}));
    assert!(send(&request).is_err());
    b.allow(&id, false);
    assert!(send(&request).is_err());
    b.edit(json!({"type":"unshare","id":id,"session":b.id}));
    assert!(send(&new_id()).is_err());
    assert_eq!(b.db.mailbox_unread(&a.id).unwrap(), 0);
    assert_eq!(b.state()["links"][0]["queued"], 0);
}

#[test]
fn blocked_link_does_not_consume_another_links_round_or_address() {
    let (a, b, first) = paired();
    let c = Site::new("gamma");
    let second = b.join(&c.issue())["pending"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let poll_c = || {
        let mut jobs = prepare(&b.db, &b.home, |id| id != first).unwrap();
        assert_eq!(jobs.len(), 1);
        let job = jobs.remove(0);
        assert_eq!(job.id, second);
        let (reply, _) = incoming(&c.db, &c.home, HOST, &job.body).unwrap();
        finish(&b.db, &b.home, &job, reply.as_bytes()).unwrap();
    };
    poll_c();
    for site in [&b, &c] {
        site.edit(json!({"type":"decide","id":second,"accept":true}));
    }
    poll_c();
    c.allow(&second, false);
    b.allow(&second, false);
    poll_c();
    let address = format!("peer:{first}:{}", c.id);
    assert!(enqueue(
        &b.db,
        &b.home,
        &b.id,
        &address,
        "wrong link",
        Outgoing::Instruction {
            reply_required: true
        }
    )
    .is_err());
    let delayed = prepare(&b.db, &b.home, |id| id == first).unwrap().remove(0);
    let (reply, _) = incoming(&a.db, &a.home, HOST, &delayed.body).unwrap();
    enqueue(
        &b.db,
        &b.home,
        &b.id,
        &format!("peer:{second}:{}", c.id),
        "ready",
        Outgoing::Instruction {
            reply_required: true,
        },
    )
    .unwrap();
    poll_c();
    assert_eq!(c.inbox()[0].body, "ready");
    finish(&b.db, &b.home, &delayed, reply.as_bytes()).unwrap();
    assert!(a.inbox().is_empty());
    assert_eq!(b.routes()["contacts"].as_array().unwrap().len(), 2);
}

#[test]
fn unreadable_store_cannot_be_silently_replaced_by_an_invite() {
    let a = Site::new("alpha");
    a.issue();
    let path = a.home.remote_dir.join("peers.json");
    let invite = || {
        edit(
            &a.db,
            &a.home,
            true,
            Some(&format!("https://{HOST}")),
            Edit::Invite {
                name: "replacement".into(),
            },
        )
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        let other = a._tmp.path().join("unrelated");
        std::fs::rename(&path, &other).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(routes(&a.db, &a.home, &a.id).is_err());
        assert!(invite().is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&other, &path).unwrap();
    }
    std::fs::write(&path, b"{").unwrap();
    assert!(invite().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"{");
}

// Register an actual archive directory so contact identity checks run against
// the same workspace and filesystem invariants as during live discovery.
pub(super) fn attach_profile(db: &Db, home: &NoEndingHome, session: &str) -> String {
    let agent_id = new_id();
    let project = new_id();
    let archive = crate::agent::directory(home).join(&agent_id);
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::write(archive.join("AGENTS.md"), "测试指南").unwrap();
    let normalized = crate::workspace::normalize_path(archive.to_str().unwrap()).unwrap();
    let path = normalized.as_str();
    let conn = db.write();
    conn.execute(
        "INSERT INTO projects(id,name,created_at,updated_at) VALUES (?,'Helper','now','now')",
        [&project],
    )
    .unwrap();
    let path_id =
        crate::storage::workspace::insert_workspace_path_conn(&conn, path, &project).unwrap();
    conn.execute(
        "INSERT INTO project_agents(agent_id,project_id,workspace_path_id) VALUES(?,?,?)",
        [&agent_id, &project, &path_id],
    )
    .unwrap();
    assert_eq!(
        path_id,
        crate::agent::archive_path_id(home, agent_id.parse().unwrap()).unwrap()
    );
    conn.execute("UPDATE sessions SET title='PRIVATE session',root_native_session_id='PRIVATE native',workspace_path_id=?,cwd=?,
        last_activity_at='2026-12-12T10:00:00Z' WHERE id=?",[&path_id,path,session]).unwrap();
    agent_id
}

#[test]
fn explicit_share_never_exports_profile_details_or_private_session_titles() {
    let (a, b, id) = paired();
    b.send("private body", false);
    b.exchange(&a);
    b.exchange(&a);
    assert_eq!(b.status(), "delivered");
    store(&b.home, false, |s| {
        let sent =
            &storage::history(&b.db, s.links.iter().find(|l| l.id == id).unwrap(), &b.id)?[0];
        let receipt = serde_json::to_value(sent).unwrap();
        assert!(receipt.get("title").is_none() && receipt.get("body").is_none());
        Ok(())
    })
    .unwrap();
    assert_eq!(b.routes()["sent"][0]["title"], "alpha");
    let agent = attach_profile(&a.db, &a.home, &a.id);
    b.exchange(&a);
    let routes = b.routes();
    let card = &routes["contacts"][0];
    assert_eq!(card["id"], a.id);
    assert_eq!(card["title"], "Helper");
    assert!(card.get("agent_id").is_none());
    assert!(!routes.to_string().contains("PRIVATE"));
    assert!(!routes.to_string().contains(&agent));
    assert!(!routes.to_string().contains("故障排查"));
    assert_eq!(routes["sent"][0]["title"], "Helper");

    // A fresh share of the same ID does not relabel a historical receipt.
    a.edit(json!({"type":"unshare","id":id,"session":a.id}));
    a.allow(&id, false);
    b.exchange(&a);
    let renewed = b.routes();
    assert_eq!(renewed["contacts"][0]["title"], "Helper");
    assert_eq!(
        renewed["sent"][0]["title"],
        format!("会话 · {}", &a.id[..8])
    );
    assert_eq!(renewed["sent"][0]["status"], "delivered");
    assert!(!renewed.to_string().contains("PRIVATE"));
}

#[test]
fn link_replay_binds_the_exact_letter_and_local_wake_id() {
    let (a, b, pair) = paired();
    a.allow(&pair, true);
    b.exchange(&a);
    let queued = b.send("same text", false);
    // Retries of a delivery are distinct authenticated HTTP rounds. Never
    // weaken the transport's rejection of a repeated envelope.
    let frame = store(&b.home, false, |s| {
        let link = &mut s.links[0];
        let cards = link
            .shared
            .iter()
            .map(|(id, share)| Contact {
                card: card(&b.db, id).unwrap().unwrap(),
                generation: share.generation.clone(),
            })
            .collect();
        Ok(serde_json::to_value(link.sync_frame(&b.db, cards)?)?)
    })
    .unwrap();
    let fresh = std::thread::scope(|scope| {
        let workers = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    store(&a.home, true, |s| {
                        s.links[0].apply_frame(&a.db, serde_json::from_value(frame.clone())?, None)
                    })
                    .unwrap()
                })
            })
            .collect::<Vec<_>>();
        workers
            .into_iter()
            .map(|t| usize::from(t.join().unwrap()))
            .sum::<usize>()
    });
    assert_eq!(fresh, 1);
    let received = a.inbox().remove(0);
    let source = queued["message_id"].as_str().unwrap();
    assert!(uuid(source) && uuid(&received.id));
    assert_ne!(received.id, source);
    assert_eq!(
        a.db.read()
            .query_row(
                "SELECT remote_id FROM mailbox_messages WHERE id=?",
                [&received.id],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        source
    );
    assert_eq!(received.peer_id.as_deref(), Some(pair.as_str()));
    assert!(received.reply_required);
    assert!(can_wake(&a.db, &a.home, &a.id, &received.id));
    assert!(!can_wake(&a.db, &a.home, &a.id, source));
    let reopened = Db::open(&a.home.db_path).unwrap();
    let job = b.outbound();
    assert!(!incoming(&reopened, &a.home, HOST, &job.body).unwrap().1);
    assert!(incoming(&reopened, &a.home, HOST, &job.body).is_err());
    for (key, value) in [
        ("body", json!("replacement")),
        ("reply_required", json!(false)),
        ("to", json!(new_id())),
        ("id", json!(new_id())),
        ("seq", json!(2)),
        ("reply_to", json!(new_id())),
    ] {
        let mut changed = frame.clone();
        changed["Sync"]["letter"][key] = value;
        let result = store(&a.home, true, |s| {
            s.links[0].apply_frame(&reopened, serde_json::from_value(changed)?, None)
        });
        assert_eq!(result.unwrap_err().code, "request_conflict", "{key}");
    }
    assert_eq!(a.inbox().len(), 1);
    assert!(a.db.mailbox_read(&a.id, &received.id[..8]).is_err());
    let mut ack = store(&a.home, false, |s| {
        Ok(serde_json::to_value(s.links[0].sync_frame(&a.db, vec![])?)?)
    })
    .unwrap();
    assert_eq!(ack["Sync"]["receipts"][0]["id"], source);
    ack["Sync"]["receipts"][0]["id"] = json!(new_id());
    let mismatch = store(&b.home, true, |s| {
        s.links[0].apply_frame(&b.db, serde_json::from_value(ack)?, None)
    });
    assert_eq!(mismatch.unwrap_err().code, "request_conflict");
    assert_eq!(b.status(), "queued");
    b.exchange(&a);
    let reply = || {
        enqueue(
            &a.db,
            &a.home,
            &a.id,
            &received.sender_session_id,
            "same reply",
            Outgoing::Reply(&received.id, None, false),
        )
        .unwrap()
    };
    let first = reply();
    let second = reply();
    assert_ne!(first["message_id"], second["message_id"]);
    for _ in 0..3 {
        b.exchange(&a);
    }
    let replies = b.inbox();
    assert_eq!(replies.len(), 2);
    assert_ne!(replies[0].id, replies[1].id);
    assert!(replies
        .iter()
        .all(|r| uuid(&r.id) && r.reply_to.as_deref() == Some(source) && r.body == "same reply"));
    assert!(enqueue(
        &a.db,
        &a.home,
        &a.id,
        &received.sender_session_id,
        "bad",
        Outgoing::Reply(source, None, false)
    )
    .is_err());
    a.allow(&pair, false);
    assert!(!can_wake(&a.db, &a.home, &a.id, &received.id));
}

#[test]
fn identical_remote_ids_on_independent_links_do_not_share_receipts() {
    let (a, b, first) = paired();
    let c = Site::new("third");
    let invite = a.issue();
    let second = c.join(&invite)["pending"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.exchange(&a);
    a.edit(json!({"type":"decide","id":second,"accept":true}));
    c.exchange(&a);
    c.edit(json!({"type":"decide","id":second,"accept":true}));
    c.exchange(&a);
    a.allow(&second, false);
    c.allow(&second, false);
    c.exchange(&a);
    let source = b.send("one", false)["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.send("two", false);
    c.db.write()
        .execute(
            "UPDATE remote_mail_sent SET message_id=?1 WHERE peer_id=?2",
            rusqlite::params![source, second],
        )
        .unwrap();
    b.exchange(&a);
    c.exchange(&a);
    let inbox = a.inbox();
    assert_eq!(inbox.len(), 2);
    assert_ne!(inbox[0].id, inbox[1].id);
    assert_ne!(first, second);
    assert_ne!(inbox[0].peer_id, inbox[1].peer_id);
    assert_eq!(
        a.db.read()
            .query_row(
                "SELECT count(*) FROM mailbox_messages WHERE remote_id=?",
                [&source],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
}

#[test]
fn late_read_survives_history_window_and_lost_receipt() {
    let (a, b, _) = paired();
    let first = b.send("first", false);
    b.exchange(&a);
    let old = a.inbox().remove(0);
    for _ in 0..HISTORY {
        b.send("later", true);
        b.exchange(&a);
    }
    a.db.mailbox_mark(&a.id, &old.id, old.revision, true)
        .unwrap();
    let count = || store_db(&a.db, &a.home, false, |s| Ok(s.links[0].received.len())).unwrap();
    assert_eq!(count(), 2);
    let job = b.outbound();
    let (_, fresh) = incoming(&a.db, &a.home, HOST, &job.body).unwrap();
    assert!(!fresh);
    // Drop the response, reconnect, and acknowledge the late read.
    b.exchange(&a);
    let routes = b.routes();
    assert_eq!(
        routes["sent"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["message_id"] == first["message_id"])
            .unwrap()["status"],
        "read"
    );
    b.exchange(&a);
    assert_eq!(count(), 1);
    assert_eq!(
        a.db.read()
            .query_row(
                "SELECT count(*) FROM mailbox_delivery_receipts WHERE sequence_key IS NOT NULL",
                [],
                |r| r.get::<_, usize>(0)
            )
            .unwrap(),
        HISTORY + 1
    );
    store_db(&b.db, &b.home, false, |s| {
        assert!(s.links[0].sent.is_empty());
        Ok(())
    })
    .unwrap();
    assert_eq!(b.db.read().query_row("SELECT count(*) FROM remote_mail_sent WHERE json_type(payload,'$.id') IS NOT NULL OR json_type(payload,'$.body') IS NOT NULL",[],|r|r.get::<_,usize>(0)).unwrap(),0);
}

#[test]
fn replying_to_reused_remote_id_binds_local_letter_and_epoch() {
    let (a, b, _) = paired();
    let source = b.send("old", false)["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    b.exchange(&a);
    let old = a.inbox().remove(0);
    reset_delivery(&b);
    for _ in 0..3 {
        b.exchange(&a);
    }
    b.send("current", false);
    b.db.write()
        .execute("UPDATE remote_mail_sent SET message_id=?1", [&source])
        .unwrap();
    b.exchange(&a);
    let current = a.inbox().into_iter().find(|m| m.body == "current").unwrap();
    let reply = |id: &str| {
        enqueue(
            &a.db,
            &a.home,
            &a.id,
            &current.sender_session_id,
            "ok",
            Outgoing::Reply(id, None, false),
        )
    };
    assert!(reply(&old.id).is_err());
    let queued = reply(&current.id).unwrap();
    for _ in 0..3 {
        b.exchange(&a);
    }
    let ack = |id: &str| {
        a.db.read()
            .query_row(
                "SELECT remote_reply_id FROM mailbox_messages WHERE id=?",
                [id],
                |r| r.get::<_, Option<String>>(0),
            )
            .unwrap()
    };
    assert_eq!(ack(&old.id), None);
    assert_eq!(ack(&current.id).as_deref(), queued["message_id"].as_str());
}
