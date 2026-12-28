//! A second client of the *existing* Codex App Server. Never load a thread,
//! change its permissions, open a second writer or write Codex's queue DB.
use crate::error::{other, Result};
use crate::terminal::notifications::INCOMING_MAIL_REMINDER;
use serde_json::{json, Value};
#[cfg(target_os = "macos")]
use sha2::{Digest, Sha256};
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
use socket2::Socket as UnixStream;
#[cfg(target_os = "macos")]
use std::os::unix::{
    fs::{FileTypeExt, MetadataExt},
    net::UnixStream,
};
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::{
    io,
    path::Path,
    task::Poll,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};
use uuid::Uuid;

pub(crate) struct Turn {
    ws: WebSocket<UnixStream>,
    thread: Uuid,
    interrupt_target: Option<String>,
}
pub(crate) enum Destination {
    Unavailable,
    Waiting,
    Ready(Box<Turn>),
}

#[derive(PartialEq, Debug)]
pub(crate) enum Outcome {
    Completed,
    Interrupted,
    Failed,
    Limited(Option<i64>),
    Authentication,
    Network,
}
fn outcome(turn: &Value, expected: &str) -> Option<Outcome> {
    if turn["id"] != expected {
        return None;
    }
    match turn["status"].as_str()? {
        "completed" => Some(Outcome::Completed),
        "interrupted" => Some(Outcome::Interrupted),
        "failed" => Some(failure(&turn["error"])),
        _ => None,
    }
}

fn reset_time(value: &Value) -> Option<i64> {
    let at = value.as_i64()?;
    (at > chrono::Utc::now().timestamp() && at <= 253_402_300_799).then_some(at)
}

// Only a depleted window from the selected provider is evidence. Other
// buckets (e.g. image generation) may be exhausted independently.
fn exhausted_until(snapshot: &Value) -> Option<i64> {
    ["primary", "secondary"]
        .into_iter()
        .map(|name| &snapshot[name])
        .filter(|window| window["usedPercent"].as_i64().is_some_and(|n| n >= 100))
        .filter_map(|window| reset_time(&window["resetsAt"]))
        .max()
}

fn usage_reset(usage: &Value, limit: Option<&str>) -> Option<i64> {
    let id = limit.unwrap_or("codex");
    let snapshot = &usage["rateLimits"];
    if snapshot["limitId"] == id || (limit.is_none() && snapshot["limitId"].is_null()) {
        return exhausted_until(snapshot);
    }
    exhausted_until(&usage["rateLimitsByLimitId"][id])
}

fn failure(error: &Value) -> Outcome {
    let info = &error["codexErrorInfo"];
    // Codex wraps the upstream status in the transport error variant.
    // A retry limit alone says nothing about why the attempts failed.
    let connection = [
        "httpConnectionFailed",
        "responseStreamConnectionFailed",
        "responseStreamDisconnected",
    ]
    .into_iter()
    .find_map(|kind| info.get(kind).filter(|v| v.is_object()));
    let detail = connection.unwrap_or(&info["responseTooManyFailedAttempts"]);
    let limited = || {
        Outcome::Limited(
            reset_time(&error["resetsAt"])
                .or_else(|| reset_time(&error["resets_at"]))
                .or_else(|| reset_time(&detail["resetsAt"])),
        )
    };
    let status = error["statusCode"]
        .as_u64()
        .or_else(|| detail["httpStatusCode"].as_u64());
    match status {
        Some(429) => return limited(),
        Some(401) => return Outcome::Authentication,
        Some(408 | 502..=504) => return Outcome::Network,
        Some(403) => return Outcome::Failed,
        None if connection.is_some() && detail["httpStatusCode"].is_null() => {
            return Outcome::Network
        }
        _ => {}
    }
    // Never interpret stderr, prompts or free-form error messages as a signal.
    match (info.as_str(), error["code"].as_str()) {
        (Some("usageLimitExceeded" | "rateLimitExceeded"), _)
        | (_, Some("rate_limit_exceeded" | "usage_limit_reached")) => limited(),
        (Some("unauthorized"), _)
        | (_, Some("invalid_api_key" | "token_expired" | "authentication_error")) => {
            Outcome::Authentication
        }
        (Some("serverOverloaded" | "responseStreamDisconnected" | "connectionFailed"), _)
        | (_, Some("connection_error" | "request_timeout")) => Outcome::Network,
        _ => Outcome::Failed,
    }
}

