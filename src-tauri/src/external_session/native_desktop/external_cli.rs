//! Per-call evidence for system terminals. Managed daemons can
//! multiplex threads, so neither the parent PID nor its cwd is an identity.
use super::*;
use crate::{
    domain::{AgentTool, Session},
    storage::Db,
};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
};

extern "C" {
    fn noending_codex_runtime(pid: libc::pid_t) -> bool;
    fn noending_external_cli_cwd(
        pid: libc::pid_t,
        path: *mut libc::c_char,
        capacity: usize,
    ) -> bool;
    fn noending_external_cli_record(
        pid: libc::pid_t,
        dev: u64,
        ino: u64,
        reported: *mut libc::c_char,
        capacity: usize,
    ) -> bool;
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Turn {
    Codex(CodexTurn),
    Antigravity { artifacts: PathBuf },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodexTurn {
    turn: Uuid,
    call: String,
    tool: String,
    arguments: [u8; 32],
}

fn digest(mut args: Value) -> Option<[u8; 32]> {
    args.sort_all_objects();
    Some(Sha256::digest(serde_json::to_vec(&args).ok()?).into())
}

impl Turn {
    pub(crate) fn capture(
        thread: &str,
        session: &Value,
        meta: &Value,
        call: &Value,
        tool: &str,
        args: Value,
    ) -> Option<Self> {
        let id = Uuid::parse_str(thread).ok()?;
        let call = call.as_str()?;
        if id.to_string() != thread
            || session != thread
            || meta["thread_id"] != thread
            || meta["session_id"] != thread
            || meta["thread_source"] != "user"
            || call.is_empty()
            || call.len() > 256
        {
            return None;
        }
        Some(Self::Codex(CodexTurn {
            turn: Uuid::parse_str(meta["turn_id"].as_str()?).ok()?,
            call: call.into(),
            tool: tool.into(),
            arguments: digest(args)?,
        }))
    }
}

pub(in crate::external_session) fn configured(host: ExternalHost) -> bool {
    if host == ExternalHost::Antigravity {
        return crate::platform::paths::resolve_antigravity_cli_dir().is_some_and(|p| p.is_dir())
            && crate::platform::exec_resolver::resolve_executable("agy").is_some();
    }
    if host != ExternalHost::Codex {
        return false;
    }
    crate::platform::paths::resolve_agent_data_dir(AgentTool::Codex).is_some_and(|root| {
        root.is_dir()
            && (root.join("packages/app-server-daemon").is_dir()
                || crate::platform::exec_resolver::resolve_executable("codex").is_some())
    })
}

fn denied() -> CliError {
    CliError::new(
        "session_access_required",
        "无法核验外部终端的实时会话、原生记录或所属项目，请在已接入的原生会话中重试。",
    )
}

fn pending() -> CliError {
    CliError::new("pending_native_record", "正在等待原生记录")
}

fn codex_denied(reason: &str, message: &str) -> CliError {
    let mut error = CliError::new("session_access_required", message);
    error.details = Some(json!({"reason": reason}));
    error
}

pub(super) fn missing_turn(host: ExternalHost) -> CliError {
    if host != ExternalHost::Codex {
        return host.access_required();
    }
    codex_denied(
        "codex_turn_metadata_missing",
        "Codex CLI 的根会话、轮次或调用编号缺失或不一致，未执行操作。请在原生主会话中直接调用 NoEnding MCP 工具，或在 NoEnding 内嵌终端接续原会话。",
    )
}

pub(super) fn record_timeout(host: ExternalHost) -> CliError {
    if host == ExternalHost::Codex {
        return codex_denied(
            "codex_native_call_unverified",
            "未能在当前轮次核对本次 NoEnding MCP 调用，未执行操作。若宿主只记录 functions.exec 脚本，请改用支持直接调用 MCP 工具的宿主，或在 NoEnding 内嵌终端接续原会话。",
        );
    }
    CliError::new(
        "session_access_required",
        "原生会话记录未就绪或本次工具调用与记录不匹配，未执行操作。",
    )
}

// GUI workers may never fall back to the terminal verifier.
pub(super) fn standalone(host: ExternalHost, path: &Path) -> bool {
    let name = match host {
        ExternalHost::Codex => "codex",
        ExternalHost::Antigravity => "agy",
        _ => return false,
    };
    path.file_name().is_some_and(|n| n == name)
        && !path
            .ancestors()
            .any(|p| p.extension().is_some_and(|s| s.eq_ignore_ascii_case("app")))
}

fn signed_worker(host: ExternalHost, connector: &ProcessIdentity) -> Option<ProcessIdentity> {
    let worker = connector.parent()?;
    let path = process_path(&worker)?;
    let profile = spec(host)?;
    if !standalone(host, &path) || !paired_stdio(connector, &worker, profile) {
        return None;
    }
    let requirement = match host {
        ExternalHost::Codex if unsafe { noending_codex_runtime(worker.pid() as _) } => {
            profile.requirement(profile.workers.first()?)
        }
        ExternalHost::Antigravity if hardened_process(&worker).is_some() => {
            profile.requirement(&apps::ProcessSpec {
                identifier: "cli",
                executable: "agy",
            })
        }
        _ => return None,
    };
    if !signed_process(&worker, &path, &requirement) {
        return None;
    }
    Some(worker)
}

#[derive(Clone)]
struct Record {
    reported: PathBuf,
    path: PathBuf,
    dev: u64,
    ino: u64,
}

fn recording(worker: &ProcessIdentity, expected: &Path) -> Option<Record> {
    // A hard-linked transcript can have either spelling in macOS vnode
    // metadata. Pin the registered file, then verify the reported path against
    // its own admission and the session before dispatch.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(expected)
        .ok()?;
    let m = file.metadata().ok()?;
    if !m.is_file() || m.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let mut path = [0u8; libc::PATH_MAX as usize];
    if !unsafe {
        noending_external_cli_record(
            worker.pid() as _,
            m.dev(),
            m.ino(),
            path.as_mut_ptr().cast(),
            path.len(),
        )
    } || !worker.is_live()
    {
        return None;
    }
    let reported = std::ffi::CStr::from_bytes_until_nul(&path).ok()?;
    Some(Record {
        path: expected.into(),
        dev: m.dev(),
        ino: m.ino(),
        reported: PathBuf::from(std::ffi::OsStr::from_bytes(reported.to_bytes())),
    })
}

enum CodexCall {
    Direct(PathBuf),
    Script,
}

fn live_turn(file: File, thread: &str, proof: &CodexTurn) -> CliResult<PathBuf> {
    match observed_call(file, thread, proof) {
        Some(CodexCall::Direct(cwd)) => Ok(cwd),
        Some(CodexCall::Script) => Err(codex_denied(
            "codex_script_wrapper",
            "Codex CLI 的本次记录只有通用脚本调用（如 functions.exec），无法独立核对内部 MCP 工具名和参数，未执行操作。请改用支持直接调用 MCP 工具的宿主，或在 NoEnding 内嵌终端接续原会话。",
        )),
        None => Err(pending()),
    }
}

// Bound reads even for a very large history. A partial line or a turn whose
// evidence is outside this window is insufficient, never a reason to guess.
fn observed_call(mut file: File, thread: &str, proof: &CodexTurn) -> Option<CodexCall> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let len = file.metadata().ok()?.len();
    let mut first = Vec::new();
    BufReader::new((&mut file).take(1024 * 1024))
        .read_until(b'\n', &mut first)
        .ok()?;
    let header: Value = serde_json::from_slice(&first).ok()?;
    if header["type"] != "session_meta" || header["payload"]["id"] != thread {
        return None;
    }
    let cwd = PathBuf::from(header["payload"]["cwd"].as_str()?);
    if !cwd.is_absolute() {
        return None;
    }
    let start = len.saturating_sub(LIMIT);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.take(len - start).read_to_end(&mut bytes).ok()?;
    if bytes.last() != Some(&b'\n') {
        return None;
    }
    let mut same_cwd = false;
    let mut call = None;
    let turn = proof.turn.to_string();
    // Walk backwards only to this turn. Older conversations are unrelated.
    for line in bytes.rsplit(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let row: Value = serde_json::from_slice(line).ok()?;
        let p = &row["payload"];
        match (row["type"].as_str()?, p["type"].as_str()) {
            ("event_msg", Some("task_started")) => {
                return if p["turn_id"] == turn && same_cwd {
                    call
                } else {
                    None
                };
            }
            ("event_msg", Some("task_complete" | "turn_aborted" | "task_aborted")) => return None,
            ("turn_context", _) => {
                if p["turn_id"] != turn
                    || Path::new(p["cwd"].as_str()?).canonicalize().ok()?
                        != cwd.canonicalize().ok()?
                {
                    return None;
                }
                same_cwd = true;
            }
            ("response_item", Some(kind @ ("function_call" | "custom_tool_call")))
                if p["call_id"] == proof.call =>
            {
                if call.is_some() || same_cwd {
                    return None;
                }
                // A wrapper is useful only for a negative diagnosis. Never parse
                // its input, infer an inner call ID or accept a tool name in text.
                if kind == "function_call"
                    && p["namespace"] == "mcp__noending_mailbox"
                    && p["name"] == proof.tool
                    && digest(serde_json::from_str(p["arguments"].as_str()?).ok()?)?
                        == proof.arguments
                {
                    call = Some(CodexCall::Direct(cwd.clone()));
                } else if (p["name"] == "exec"
                    && (p["namespace"] == "functions"
                        || (kind == "custom_tool_call" && p["namespace"].is_null())))
                    || (p["name"] == "functions.exec" && p["namespace"].is_null())
                {
                    call = Some(CodexCall::Script);
                } else {
                    return None;
                }
            }
            ("response_item", Some("function_call_output" | "custom_tool_call_output"))
                if p["call_id"] == proof.call =>
            {
                return None
            }
            _ => {}
        }
    }
    None
}

pub(in crate::external_session) struct Source {
    worker: ProcessIdentity,
    connector: ProcessIdentity,
    record: Record,
    cwd: PathBuf,
    proof: Turn,
}

impl Record {
    fn accepts(&self, home: &NoEndingHome, s: &Session) -> bool {
        admitted_path(home, s, &self.reported, &self.path)
    }

    fn open(&self) -> Option<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
            .ok()?;
        let m = file.metadata().ok()?;
        (m.is_file()
            && m.dev() == self.dev
            && m.ino() == self.ino
            && m.uid() == unsafe { libc::geteuid() })
        .then_some(file)
    }
}

