//! Per-request MCP evidence shared by the Windows and macOS verifiers.
use super::{CliError, CliResult, ExternalHost};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use uuid::Uuid;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Turn {
    Codex(CodexTurn),
    #[cfg(target_os = "macos")]
    ClaudeCode {
        call: String,
        tool: String,
        arguments: [u8; 32],
    },
    Antigravity {
        artifacts: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodexTurn {
    turn: Uuid,
    call: String,
    // For a nested MCP invocation Codex assigns the child a new exec-UUID.
    // The signed host also supplies the ID of the enclosing rollout item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exec_item: Option<String>,
    tool: String,
    arguments: [u8; 32],
}

pub(super) fn digest(mut args: Value) -> Option<[u8; 32]> {
    args.sort_all_objects();
    Some(Sha256::digest(serde_json::to_vec(&args).ok()?).into())
}

impl Turn {
    #[cfg(target_os = "macos")]
    pub(crate) fn claude(call: &str, tool: &str, args: Value) -> Option<Self> {
        if call.is_empty() || call.len() > 256 {
            return None;
        }
        Some(Self::ClaudeCode {
            call: call.into(),
            tool: format!("mcp__noending__{tool}"),
            arguments: digest(args)?,
        })
    }

    pub(crate) fn capture(
        thread: &str,
        session: &Value,
        meta: &Value,
        call: &Value,
        item: Option<&Value>,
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
        let exec_item = if let Some(child) = call.strip_prefix("exec-") {
            let key = Uuid::parse_str(child).ok()?;
            let item = item?.as_str()?;
            if key.to_string() != child
                || key.get_version_num() != 4
                || !item.starts_with("ctc_")
                || !(20..=256).contains(&item.len())
                || !item
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return None;
            }
            Some(item.to_owned())
        } else {
            None
        };
        Some(Self::Codex(CodexTurn {
            turn: Uuid::parse_str(meta["turn_id"].as_str()?).ok()?,
            call: call.into(),
            exec_item,
            tool: tool.into(),
            arguments: digest(args)?,
        }))
    }
}

pub(super) fn pending() -> CliError {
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
        "Codex CLI 缺少一致的根会话、轮次或调用标识。脚本调用还需要宿主提供 itemId。请在原生主会话中重试，或在 NoEnding 内嵌终端接续原会话。",
    )
}

pub(super) fn record_timeout(host: ExternalHost) -> CliError {
    if host == ExternalHost::Codex {
        return codex_denied(
            "codex_native_call_unverified",
            "当前轮次没有匹配的进行中调用，未执行操作。请核对 Codex CLI 是否已更新转录和连接器，或在 NoEnding 内嵌终端接续原会话。",
        );
    }
    CliError::new(
        "session_access_required",
        "原生会话记录未就绪或本次工具调用与记录不匹配，未执行操作。",
    )
}

enum CodexCall {
    Verified(PathBuf),
    Script,
}