#[test]
fn runtime_faults_require_a_structured_failure_for_this_turn() {
    let row = json!({"id":"a","status":"failed","error":{"codexErrorInfo":"usageLimitExceeded"}});
    assert_eq!(outcome(&row, "a"), Some(Outcome::Limited(None)));
    assert_eq!(outcome(&row, "b"), None);
    for (error, expected) in [
        (
            json!({"codexErrorInfo":{"httpConnectionFailed":{"httpStatusCode":401}}}),
            Outcome::Authentication,
        ),
        (
            json!({"codexErrorInfo":{"responseStreamConnectionFailed":{"httpStatusCode":401}}}),
            Outcome::Authentication,
        ),
        (
            json!({"codexErrorInfo":{"responseTooManyFailedAttempts":{"httpStatusCode":429}}}),
            Outcome::Limited(None),
        ),
        (
            json!({"codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":null}}}),
            Outcome::Network,
        ),
        (
            json!({"codexErrorInfo":{"responseStreamConnectionFailed":{"httpStatusCode":503}}}),
            Outcome::Network,
        ),
        (
            json!({"codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":403}}}),
            Outcome::Failed,
        ),
        (
            json!({"codexErrorInfo":{"responseTooManyFailedAttempts":{}}}),
            Outcome::Failed,
        ),
        (json!({"statusCode":403}), Outcome::Failed),
        (json!({"statusCode":503}), Outcome::Network),
        (json!({"statusCode":429}), Outcome::Limited(None)),
        (
            json!({"codexErrorInfo":"serverOverloaded"}),
            Outcome::Network,
        ),
    ] {
        assert_eq!(
            outcome(&json!({"id":"a","status":"failed","error":error}), "a"),
            Some(expected),
            "{error}"
        );
    }
    assert_eq!(
        outcome(
            &json!({"id":"a","status":"failed","error":{"message":"429"}}),
            "a"
        ),
        Some(Outcome::Failed)
    );
}

#[test]
fn runtime_reset_uses_only_matching_structured_windows() {
    let now = chrono::Utc::now().timestamp();
    let later = now + 3600;
    let row = json!({"id":"a","status":"failed","error":{"statusCode":429,"resetsAt":later}});
    assert_eq!(outcome(&row, "a"), Some(Outcome::Limited(Some(later))));
    assert_eq!(outcome(&row, "b"), None);
    let mut snapshot = json!({
        "primary":{"usedPercent":100,"resetsAt":later},
        "secondary":{"usedPercent":99,"resetsAt":later+100}
    });
    assert_eq!(exhausted_until(&snapshot), Some(later));
    let usage = json!({"rateLimits":{"limitId":"image","primary":snapshot["primary"]},
        "rateLimitsByLimitId":{"team":snapshot}});
    assert_eq!(usage_reset(&usage, None), None);
    assert_eq!(usage_reset(&usage, Some("team")), Some(later));
    snapshot["secondary"]["usedPercent"] = json!(100);
    assert_eq!(exhausted_until(&snapshot), Some(later + 100));
    snapshot["primary"]["resetsAt"] = json!(now - 1);
    snapshot["secondary"]["resetsAt"] = json!(later * 1000);
    assert_eq!(exhausted_until(&snapshot), None);
    assert_eq!(
        failure(&json!({"message":"429", "resetsAt":later})),
        Outcome::Failed
    );
}

fn event(thread: Uuid) -> Value {
    json!({"threadId":thread,"input":[],"toolOutput":{
        "namespace":"noending","name":"event","output":INCOMING_MAIL_REMINDER,"retain":false
    }})
}