fn agy_cwd(worker: &ProcessIdentity) -> Option<PathBuf> {
    let mut buf = [0u8; libc::PATH_MAX as usize];
    if !unsafe { noending_external_cli_cwd(worker.pid() as _, buf.as_mut_ptr().cast(), buf.len()) }
    {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(
        std::ffi::CStr::from_bytes_until_nul(&buf).ok()?.to_bytes(),
    )))
}

impl Turn {
    fn host(&self) -> ExternalHost {
        match self {
            Self::Codex(_) => ExternalHost::Codex,
            Self::Antigravity { .. } => ExternalHost::Antigravity,
        }
    }

    fn record_path(&self, id: &str) -> Option<PathBuf> {
        use crate::{adapters, platform::paths};
        if Uuid::parse_str(id).ok()?.to_string() != id {
            return None;
        }
        match self {
            Self::Codex(_) => {
                let root = paths::resolve_agent_data_dir(AgentTool::Codex)?
                    .canonicalize()
                    .ok()?;
                let active = adapters::codex::native_handoff_head(&root, id).ok()??;
                (active.starts_with(root.join("sessions")) && active.canonicalize().ok()? == active)
                    .then_some(active)
            }
            Self::Antigravity { artifacts } => {
                let root = paths::resolve_antigravity_cli_dir()?.canonicalize().ok()?;
                if artifacts != &root.join("brain").join(id) {
                    return None;
                }
                let db = root.join("conversations").join(format!("{id}.db"));
                (db.canonicalize().ok()? == db && db.symlink_metadata().ok()?.nlink() == 1)
                    .then_some(db)
            }
        }
    }
    fn cwd(&self, record: &Record, id: &str, worker: &ProcessIdentity) -> CliResult<PathBuf> {
        let file = record.open().ok_or_else(pending)?;
        match self {
            Self::Codex(turn) => live_turn(file, id, turn),
            Self::Antigravity { .. } => agy_cwd(worker).ok_or_else(pending),
        }
    }
}

