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
    Antigravity { artifacts: PathBuf },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

enum CodexCall {
    Direct(PathBuf),
    Script,
}

pub(super) fn live_turn(file: File, thread: &str, proof: &CodexTurn) -> CliResult<PathBuf> {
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
                    && p["namespace"]
                        .as_str()
                        .and_then(|ns| ns.strip_prefix("mcp__"))
                        == Some(super::MCP_SERVER)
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

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use crate::workspace::home::NoEndingHome;
    use std::fs;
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