/// The macOS CLI publishes a symlink to this short socket. Both launch
/// policy and client check the same name, independent of the symlink target.
#[cfg(target_os = "macos")]
pub(crate) fn endpoint(link: &Path) -> PathBuf {
    let uid = unsafe { libc::geteuid() };
    let name = format!("{:x}", Sha256::digest(link.as_os_str().as_encoded_bytes()));
    PathBuf::from(format!("/private/tmp/codex-daemon-{uid}/{name}"))
}

#[cfg(target_os = "macos")]
fn socket_path(link: &Path) -> Option<PathBuf> {
    let path = link.canonicalize().ok()?;
    if path != endpoint(link) && path != link {
        return None;
    }
    let meta = path.metadata().ok()?;
    let parent = path.parent()?.metadata().ok()?;
    let uid = unsafe { libc::geteuid() };
    (meta.file_type().is_socket()
        && meta.uid() == uid
        && parent.uid() == uid
        && parent.mode() & 0o077 == 0
        && meta.mode() & 0o077 == 0)
        .then_some(path)
}

impl Turn {
    fn response(&mut self, id: u32) -> io::Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let msg = self.ws.read().map_err(io::Error::other)?;
            if let Message::Text(data) = msg {
                let packet: Value = serde_json::from_str(&data)?;
                if packet["id"] == id && packet.get("method").is_none() {
                    return packet
                        .get("result")
                        .cloned()
                        .ok_or_else(|| io::Error::other("Codex 拒绝请求"));
                }
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }
    fn rpc(&mut self, id: u32, method: &str, params: Value) -> io::Result<Value> {
        self.ws
            .send(Message::text(
                json!({"id":id,"method":method,"params":params}).to_string(),
            ))
            .map_err(io::Error::other)?;
        self.response(id)
    }