pub(super) fn verify(
    host: ExternalHost,
    connector: ProcessIdentity,
    thread: &str,
    proof: Turn,
) -> CliResult<Source> {
    if proof.host() != host {
        return Err(denied());
    }
    let worker = signed_worker(host, &connector).ok_or_else(denied)?;
    let path = proof.record_path(thread).ok_or_else(denied)?;
    let record = recording(&worker, &path).ok_or_else(denied)?;
    // agy writes conversation_summaries asynchronously, after opening
    // the conversation database. Never infer a root from a missing row.
    if host == ExternalHost::Antigravity
        && !path
            .parent()
            .and_then(Path::parent)
            .is_some_and(|root| crate::adapters::antigravity::is_root_conversation(root, thread))
    {
        return Err(pending());
    }
    let cwd = proof.cwd(&record, thread, &worker)?;
    Ok(Source {
        worker,
        connector,
        record,
        cwd,
        proof,
    })
}

// A resumed embedded terminal can share a writable head with the official
// store. Never accept an arbitrary hard link as the registered source.
fn matches_projection(home: &NoEndingHome, s: &Session, native: &Path) -> bool {
    admitted_path(home, s, Path::new(&s.source_path), native)
}

fn admitted_path(home: &NoEndingHome, s: &Session, stored: &Path, native: &Path) -> bool {
    if stored == native {
        return true;
    }
    if s.agent != AgentTool::Codex
        || !crate::terminal::native_history::same_transcript(stored, native)
    {
        return false;
    }
    let Some(Ok(admission)) =
        crate::terminal::isolated_transcript(&home.root.join("terminal-state"), stored)
    else {
        return false;
    };
    admission.accepts(s.agent, &s.root_native_session_id, s.cwd.as_deref())
        && s.project_id.as_ref() == Some(&admission.project)
        && admission
            .resume_session
            .as_ref()
            .is_none_or(|id| id == &s.id)
}