pub(super) fn live_turn(file: File, thread: &str, proof: &CodexTurn) -> CliResult<PathBuf> {
    match observed_call(file, thread, proof) {
        Some(CodexCall::Verified(cwd)) => Ok(cwd),
        Some(CodexCall::Script) => Err(codex_denied(
            "codex_script_wrapper",
            "Codex CLI 的 functions.exec 记录缺少可核对的外层调用标识，未执行操作。请使用提供 itemId 的宿主或在 NoEnding 内嵌终端接续原会话。",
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
    if proof.exec_item.is_some()
        && (header["payload"]
            .get("session_id")
            .is_some_and(|id| id != thread)
            || header["payload"]
                .get("thread_source")
                .is_some_and(|source| source != "user"))
    {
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
    let mut outer = None;
    let mut seen_calls = std::collections::HashSet::new();
    // Walk backwards only to this turn. Older conversations are unrelated.
    for line in bytes.rsplit(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let row: Value = serde_json::from_slice(line).ok()?;
        let p = &row["payload"];
        let kind = (row["type"].as_str()?, p["type"].as_str());
        if let Some(item) = &proof.exec_item {
            // This channel is only reached through the verified connector and
            // its paired host pipes. The request gives the actual operation.
            // Never parse script text as evidence of a tool call.
            match kind {
                ("event_msg", Some("task_started")) | ("turn_context", _) => {
                    if p["root_turn_id"] != turn {
                        return None;
                    }
                }
                (
                    "response_item",
                    Some(
                        "custom_tool_call"
                        | "function_call"
                        | "custom_tool_call_output"
                        | "function_call_output",
                    ),
                ) => {
                    let id = p.get("call_id").and_then(Value::as_str)?;
                    if id == proof.call || outer.as_deref() == Some(id) {
                        return None;
                    }
                    if p["id"] == item.as_str() {
                        if same_cwd
                            || call.is_some()
                            || seen_calls.contains(id)
                            || kind.1 != Some("custom_tool_call")
                            || p["name"] != "exec"
                            || !p["namespace"].is_null()
                            || !id.starts_with("call_")
                            || id.len() <= 5
                            || p["internal_chat_message_metadata_passthrough"]["turn_id"] != turn
                        {
                            return None;
                        }
                        outer = Some(id.to_owned());
                        call = Some(CodexCall::Verified(cwd.clone()));
                    }
                    // Reading backwards, an output already seen closes its call.
                    seen_calls.insert(id.to_owned());
                    continue;
                }
                _ => {}
            }
        }
        match kind {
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
                // A direct request cannot fall back to a same-ID script.
                if kind == "function_call"
                    && p["namespace"]
                        .as_str()
                        .and_then(|ns| ns.strip_prefix("mcp__"))
                        == Some(super::MCP_SERVER)
                    && p["name"] == proof.tool
                    && digest(serde_json::from_str(p["arguments"].as_str()?).ok()?)?
                        == proof.arguments
                {
                    call = Some(CodexCall::Verified(cwd.clone()));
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

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use crate::workspace::home::NoEndingHome;
    use std::fs;
    #[test]
    fn nested_calls_require_the_exact_live_item_of_the_verified_root_session() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let file = dir.join("record.jsonl");
        let thread = Uuid::new_v4().to_string();
        let turn = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        let item = format!("ctc_{}", Uuid::new_v4().simple());
        let meta =
            json!({"thread_id":thread,"session_id":thread,"turn_id":turn,"thread_source":"user"});
        let capture = |m: &Value, child: &str, item: Option<&Value>| {
            Turn::capture(
                &thread,
                &json!(thread),
                m,
                &json!(child),
                item,
                "mailbox_list",
                json!({}),
            )
        };
        let child = format!("exec-{}", Uuid::new_v4());
        let outer = "call_outer";
        let key = json!(item);
        for invalid in [
            None,
            Some(&Value::Null),
            Some(&json!("call_outer")),
            Some(&json!("../session")),
        ] {
            assert!(capture(&meta, &child, invalid).is_none());
        }
        assert!(capture(&meta, "exec-forged", Some(&key)).is_none());
        for field in ["session_id", "thread_id", "thread_source"] {
            let mut wrong = meta.clone();
            wrong[field] = json!(other);
            assert!(capture(&wrong, &child, Some(&key)).is_none());
        }
        let Some(Turn::Codex(proof)) = capture(&meta, &child, Some(&key)) else {
            panic!()
        };
        let rows = vec![
            json!({"type":"session_meta","payload":{"id":thread,"session_id":thread,"thread_source":"user","cwd":dir}}),
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":turn,"root_turn_id":turn}}),
            json!({"type":"turn_context","payload":{"turn_id":turn,"root_turn_id":turn,"cwd":dir}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec",
                "id":item,"call_id":outer,"internal_chat_message_metadata_passthrough":{"turn_id":turn},
                "input":"opaque user-controlled script"}}),
        ];
        let check = |events: &[Value], proof: &CodexTurn| {
            let mut body = events
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            body.push('\n');
            fs::write(&file, body).unwrap();
            live_turn(File::open(&file).unwrap(), &thread, proof)
        };
        assert_eq!(check(&rows, &proof).unwrap(), dir);
        // Two real MCP calls in one script use different child IDs.
        let second = format!("exec-{}", Uuid::new_v4());
        let Some(Turn::Codex(second)) = capture(&meta, &second, Some(&key)) else {
            panic!()
        };
        assert_eq!(check(&rows, &second).unwrap(), dir);
        for (index, field, value) in [
            (0, "id", json!(other)),
            (0, "session_id", json!(other)),
            (0, "thread_source", json!("subagent")),
            (1, "turn_id", json!(other)),
            (1, "root_turn_id", json!(other)),
            (2, "turn_id", json!(other)),
            (2, "root_turn_id", json!(other)),
            (2, "cwd", json!(dir.parent().unwrap())),
            (3, "id", json!("ctc_another_item")),
            (3, "name", json!("other")),
            (3, "type", json!("function_call")),
            (3, "namespace", json!("mcp__other")),
            (3, "call_id", json!(child)),
            (
                3,
                "internal_chat_message_metadata_passthrough",
                json!({"turn_id":other}),
            ),
        ] {
            let mut altered = rows.clone();
            altered[index]["payload"][field] = value;
            assert!(check(&altered, &proof).is_err(), "{index} {field}");
        }
        let mut forged = rows.clone();
        forged[3]["payload"]["id"] = json!("ctc_different");
        forged[3]["payload"]["input"] =
            json!(format!("// {item} tools.mcp__noending__mailbox_list({{}})"));
        assert!(check(&forged, &proof).is_err());
        let mut parallel = rows.clone();
        parallel.push(json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"call_different"}}));
        assert!(check(&parallel, &proof).is_ok());
        for extra in [
            rows[3].clone(),
            json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":outer,"id":"ctc_x"}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":outer}}),
            json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":turn}}),
            json!({"type":"event_msg","payload":{"type":"turn_aborted"}}),
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":other}}),
        ] {
            parallel.push(extra);
            assert!(check(&parallel, &proof).is_err());
            parallel.pop();
        }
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
            Turn::capture(
                &id,
                &json!(sess),
                meta,
                &json!("a"),
                None,
                "mailbox_list",
                args,
            )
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
            None,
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
            json!({"type":"response_item","payload":{"type":"function_call","namespace":"mcp__noending","name":"mailbox_list","arguments":args.to_string(),"call_id":"a"}}),
        ];
        let body = rows
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let check = |p: &CodexTurn| live_turn(File::open(&file).unwrap(), &id, p);
        fs::write(&file, format!("{body}\n")).unwrap();
        assert_eq!(check(&proof).unwrap(), dir);
        for other in ["mcp__noending_mailbox", "mcp__other", "noending"] {
            fs::write(&file, format!("{}\n", body.replace("mcp__noending", other))).unwrap();
            assert!(check(&proof).is_err());
        }
        // Some clients record only a script runner. A script naming the
        // correct function is not evidence of a particular MCP invocation.
        let first = body.rsplit_once('\n').unwrap().0;
        let mut wrapper = json!({"type":"response_item","payload":{
            "type":"custom_tool_call","name":"exec","call_id":"a",
            "input":format!("await tools.mcp__noending__mailbox_list({args})")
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
    #[cfg(target_os = "macos")]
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
            exec_item: None,
            tool: "session_identity".into(),
            arguments: digest(json!({})).unwrap(),
        };
        let file = root.join("record.jsonl");
        let verify = |context: &Path| {
            let rows = [
                json!({"type":"session_meta","payload":{"id":thread,"cwd":cwd}}),
                json!({"type":"event_msg","payload":{"type":"task_started","turn_id":proof.turn}}),
                json!({"type":"turn_context","payload":{"turn_id":proof.turn,"cwd":context}}),
                json!({"type":"response_item","payload":{"type":"function_call","namespace":"mcp__noending","name":"session_identity","arguments":"{}","call_id":"original"}}),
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
}
