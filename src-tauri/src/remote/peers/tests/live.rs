//! Opt-in offline Pi + private HTTPS acceptance, using disposable Homes only.
//! Pi and ne are real processes. Like tests/support, the session verifier is
//! a fixture. Native PTY binding and cold launch have separate acceptance.
use super::*;
use crate::{
    remote::{accept_loop, tailscale, Running, PORT},
    session_control::{ControlCommand, DesktopHost},
};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc},
};
use tokio::time::{sleep, timeout};

struct Pi {
    child: Child,
    replies: mpsc::Receiver<Value>,
    ne: String,
    _host: DesktopHost,
}
impl Drop for Pi {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Pi {
    fn open(site: &Site) -> Self {
        let root = site._tmp.path().canonicalize().unwrap();
        let cwd = root.join("project");
        fs::create_dir_all(&cwd).unwrap();
        let source = cwd.join(format!("{}.jsonl", site.id));
        let header = json!({"type":"session","version":3,"id":site.id,"cwd":cwd,"timestamp":"2026-01-01T00:00:00Z"});
        let row = json!({"type":"message","id":"728ba002","parentId":null,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"offline-resume","timestamp":1000}});
        if !source.exists() {
            fs::write(&source, format!("{header}\n{row}\n")).unwrap();
        }
        site.db
            .write()
            .execute(
                "UPDATE sessions SET agent_tool='pi',source_kind='jsonl',source_path=? WHERE id=?",
                [source.to_str().unwrap(), &site.id],
            )
            .unwrap();
        let token = new_id();
        let expected = token.clone();
        let id = site.id.clone();
        let host = DesktopHost::start(&site.home, move |command, terminal| {
            if let ControlCommand::VerifyTerminalIdentity { access }
            | ControlCommand::VerifyAgentSession { access } = command
            {
                if terminal.as_ref() == Some(&id) && access == expected {
                    return Ok(json!({
                        "session_id": id,
                        "identity_revision": 1,
                        "agent_id": null,
                        "launch_agent_id": null,
                    }));
                }
            }
            Err(crate::cli::CliError::new(
                "session_access_denied",
                "Unverified Pi test client",
            ))
        })
        .unwrap();
        let pi = env::var("NE_TEST_PI").expect("NE_TEST_PI must point to the Pi executable");
        let ne = env::var("NE_TEST_NE").expect("NE_TEST_NE must point to the test build of ne");
        assert!(Path::new(&pi).is_absolute() && Path::new(&ne).is_absolute());
        let mut cmd = Command::new(pi);
        cmd.env_clear()
            .current_dir(&cwd)
            .args([
                "--offline",
                "--mode",
                "rpc",
                "--no-extensions",
                "--no-skills",
                "--no-context-files",
                "--no-themes",
                "--no-prompt-templates",
                "--session",
            ])
            .arg(&source);
        for key in [
            "PATH",
            "SystemRoot",
            "windir",
            "ComSpec",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "PATHEXT",
            "LANG",
        ] {
            if let Some(val) = env::var_os(key) {
                cmd.env(key, val);
            }
        }
        for key in [
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
            "TMPDIR",
        ] {
            cmd.env(key, &root);
        }
        let mut child = cmd
            .env("PI_CODING_AGENT_DIR", root.join("pi"))
            .env("NOENDING_HOME", &site.home.root)
            .env("NOENDING_TERMINAL_ID", &site.id)
            .env("NOENDING_SESSION_ACCESS", token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, replies) = mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if v["type"] == "response" && tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        let mut this = Self {
            child,
            replies,
            ne: ne.replace('\\', "/").replace('\'', "'\\''"),
            _host: host,
        };
        assert_eq!(this.rpc(json!({"type":"get_state"}))["sessionId"], site.id);
        assert!(this
            .rpc(json!({"type":"get_messages"}))
            .to_string()
            .contains("offline-resume"));
        assert_eq!(this.cli("session identity")["session_id"], site.id);
        this
    }
    fn rpc(&mut self, cmd: Value) -> Value {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{cmd}").unwrap();
        input.flush().unwrap();
        let msg = self
            .replies
            .recv_timeout(Duration::from_secs(15))
            .expect("Pi failed to respond");
        assert_eq!(msg["success"], true, "{msg}");
        msg["data"].clone()
    }
    fn cli(&mut self, args: &str) -> Value {
        let command = format!("'{}' {}", self.ne, args);
        let output = self.rpc(json!({"type":"bash","command":command}));
        assert_eq!(output["exitCode"], 0, "{output}");
        let value: Value = serde_json::from_str(output["output"].as_str().unwrap().trim()).unwrap();
        assert_eq!(value["ok"], true, "{value}");
        value["data"].clone()
    }
    fn send(&mut self, address: &str, marker: &str) {
        // Arguments below are restricted to generated IDs and fixture labels.
        assert!(address
            .bytes()
            .all(|c| c.is_ascii_hexdigit() || c == b':' || c == b'-' || b"peer".contains(&c)));
        assert!(marker
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-'));
        let args = format!(
            "mailbox send --session {address} --message {marker} --request-id {}",
            new_id()
        );
        let queued = self.cli(&args);
        assert_eq!(queued["status"], "queued");
        assert_eq!(self.cli(&args), queued);
        eprintln!("Pi queued once: {marker} {}", queued["message_id"]);
    }
    fn read(&mut self, site: &Site, expected: &str, wake: bool) -> String {
        let list = self.cli(&format!(
            "mailbox list --session {} --state unread",
            site.id
        ));
        assert_eq!(list["unread"], 1);
        let mid = list["items"][0]["id"].as_str().unwrap();
        assert!(
            mid.starts_with("peer:")
                && mid
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b':' || c == b'-')
        );
        assert_eq!(can_wake(&site.home, &site.id, mid), wake);
        let mail = self.cli(&format!(
            "mailbox read --session {} --message-id {mid}",
            site.id
        ));
        assert_eq!(mail["body"], expected);
        assert_eq!(mail["sender_authority"]["kind"], "remote_session");
        assert_eq!(mail["sender_authority"]["current_positions"], json!([]));
        self.cli(&format!(
            "mailbox mark --session {} --message-id {mid} --state read --revision 1",
            site.id
        ));
        eprintln!("Pi marked read: {expected}, wake={wake}");
        mail["sender_session_id"].as_str().unwrap().into()
    }
}