impl Source {
    pub(in crate::external_session) fn discover(&self, db: &Db, id: &str) -> CliResult<()> {
        let agent = self.proof.host().tool();
        if !db
            .list_ingest_sources()?
            .iter()
            .filter(|s| s.agent == agent)
            .flat_map(crate::adapters::source_discovery_roots)
            .any(|p| {
                p.canonicalize()
                    .is_ok_and(|root| self.record.path.starts_with(root))
            })
        {
            return Err(denied());
        }
        if db.find_session_by_root_native_id(agent, id)?.is_none() {
            crate::ingestion::reconcile_native(db, agent, id, self.record.path.to_str(), &|_| {})?;
        }
        Ok(())
    }
    pub(in crate::external_session) fn confirm(
        &self,
        home: &NoEndingHome,
        db: &Db,
        s: &Session,
    ) -> CliResult<()> {
        let id = &s.root_native_session_id;
        let cwd = self.cwd.canonicalize().map_err(|_| denied())?;
        let registered = db
            .get_workspace_path(s.workspace_path_id.as_deref().ok_or_else(denied)?)?
            .ok_or_else(denied)?;
        if s.agent != self.proof.host().tool()
            || s.project_id.as_ref() != Some(&registered.project_id)
            || Path::new(&registered.canonical_path)
                .canonicalize()
                .ok()
                .as_ref()
                != Some(&cwd)
            || s.cwd
                .as_ref()
                .and_then(|p| Path::new(p).canonicalize().ok())
                .as_ref()
                != Some(&cwd)
            || !matches_projection(home, s, &self.record.path)
            || !self.record.accepts(home, s)
            || !recording(&self.worker, &self.record.path).is_some_and(|now| {
                now.dev == self.record.dev && now.ino == self.record.ino && now.accepts(home, s)
            })
            || signed_worker(self.proof.host(), &self.connector).as_ref() != Some(&self.worker)
            || self.proof.cwd(&self.record, id, &self.worker).ok().as_ref() != Some(&self.cwd)
        {
            return Err(denied());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent, cli::service::Service, external_session::ExternalSessions,
        session_control::TerminalIdentity, workspace::wiring::WorkspaceLayer,
    };
    use std::sync::Arc;

    #[test]
    fn signed_desktop_paths_never_enter_cli_verification() {
        let host = ExternalHost::Codex;
        assert!(standalone(host, Path::new("/opt/bin/codex")));
        assert!(!standalone(
            host,
            Path::new("/Applications/ChatGPT.app/Contents/MacOS/codex")
        ));
        assert!(!standalone(
            ExternalHost::Antigravity,
            Path::new("/opt/bin/codex")
        ));
        assert!(!standalone(host, Path::new("/opt/bin/node")));
        assert!(signed_worker(host, &ProcessIdentity::current().unwrap()).is_none());
    }

    #[test]
    fn codex_matches_only_a_pending_call_in_the_current_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let file = dir.join("record.jsonl");
        let id = Uuid::new_v4().to_string();
        let turn = Uuid::new_v4();
        let args = json!({"session":"self","limit":3});
        let meta = json!({"thread_id":id,"session_id":id,"turn_id":turn,"thread_source":"user"});
        let capture = |sess: &str, meta: &Value, args| {
            Turn::capture(&id, &json!(sess), meta, &json!("a"), "mailbox_list", args)
        };
        assert!(capture("other", &meta, args.clone()).is_none());
        assert!(capture(&id, &Value::Null, args.clone()).is_none());
        let mut child = meta.clone();
        child["thread_source"] = json!("subagent");
        assert!(capture(&id, &child, args.clone()).is_none());
        assert!(Turn::capture(
            &id,
            &json!(id),
            &meta,
            &Value::Null,
            "mailbox_list",
            args.clone()
        )
        .is_none());
        let Some(Turn::Codex(mut proof)) = capture(&id, &meta, args.clone()) else {
            panic!()
        };
        let rows = [
            json!({"type":"session_meta","payload":{"id":id,"cwd":dir}}),
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":turn}}),
            json!({"type":"turn_context","payload":{"turn_id":turn,"cwd":dir}}),
            json!({"type":"response_item","payload":{"type":"function_call","namespace":"mcp__noending_mailbox","name":"mailbox_list","arguments":args.to_string(),"call_id":"a"}}),
        ];
        let body = rows
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let check = |p: &CodexTurn| live_turn(File::open(&file).unwrap(), &id, p);
        fs::write(&file, format!("{body}\n")).unwrap();
        assert_eq!(check(&proof).unwrap(), dir);
        // Some clients record only a script runner. A script naming the
        // correct function is not evidence of a particular MCP invocation.
        let first = body.rsplit_once('\n').unwrap().0;
        let mut wrapper = json!({"type":"response_item","payload":{
            "type":"custom_tool_call","name":"exec","call_id":"a",
            "input":format!("await tools.mcp__noending_mailbox__mailbox_list({args})")
        }});
        for row in [
            &wrapper,
            &json!({"type":"response_item","payload":{"type":"function_call","namespace":"functions","name":"exec","call_id":"a"}}),
            &json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"functions.exec","call_id":"a"}}),
        ] {
            fs::write(&file, format!("{first}\n{row}\n")).unwrap();
            let refusal = check(&proof).unwrap_err();
            assert_eq!(refusal.code, "session_access_required");
            assert_eq!(
                refusal.details,
                Some(json!({"reason":"codex_script_wrapper"}))
            );
            assert!(refusal.message.contains("functions.exec"));
            assert!(!refusal.message.contains("mailbox_list"));
            assert!(!refusal.message.contains(dir.to_str().unwrap()));
        }
        let mut impostor = rows[3].clone();
        impostor["payload"]["type"] = json!("custom_tool_call");
        fs::write(&file, format!("{first}\n{impostor}\n")).unwrap();
        assert_eq!(check(&proof).unwrap_err().code, "pending_native_record");
        // A script elsewhere in the turn cannot explain a different pending call.
        wrapper["payload"]["call_id"] = json!("other");
        fs::write(&file, format!("{first}\n{wrapper}\n")).unwrap();
        assert_eq!(check(&proof).unwrap_err().code, "pending_native_record");
        // A direct call may arrive after the first probe. Keep its full checks.
        fs::write(&file, format!("{first}\n{wrapper}\n{}\n", rows[3])).unwrap();
        assert_eq!(check(&proof).unwrap(), dir);
        fs::write(&file, format!("{body}\n{wrapper}\n")).unwrap();
        assert_eq!(check(&proof).unwrap(), dir);
        // Never resolve two conflicting records for the same call ID.
        wrapper["payload"]["call_id"] = json!("a");
        fs::write(&file, format!("{body}\n{wrapper}\n")).unwrap();
        assert_eq!(check(&proof).unwrap_err().code, "pending_native_record");
        for extra in [
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"a"}}),
            json!({"type":"event_msg","payload":{"type":"turn_aborted"}}),
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":Uuid::new_v4()}}),
        ] {
            fs::write(&file, format!("{first}\n{wrapper}\n{extra}\n")).unwrap();
            assert_eq!(check(&proof).unwrap_err().code, "pending_native_record");
        }
        fs::write(&file, format!("{body}\n")).unwrap();
        proof.arguments = digest(json!({"session":"peer"})).unwrap();
        assert!(check(&proof).is_err());
        proof.arguments = digest(args).unwrap();
        for extra in [
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"a"}}),
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":Uuid::new_v4()}}),
            json!({"type":"event_msg","payload":{"type":"task_complete"}}),
        ] {
            fs::write(&file, format!("{body}\n{extra}\n")).unwrap();
            assert!(check(&proof).is_err());
        }
    }

    #[test]
    fn direct_codex_call_keeps_original_agents_cwd_after_archive_restoration() {
        use crate::workspace::vault;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        vault::mac::migrate(&home).unwrap();
        let agents = root.join("agents");
        let retired = root.join("vault/agents");
        let cwd = agents.join(Uuid::new_v4().to_string());
        fs::create_dir(&cwd).unwrap();
        fs::rename(&agents, &retired).unwrap();
        std::os::unix::fs::symlink("vault/agents", &agents).unwrap();
        let previous = cwd.canonicalize().unwrap();
        let thread = Uuid::new_v4().to_string();
        let proof = CodexTurn {
            turn: Uuid::new_v4(),
            call: "original".into(),
            tool: "session_identity".into(),
            arguments: digest(json!({})).unwrap(),
        };
        let file = root.join("record.jsonl");
        let verify = |context: &Path| {
            let rows = [
                json!({"type":"session_meta","payload":{"id":thread,"cwd":cwd}}),
                json!({"type":"event_msg","payload":{"type":"task_started","turn_id":proof.turn}}),
                json!({"type":"turn_context","payload":{"turn_id":proof.turn,"cwd":context}}),
                json!({"type":"response_item","payload":{"type":"function_call","namespace":"mcp__noending_mailbox","name":"session_identity","arguments":"{}","call_id":"original"}}),
            ];
            let mut data = String::new();
            for row in rows {
                data.push_str(&format!("{row}\n"));
            }
            fs::write(&file, data).unwrap();
            live_turn(File::open(&file).unwrap(), &thread, &proof)
        };
        assert_eq!(verify(&previous).unwrap(), cwd);
        vault::mac::migrate(&home).unwrap();
        assert_eq!(cwd.canonicalize().unwrap(), cwd);
        assert_eq!(verify(&cwd).unwrap(), cwd);
        assert!(verify(&previous).is_err());
        let other = agents.join(Uuid::new_v4().to_string());
        fs::create_dir(&other).unwrap();
        assert!(verify(&other).is_err());
    }

    #[test]
    fn embedded_head_returns_to_the_same_native_session_only_with_its_admission() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(base.join("ne").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let id = Uuid::new_v4().to_string();
        let sid = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                &id,
                None,
                base.to_str(),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        let mut session = db.get_session(&sid).unwrap().unwrap();
        session.project_id = Some("project".into());
        let stage = home
            .root
            .join("terminal-state")
            .join(Uuid::new_v4().to_string());
        let layout = format!("sessions/2026/12/13/rollout-2026-12-13T05-00-00-{id}.jsonl");
        let stored = stage.join("home/.codex").join(&layout);
        let native = base.join(".codex").join(&layout);
        for path in [&native, &stored] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        fs::write(&stored, "shared").unwrap();
        fs::hard_link(&stored, &native).unwrap();
        session.source_path = stored.to_string_lossy().into_owned();
        assert!(!matches_projection(&home, &session, &native));
        let admission = json!({"agent":"codex","native_id":id,"source":stored,"cwd":base,"project":"project","resume_session":sid});
        fs::write(
            stage.join(".noending-transcript.json"),
            admission.to_string(),
        )
        .unwrap();
        assert!(matches_projection(&home, &session, &native));
        let writer = OpenOptions::new().append(true).open(&native).unwrap();
        let record = recording(&ProcessIdentity::current().unwrap(), &native).unwrap();
        assert!(record.accepts(&home, &session));
        let mut alias = record.clone();
        alias.reported = stored.clone();
        assert!(alias.accepts(&home, &session));
        assert!(record.open().is_some());
        drop(writer);
        let mut wrong = session.clone();
        wrong.project_id = Some("other".into());
        assert!(!matches_projection(&home, &wrong, &native));
        let outside = base.join("other.jsonl");
        fs::hard_link(&stored, &outside).unwrap();
        alias.reported = outside.clone();
        assert!(!alias.accepts(&home, &session));
        wrong.source_path = outside.to_string_lossy().into_owned();
        assert!(!matches_projection(&home, &wrong, &native));
        fs::remove_file(&native).unwrap();
        fs::write(&native, "replacement").unwrap();
        assert!(record.open().is_none());
        assert!(!matches_projection(&home, &session, &native));
    }

    #[test]
    fn three_verified_entries_share_the_project_scope_and_see_dismissals() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(base.join("ne").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let roots = crate::skills::Roots {
            home: base.join("user"),
            codex: base.join("user/.codex"),
            claude: base.join("user/.claude"),
            pi: base.join("user/.pi/agent"),
            dsh: base.join("user/.dsh"),
        };
        let db = Arc::new(Db::open(&home.db_path).unwrap());
        let layer = WorkspaceLayer::new(&home);
        agent::prepare_preset_profiles(&db, &home, &layer, &roots).unwrap();
        let work = base.join("ordinary");
        fs::create_dir(&work).unwrap();
        let project = layer
            .projection()
            .ensure_path_outcome(&db.write(), work.to_str().unwrap())
            .unwrap()
            .unwrap()
            .path
            .project_id;
        let team = agent::list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let chief = team
            .positions
            .iter()
            .find(|p| p.kind == agent::TeamPositionKind::Chief)
            .unwrap();
        let owner = chief.members[0];
        let cwd = agent::directory(&home).join(owner.to_string());
        let path = crate::workspace::path_identity(cwd.to_str().unwrap());
        let id = Uuid::new_v4().to_string();
        let sid = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                &id,
                None,
                cwd.to_str(),
                Some(&path),
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        let external = ExternalSessions::new(db.clone(), home.clone());
        let identity = TerminalIdentity {
            session_id: Some(sid.clone()),
            identity_revision: 1,
            agent_id: Some(owner),
            launch_agent_id: Some(owner),
        };
        let embedded = Service::from_terminal_rpc(
            &home,
            db.clone(),
            "fixture".into(),
            Arc::new(move || Ok(identity.clone())),
        )
        .unwrap();
        let verify = |can_manage: bool| {
            let show = || {
                Command::SessionPermissions(crate::cli::authority::Permissions {
                    project: Some(project.clone()),
                    task: None,
                })
            };
            let expect = |r: CliResult<Value>| {
                let rights = r.unwrap();
                assert_eq!(rights["project"]["read_history"], true);
                assert_eq!(rights["project"]["manage"], can_manage);
            };
            expect(embedded.dispatch(show()));
            for cli in [false, true] {
                let s = external
                    .resolve_native_session(ExternalHost::Codex, id.clone(), cli)
                    .unwrap();
                assert_eq!(s.id, sid);
                expect(external.dispatch(
                    &home,
                    s.id,
                    show(),
                    None,
                    &mut false,
                    || {},
                    &|_| unreachable!(),
                ));
            }
        };
        verify(true);
        let team = agent::change_team(
            &db,
            &home,
            team.version,
            agent::TeamEdit::Dismiss {
                agent_id: owner,
                position_id: chief.role.version.id.parse().unwrap(),
            },
        )
        .unwrap();
        // Dismissal removes management but preserves ordinary project history.
        assert!(team.member_ids.contains(&owner));
        verify(false);
        // Execution by task ID remains available on all three transports.
        // Replaying the same request on another entry must not duplicate it.
        use crate::workspace::{task_items, workstream};
        let task =
            workstream::create_workstream(&db, "known task", "", std::slice::from_ref(&project))
                .unwrap();
        let item = task_items::create(
            &db,
            &task.id,
            task_items::CreateItem {
                title: "review".into(),
                description: None,
            },
        )
        .unwrap();
        let note = |text: &str| Command::AppendTaskItemNote {
            task: task.id.clone(),
            item_id: item.id.clone(),
            text: text.into(),
        };
        embedded
            .dispatch(Command::ExecuteOnce {
                request_id: "embedded".into(),
                command: Box::new(note("embedded")),
            })
            .unwrap();
        for (cli, entry) in [(false, "embedded"), (false, "desktop"), (true, "external")] {
            let s = external
                .resolve_native_session(ExternalHost::Codex, id.clone(), cli)
                .unwrap();
            external
                .dispatch(
                    &home,
                    s.id,
                    note(entry),
                    Some(entry),
                    &mut false,
                    || {},
                    &|_| unreachable!(),
                )
                .unwrap();
        }
        let saved = task_items::list(&db, &task.id).unwrap().pop().unwrap();
        assert_eq!(saved.details.len(), 3);
        for (entry, detail) in ["embedded", "desktop", "external"]
            .iter()
            .zip(saved.details)
        {
            assert!(detail.contains(&sid) && detail.ends_with(entry), "{detail}");
        }
        verify(false);
        assert!(external
            .resolve_native_session(ExternalHost::Antigravity, id, true)
            .is_err());
    }
}