    fn open(
        #[cfg(windows)] link: windows::Endpoint,
        #[cfg(target_os = "macos")] link: &Path,
        root: &Path,
        thread: Uuid,
    ) -> Option<Self> {
        #[cfg(windows)]
        let (stream, request) = link.open()?;
        #[cfg(target_os = "macos")]
        let request = "ws://localhost/";
        #[cfg(target_os = "macos")]
        let path = socket_path(link)?;
        #[cfg(target_os = "macos")]
        let stream = UnixStream::connect(path).ok()?;
        let timeout = Some(Duration::from_secs(2));
        stream.set_read_timeout(timeout).ok()?;
        stream.set_write_timeout(timeout).ok()?;
        let (ws, _) = tungstenite::client(request, stream).ok()?;
        let mut client = Self {
            ws,
            thread,
            interrupt_target: None,
        };
        let init = client
            .rpc(
                1,
                "initialize",
                json!({
                    "clientInfo":{"name":"noending","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .ok()?;
        if Path::new(init["codexHome"].as_str()?).canonicalize().ok()?
            != root.canonicalize().ok()?
        {
            return None;
        }
        client
            .ws
            .send(Message::text(r#"{"method":"initialized","params":{}}"#))
            .ok()?;
        Some(client)
    }
    pub(crate) fn prepare(
        #[cfg(windows)] link: windows::Endpoint,
        #[cfg(target_os = "macos")] link: &Path,
        root: &Path,
        thread: Uuid,
        source: &Path,
    ) -> Destination {
        Self::prepare_for(link, root, thread, source, None)
    }

    /// An interrupt is allowed only on the exact currently executing turn.
    /// Never resume or subscribe to a thread to discover its state.
    pub(crate) fn prepare_for(
        #[cfg(windows)] link: windows::Endpoint,
        #[cfg(target_os = "macos")] link: &Path,
        root: &Path,
        thread: Uuid,
        source: &Path,
        interrupt: Option<&str>,
    ) -> Destination {
        use Destination::*;
        let Some(mut client) = Self::open(link, root, thread) else {
            return Unavailable;
        };
        let Ok(read) = client.rpc(
            2,
            "thread/read",
            json!({"threadId":thread,"includeTurns":false}),
        ) else {
            return Unavailable;
        };
        let row = &read["thread"];
        if row["status"]["type"] == "notLoaded" {
            return Unavailable;
        }
        if row["id"] != thread.to_string()
            || !row["path"]
                .as_str()
                .is_some_and(|p| super::history::same_path(Path::new(p), source))
        {
            return Waiting;
        }
        if let Some(expected) = interrupt {
            // A prompt can have opened before the hook arrives. Missing flags
            // on older servers are not proof that interruption is safe.
            if expected.trim().is_empty()
                || row["status"]["type"] != "active"
                || !row["status"]["activeFlags"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
            {
                return Waiting;
            }
            let Ok(page) = client.latest() else {
                return Unavailable;
            };
            let turn = &page["data"][0];
            if turn["id"] != expected || turn["status"] != "inProgress" {
                return Waiting;
            }
            client.interrupt_target = Some(expected.to_owned());
        } else if row["status"]["type"] != "idle" {
            return Waiting;
        }
        Ready(Box::new(client))
    }

    fn latest(&mut self) -> io::Result<Value> {
        self.rpc(
            3,
            "thread/turns/list",
            json!({"threadId":self.thread,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"}),
        )
    }

    pub(crate) fn interrupt(mut self) -> Result<()> {
        let turn_id = self
            .interrupt_target
            .take()
            .ok_or_else(|| other("未核实待中止轮次"))?;
        let ack = self.rpc(
            4,
            "turn/interrupt",
            json!({"threadId":self.thread, "turnId":turn_id}),
        );
        if ack.is_ok_and(|result| result.is_object()) {
            Ok(())
        } else {
            Err(other("未能确认 Codex 的中止结果，请查看原终端"))
        }
    }
    /// After prepare rechecked the loaded, idle thread, confirm the most
    /// recent turn without fetching its messages. Idle alone is insufficient.
    /// Pending allows a fresh read. A different turn ends observation.
    pub(crate) fn outcome(mut self, turn_id: &str) -> Poll<Option<Outcome>> {
        let Ok(page) = self.latest() else {
            return Poll::Pending;
        };
        let turn = &page["data"][0];
        if turn.is_null() || (turn["id"] == turn_id && turn["status"] == "inProgress") {
            return Poll::Pending;
        }
        let result = outcome(turn, turn_id);
        if result != Some(Outcome::Limited(None)) {
            return Poll::Ready(result);
        }
        // TurnError normally has only a category. Ask this same verified
        // server once, using the loaded thread's provider. Failure to read
        // usage must not lose the original 429 or retry the submitted turn.
        let reset = self
            .rpc(
                4,
                "account/rateLimits/read",
                json!({
                    "threadId": self.thread, "excludeResetCreditDetails": true
                }),
            )
            .ok()
            .and_then(|usage| usage_reset(&usage, turn["error"]["limitId"].as_str()));
        Poll::Ready(Some(Outcome::Limited(reset)))
    }

    // Past this boundary even a timeout can mean the turn already ran.
    pub(crate) fn submit(self) -> Result<String> {
        let input = event(self.thread);
        self.start(input)
    }

    /// A user's chat is part of the native thread, unlike a wake notification.
    pub(crate) fn submit_chat(self, text: &str) -> Result<String> {
        let input = json!({"threadId": self.thread, "input": [{"type":"text","text":text}]});
        self.start(input)
    }

    fn start(mut self, input: Value) -> Result<String> {
        if self.interrupt_target.is_some() {
            return Err(other("不能通过中止请求提交新轮次"));
        }
        let result = self
            .rpc(3, "turn/start", input)
            .map_err(|_| other("Codex 事件投递结果未确认，请检查原会话，勿重复投递"))?;
        if !matches!(
            result["turn"]["status"].as_str(),
            Some("inProgress" | "completed")
        ) {
            return Err(other("Codex 未确认事件，已停止自动重发"));
        }
        result["turn"]["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| other("Codex 未返回轮次 ID"))
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};

    #[test]
    fn interrupts_only_the_expected_active_turn_without_loading_or_sending_input() {
        let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
        let home = tmp.path();
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = home.join("control.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        let source = home.join("session.jsonl");
        let thread = Uuid::new_v4();
        let cases = [
            "unloaded",
            "idle",
            "wrong-thread",
            "wrong-path",
            "unknown",
            "approval",
            "prompt",
            "stale",
            "done",
            "lost",
            "accepted",
        ];
        for case in cases {
            std::thread::scope(|scope| {
                let client = scope.spawn(|| {
                    match Turn::prepare_for(&socket, home, thread, &source, Some("expected")) {
                        Destination::Ready(client) => {
                            assert!(matches!(case, "accepted" | "lost"));
                            assert_eq!(client.interrupt().is_ok(), case == "accepted");
                        }
                        _ => assert!(!matches!(case, "accepted" | "lost")),
                    }
                });
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut ws = tungstenite::accept(stream).unwrap();
                let read = |ws: &mut WebSocket<UnixStream>| -> Value {
                    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap()
                };
                let reply = |ws: &mut WebSocket<UnixStream>, id: u32, result: Value| {
                    ws.send(Message::text(json!({"id":id,"result":result}).to_string()))
                        .unwrap();
                };
                assert_eq!(read(&mut ws)["method"], "initialize");
                reply(&mut ws, 1, json!({"codexHome":home}));
                assert_eq!(read(&mut ws)["method"], "initialized");
                assert_eq!(
                    read(&mut ws),
                    json!({"method":"thread/read","id":2,
                    "params":{"threadId":thread,"includeTurns":false}})
                );
                let id = if case == "wrong-thread" {
                    Uuid::new_v4()
                } else {
                    thread
                };
                let path = if case == "wrong-path" {
                    &socket
                } else {
                    &source
                };
                let status = match case {
                    "idle" => json!({"type":"idle"}),
                    "unloaded" => json!({"type":"notLoaded"}),
                    "unknown" => json!({"type":"active"}),
                    "prompt" => json!({"type":"active","activeFlags":["waitingOnUserInput"]}),
                    "approval" => json!({"type":"active","activeFlags":["waitingOnApproval"]}),
                    _ => json!({"type":"active","activeFlags":[]}),
                };
                reply(
                    &mut ws,
                    2,
                    json!({"thread":{"id":id,"path":path,"status":status}}),
                );
                if matches!(case, "stale" | "done" | "lost" | "accepted") {
                    let request = read(&mut ws);
                    assert_eq!(request["method"], "thread/turns/list");
                    assert_eq!(request["params"]["itemsView"], "notLoaded");
                    let id = if case == "stale" { "other" } else { "expected" };
                    let status = if case == "done" {
                        "completed"
                    } else {
                        "inProgress"
                    };
                    reply(&mut ws, 3, json!({"data":[{"id":id,"status":status}]}));
                }
                if matches!(case, "accepted" | "lost") {
                    assert_eq!(
                        read(&mut ws),
                        json!({"method":"turn/interrupt","id":4,
                        "params":{"threadId":thread,"turnId":"expected"}})
                    );
                    if case == "lost" {
                        drop(ws);
                        client.join().unwrap();
                        return;
                    }
                    reply(&mut ws, 4, json!({}));
                }
                client.join().unwrap();
                assert!(ws.read().is_err(), "unexpected command for {case}");
            });
        }
    }

    #[test]
    fn only_idle_matching_server_can_receive_a_non_retained_turn() {
        let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
        let home = tmp.path();
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = home.join("server.sock");
        let listener = UnixListener::bind(&link).unwrap();
        std::fs::set_permissions(&link, std::fs::Permissions::from_mode(0o600)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let thread = Uuid::new_v4();
        let source = home.join("session.jsonl");
        let reset = chrono::Utc::now().timestamp() + 3600;
        let server = std::thread::scope(|scope| {
            let worker=scope.spawn(||{
                for case in ["wrong-home","notLoaded","active","wrong-thread","wrong-path","idle","lost-ack","other","lost-read","empty","unfinished","finished","limited","unavailable-usage"]{
                    let start=Instant::now();
                    let stream=loop{
                        if let Ok((s,_))=listener.accept(){break s}
                        assert!(start.elapsed()<Duration::from_secs(5));
                        std::thread::sleep(Duration::from_millis(5));
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                    let mut ws=tungstenite::accept(stream).unwrap();
                    let read=|ws:&mut WebSocket<UnixStream>|->Value{serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap()};
                    assert_eq!(read(&mut ws)["method"],"initialize");
                    let root=if case=="wrong-home"{home.parent().unwrap()}else{home};
                    ws.send(Message::text(json!({"id":1,"result":{"codexHome":root}}).to_string())).unwrap();
                    if case=="wrong-home"{continue}
                    assert_eq!(read(&mut ws)["method"],"initialized");
                    assert_eq!(read(&mut ws)["method"],"thread/read");
                    let id=if case=="wrong-thread"{Uuid::new_v4()}else{thread};
                    let path=if case=="wrong-path"{&link}else{&source};
                    let status=match case{"notLoaded"|"active"=>case,_=>"idle"};
                    ws.send(Message::text(json!({"id":2,"result":{"thread":{"id":id,"path":path,"status":{"type":status}}}}).to_string())).unwrap();
                    if matches!(case,"other"|"lost-read"|"empty"|"unfinished"|"finished"|"limited"|"unavailable-usage") {
                        let request=read(&mut ws);
                        assert_eq!(request["method"],"thread/turns/list");
                        assert_eq!(request["params"],json!({"threadId":thread,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"}));
                        if case=="lost-read" { continue }
                        if case=="empty" {
                            ws.send(Message::text(json!({"id":3,"result":{"data":[]}}).to_string())).unwrap();
                            continue
                        }
                        if matches!(case,"limited"|"unavailable-usage") {
                            let turn = json!({"id":"start","status":"failed","error":{"codexErrorInfo":"usageLimitExceeded"}});
                            ws.send(Message::text(json!({"id":3,"result":{"data":[turn]}}).to_string())).unwrap();
                            let usage=read(&mut ws);
                            assert_eq!(usage["method"],"account/rateLimits/read");
                            assert_eq!(usage["params"]["threadId"],thread.to_string());
                            if case=="limited" {
                                let window=json!({"usedPercent":100,"resetsAt":reset});
                                ws.send(Message::text(json!({"id":4,"result":{"rateLimits":{"primary":window}}}).to_string())).unwrap();
                            }
                            continue
                        }
                        let id = if case=="other" {"stale"} else {"start"};
                        let status = if case=="unfinished" {"inProgress"} else {"completed"};
                        ws.send(Message::text(json!({"id":3,"result":{"data":[{"id":id,"status":status}]}}).to_string())).unwrap();
                    }
                    if matches!(case,"idle"|"lost-ack"){
                        let request=read(&mut ws);
                        assert_eq!(request["method"],"turn/start");
                        assert_eq!(request["params"],json!({"threadId":thread,"input":[],"toolOutput":{
                            "name":"event","namespace":"noending","output":"📩","retain":false}}));
                        if case=="idle"{
                            ws.send(Message::text(json!({"id":3,"result":{"turn":{"id":"start","status":"inProgress"}}}).to_string())).unwrap()
                        }
                    }
                }
            });
            let get = || Turn::prepare(&link, home, thread, &source);
            for _ in 0..2 {
                assert!(matches!(get(), Destination::Unavailable))
            }
            for _ in 0..3 {
                assert!(matches!(get(), Destination::Waiting))
            }
            let Destination::Ready(ok) = get() else {
                panic!()
            };
            assert_eq!(ok.submit().unwrap(), "start");
            let Destination::Ready(lost) = get() else {
                panic!()
            };
            assert!(lost.submit().is_err());
            use std::task::Poll::{Pending, Ready};
            let mut observed = Vec::new();
            for _ in 0..7 {
                let Destination::Ready(client) = get() else {
                    panic!()
                };
                observed.push(client.outcome("start"));
            }
            assert_eq!(
                observed,
                [
                    Ready(None),
                    Pending,
                    Pending,
                    Pending,
                    Ready(Some(Outcome::Completed)),
                    Ready(Some(Outcome::Limited(Some(reset)))),
                    Ready(Some(Outcome::Limited(None)))
                ]
            );
            worker.join()
        });
        server.unwrap();
    }
}