fn decide(site: &Site, id: &str) {
    site.edit(json!({"type":"decide","id":id,"accept":true}));
}
async fn until(mut check: impl FnMut() -> bool) {
    timeout(Duration::from_secs(270), async {
        while !check() {
            sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("timed out waiting for the paired workspace");
}

async fn send_frame(site: &Site, status: &tailscale::Status) {
    let job = site.outbound();
    let reply = transport::post(&job.host, &job.body, status)
        .await
        .expect("private Serve HTTPS exchange failed");
    finish(&site.db, &site.home, &job, &reply).unwrap();
}

async fn joiner(code: &str, check: Option<&Site>) {
    let mut site = Site::new("Pi joiner");
    let mut pi = Pi::open(&site);
    let status = tailscale::probe(None).0;
    let pending = site.join(code);
    let id = pending["pending"]["id"].as_str().unwrap();
    let verification = pending["pending"]["verification"].as_str().unwrap();
    send_frame(&site, &status).await;
    if let Some(host) = check {
        assert_eq!(host.state()["pending"]["verification"], verification);
        decide(host, id);
    } else {
        eprintln!("Compare this short verification number with the host: {verification}");
    }
    decide(&site, id);
    let start = tokio::time::Instant::now();
    while site.state()["links"][0]["id"] != id {
        assert!(
            start.elapsed() < Duration::from_secs(240),
            "pair pending too long"
        );
        send_frame(&site, &status).await;
        sleep(Duration::from_millis(500)).await;
    }
    site.allow(id, true);
    let mut sent = false;
    for _ in 0..90 {
        send_frame(&site, &status).await;
        if !sent && site.routes()["contacts"][0]["address"].is_string() {
            let routes = pi.cli("mailbox peers");
            let address = routes["contacts"][0]["address"].as_str().unwrap();
            pi.send(address, "pi-hello");
            assert_eq!(site.status(), "queued");
            // The host has committed the letter but the sender loses its reply.
            // Restart the Pi process, verifier and DB before the next exchange.
            // A real retry must deliver only once and preserve the original ID.
            let mid = site.routes()["sent"][0]["message_id"].clone();
            assert!(mid.is_string());
            let job = site.outbound();
            transport::post(&job.host, &job.body, &status)
                .await
                .expect("private Serve HTTPS exchange before receipt loss failed");
            drop(pi);
            drop(site.db);
            site.db = Db::open(&site.home.db_path).unwrap();
            pi = Pi::open(&site);
            assert_eq!(site.status(), "queued");
            assert_eq!(site.routes()["sent"][0]["message_id"], mid);
            assert_eq!(site.state()["links"][0]["id"], id);
            eprintln!("JOIN restored pending mail after lost receipt and Pi restart");
            sent = true;
        }
        if site.db.mailbox_unread(&site.id).unwrap() > 0 {
            assert!(sent);
            let reply_to = pi.read(&site, "pi-reply", true);
            assert_eq!(site.routes()["contacts"][0]["address"], reply_to);
            send_frame(&site, &status).await;
            assert_eq!(site.status(), "read");
            assert_eq!(site.inbox().len(), 1);
            eprintln!("JOIN PASS, both directions read");
            return;
        }
        sleep(Duration::from_millis(350)).await;
    }
    panic!("no verified reply");
}

async fn inviter(export: Option<PathBuf>) {
    let site = Site::new("Pi inviter");
    let mut pi = Pi::open(&site);
    let (status, origin) = tailscale::probe(Some(PORT));
    let origin = origin.expect("requires an existing private Tailscale Serve route to NoEnding");
    let listener = TcpListener::bind(("127.0.0.1", PORT))
        .expect("Do not displace an existing NoEnding listener");
    listener.set_nonblocking(true).unwrap();
    let remote = RemoteState::new(&site.home, &site.db);
    let (stop, rx) = tokio::sync::watch::channel(false);
    let (done, stopped) = mpsc::channel();
    {
        let mut guard = remote.lock().unwrap();
        guard.origin = Some(origin.clone());
        guard.tailscale = status;
        guard.running = Some(Running {
            port: PORT,
            stop,
            stopped,
        });
    }
    let state = remote.clone();
    let db = Arc::new(Db::open(&site.home.db_path).unwrap());
    let server = tokio::spawn(async move {
        accept_loop(listener, rx, move |req| {
            let state = state.clone();
            let db = db.clone();
            async move { Ok(transport::handle(req, state, db, 0).await.0) }
        })
        .await;
        let _ = done.send(());
    });
    let invitation = edit(
        &site.db,
        &site.home,
        true,
        Some(&origin),
        Edit::Invite { name: "A".into() },
    )
    .unwrap();
    let code = invitation["invitation"]["code"].as_str().unwrap();
    let share = async {
        until(|| site.state()["links"][0]["id"].is_string()).await;
        let links = site.state();
        let id = links["links"][0]["id"].as_str().unwrap();
        site.allow(id, false);
        until(|| site.db.mailbox_unread(&site.id).unwrap() == 1).await;
        let target = pi.read(&site, "pi-hello", false);
        assert_eq!(site.routes()["contacts"][0]["address"], target);
        pi.send(&target, "pi-reply");
        until(|| site.status() == "read").await;
        assert_eq!(site.inbox().len(), 1);
        eprintln!("HOST PASS, both directions read");
    };
    if let Some(path) = export {
        let confirm = path.with_extension("confirm");
        assert!(!confirm.try_exists().unwrap());
        let mut file = fs::OpenOptions::new();
        file.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            file.mode(0o600);
        }
        file.open(&path)
            .unwrap()
            .write_all(code.as_bytes())
            .unwrap();
        eprintln!("Single-use invitation ready, expires within five minutes");
        until(|| site.state()["pending"].is_object()).await;
        let st = site.state();
        let pending = &st["pending"];
        let v = pending["verification"].as_str().unwrap();
        eprintln!("Compare the number with joiner before confirming: {v}");
        until(|| fs::read_to_string(&confirm).is_ok_and(|s| s.trim() == v)).await;
        decide(&site, pending["id"].as_str().unwrap());
        share.await;
        sleep(Duration::from_secs(1)).await;
    } else {
        tokio::join!(share, joiner(code, Some(&site)));
    }
    tokio::task::spawn_blocking(move || remote.stop().unwrap())
        .await
        .unwrap();
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "explicit opt-in, isolated Pi workspaces, ne and private Tailscale HTTPS"]
async fn pi_mail_over_private_https() {
    match env::var("NE_TEST_LINK_ROLE").as_deref() {
        Ok("self") => inviter(None).await,
        Ok("invite") => inviter(Some(env::var_os("NE_TEST_INVITE_FILE").unwrap().into())).await,
        Ok("join") => {
            let file = PathBuf::from(env::var_os("NE_TEST_INVITE_FILE").unwrap());
            eprintln!("Waiting for a dedicated invitation file");
            until(|| file.is_file()).await;
            let code = fs::read_to_string(file).unwrap();
            joiner(code.trim(), None).await;
        }
        _ => panic!("Set NE_TEST_LINK_ROLE to self, invite, or join"),
    }
}
