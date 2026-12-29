//! Read model metadata independently of conversation ingestion. Plain files are
//! searched backwards, and compressed rollouts are decoded once without seeking.
use super::{claude, codex, AgentTool, StableFile};
use crate::agent_runtime::AgentRuntimeOverrides as Runtime;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

pub(super) fn selection(model: &str, provider: Option<&str>) -> Option<Runtime> {
    fn usable(id: &str) -> bool {
        !matches!(id, "" | "unknown" | "synthetic")
            && !id.starts_with('-')
            && !id.contains(['<', '>'])
            && !id.chars().any(|c| c.is_control() || c.is_whitespace())
    }
    (usable(model) && provider.is_none_or(usable)).then(|| Runtime {
        model: Some(model.to_owned()),
        provider: provider.map(str::to_owned),
        effort: None,
    })
}

pub(super) fn transcript(agent: AgentTool, path: &Path, native: &str) -> Option<Runtime> {
    if agent == AgentTool::ClaudeCode && claude::subagent_member_identity(path).is_some() {
        return None;
    }
    let mut source = StableFile::open(path).ok()?;
    let result = if agent == AgentTool::Codex && path.extension().is_some_and(|ext| ext == "zst") {
        let decoder = zstd::stream::read::Decoder::new(&source.file).ok()?;
        let mut reader = BufReader::new(decoder);
        check_header(&mut reader, agent, native)?;
        let mut latest = None;
        let mut line = Vec::new();
        loop {
            line.clear();
            let len = reader
                .by_ref()
                .take(LIMIT + 1)
                .read_until(b'\n', &mut line)
                .ok()?;
            if len == 0 {
                break;
            }
            if len as u64 > LIMIT {
                if line.last() != Some(&b'\n') {
                    reader.skip_until(b'\n').ok()?;
                }
            } else if let Some(model) = codex_choice(&line, native) {
                latest = Some(model);
            }
        }
        latest
    } else {
        if agent != AgentTool::ClaudeCode {
            check_header(&mut BufReader::new(&source.file), agent, native)?;
        }
        let mut parent = None;
        newest(&mut source, |line| match agent {
            AgentTool::Codex => codex_choice(line, native),
            AgentTool::ClaudeCode => claude_choice(line, native),
            AgentTool::Pi => pi_choice(line, &mut parent),
            _ => None,
        })
    };
    source.validate().ok()?;
    result
}

const LIMIT: u64 = 8 * 1024 * 1024;

fn check_header(reader: &mut impl BufRead, agent: AgentTool, native: &str) -> Option<()> {
    for line in reader.take(LIMIT).split(b'\n').take(10) {
        let line = line.ok()?;
        if line.is_empty() {
            continue;
        }
        let row: Value = serde_json::from_slice(&line).ok()?;
        if agent == AgentTool::Pi {
            return (row["type"] == "session" && row["id"] == native).then_some(());
        }
        if row["type"] == "session_meta" {
            let p = &row["payload"];
            return (p["id"] == native
                && !codex::is_internal_source(p["thread_source"].as_str())
                && p["source"]["subagent"].is_null())
            .then_some(());
        }
    }
    None
}

// Do not interpret the fragment at a window boundary as a record. Include
// it in the next, larger read so a long tool result cannot split a model row.
fn newest(
    source: &mut StableFile,
    mut visit: impl FnMut(&[u8]) -> Option<Runtime>,
) -> Option<Runtime> {
    let mut end = source.observed.size;
    let mut window = 64 * 1024;
    while end > 0 && window <= LIMIT {
        let start = source.observed.size.saturating_sub(window);
        source.file.seek(SeekFrom::Start(start)).ok()?;
        let mut bytes = vec![0; (end - start) as usize];
        source.file.read_exact(&mut bytes).ok()?;
        let skip = if start == 0 {
            0
        } else {
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |i| i + 1)
        };
        if let Some(found) = bytes[skip..].rsplit(|b| *b == b'\n').find_map(&mut visit) {
            return Some(found);
        }
        end = start + skip as u64;
        window *= 2;
    }
    None
}

fn model_row(line: &[u8]) -> Option<Value> {
    let line = std::str::from_utf8(line).ok()?;
    if !line.contains("\"model\"") {
        return None;
    }
    serde_json::from_str(line).ok()
}

fn codex_choice(line: &[u8], native: &str) -> Option<Runtime> {
    let row = model_row(line)?;
    let p = &row["payload"];
    if p.get("thread_id").is_some_and(|id| id != native) {
        return None;
    }
    let model = match row["type"].as_str()? {
        "turn_context" => &p["model"],
        "event_msg" if p["type"] == "thread_settings_applied" => &p["thread_settings"]["model"],
        _ => return None,
    };
    selection(model.as_str()?, None)
}

fn claude_choice(line: &[u8], native: &str) -> Option<Runtime> {
    let row = model_row(line)?;
    let msg = &row["message"];
    if !claude::root_runtime_row(&row, native)
        || row["type"] != "assistant"
        || msg["role"] != "assistant"
    {
        return None;
    }
    selection(msg["model"].as_str()?, None)
}

// Pi resumes at the final entry. Only its ancestors belong to that branch.
// Reading just these fields skips arbitrary message contents and tool output.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PiEntry {
    id: String,
    parent_id: Option<String>,
    r#type: String,
    model_id: Option<String>,
    provider: Option<String>,
    message: Option<PiMessage>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PiMessage {
    role: String,
    provider: Option<String>,
    model: Option<String>,
    stop_reason: Option<String>,
    error_message: Option<String>,
}

fn pi_choice(line: &[u8], parent: &mut Option<String>) -> Option<Runtime> {
    let entry: PiEntry = serde_json::from_slice(line).ok()?;
    if entry.id.is_empty() || parent.as_ref().is_some_and(|id| *id != entry.id) {
        return None;
    }
    // An explicit null parent ends the branch, even if older siblings remain.
    *parent = Some(entry.parent_id.unwrap_or_default());
    match entry.r#type.as_str() {
        "model_change" => selection(entry.model_id.as_deref()?, Some(entry.provider.as_deref()?)),
        "message" => {
            let msg = entry.message?;
            if msg.role != "assistant"
                || matches!(msg.stop_reason.as_deref(), Some("error" | "aborted"))
                || msg.error_message.is_some()
            {
                return None;
            }
            selection(msg.model.as_deref()?, Some(msg.provider.as_deref()?))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::session_model;
    use serde_json::json;
    use std::fs;

    fn write(path: &Path, rows: &[Value]) {
        let data = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        if path.extension().is_some_and(|ext| ext == "zst") {
            fs::write(path, zstd::encode_all(data.as_bytes(), 1).unwrap()).unwrap();
        } else {
            fs::write(path, data).unwrap();
        }
    }

    #[test]
    fn codex_uses_the_latest_context_or_applied_setting_for_this_thread() {
        let dir = tempfile::tempdir().unwrap();
        let rows = [
            json!({"type":"session_meta","payload":{"id":"root","session_id":"joined","cwd":"/p"}}),
            json!({"type":"turn_context","payload":{"model":"one","effort":"high"}}),
            json!({"type":"event_msg","payload":{"type":"thread_settings_applied","thread_id":"root",
                "thread_settings":{"model":"two","model_provider_id":"not-a-cli-flag"}}}),
            json!({"type":"event_msg","payload":{"type":"thread_settings_applied","thread_id":"other",
                "thread_settings":{"model":"wrong"}}}),
            json!({"type":"response_item","payload":{"model":"text","content":"x".repeat(90000)}}),
            json!({"type":"turn_context","payload":{"model":"three"}}),
        ];
        for name in ["rollout-root.jsonl", "rollout-root.jsonl.zst"] {
            let path = dir.path().join(name);
            write(&path, &rows[..5]);
            let read = |id| session_model(AgentTool::Codex, &path, id);
            assert_eq!(read("root"), selection("two", None));
            assert!(read("joined").is_none());
            write(&path, &rows);
            assert_eq!(read("root"), selection("three", None));
            write(
                &path,
                &[
                    json!({"type":"session_meta","payload":{"id":"root","thread_source":"subagent"}}),
                    rows[1].clone(),
                ],
            );
            assert!(read("root").is_none());
        }
    }

    #[test]
    fn large_rollouts_do_not_consult_model_rows_beyond_the_tail_budget() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-large.jsonl");
        let mut file = fs::File::create(&path).unwrap();
        writeln!(
            file,
            r#"{{"type":"session_meta","payload":{{"id":"root"}}}}"#
        )
        .unwrap();
        writeln!(
            file,
            r#"{{"type":"turn_context","payload":{{"model":"old"}}}}"#
        )
        .unwrap();
        file.seek(SeekFrom::Current(LIMIT as i64 + 1)).unwrap();
        writeln!(file).unwrap();
        assert!(session_model(AgentTool::Codex, &path, "root").is_none());
        write!(
            file,
            r#"{{"type":"turn_context","payload":{{"model":"current"}}}}"#
        )
        .unwrap();
        assert_eq!(
            session_model(AgentTool::Codex, &path, "root"),
            selection("current", None)
        );
    }

    #[test]
    fn claude_requires_a_real_root_reply_and_ignores_incomplete_appends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("root.jsonl");
        let reply = json!({"type":"assistant","sessionId":"root","isSidechain":false,
            "message":{"role":"assistant","model":"claude-real"}});
        let mut rows = vec![reply.clone()];
        for (field, value) in [
            ("isSidechain", json!(true)),
            ("agentId", json!("child")),
            ("isApiErrorMessage", json!(true)),
            ("sessionId", json!("other")),
            ("isMeta", json!(true)),
            ("isVisibleInTranscriptOnly", json!(true)),
            ("isCompactSummary", json!(true)),
        ] {
            let mut row = reply.clone();
            row[field] = value;
            row["message"]["model"] = json!("wrong");
            rows.push(row);
        }
        for model in ["<synthetic>", "unknown", "--help", "bad\nvalue"] {
            let mut row = reply.clone();
            row["message"]["model"] = json!(model);
            rows.push(row);
        }
        write(&path, &rows);
        use std::io::Write;
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"\n{\"type\":")
            .unwrap();
        let read = |path: &Path| session_model(AgentTool::ClaudeCode, path, "root");
        assert_eq!(read(&path), selection("claude-real", None));
        let child = dir.path().join("root/subagents/agent-child.jsonl");
        fs::create_dir_all(child.parent().unwrap()).unwrap();
        fs::copy(&path, &child).unwrap();
        assert!(read(&child).is_none());
        assert!(session_model(AgentTool::ClaudeCode, &path, "missing").is_none());
    }

    #[test]
    fn pi_follows_the_selected_branch_and_preserves_the_provider_pair() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pi.jsonl");
        let rows = [
            json!({"type":"session","id":"root","version":3}),
            json!({"type":"model_change","id":"a","parentId":null,"provider":"p","modelId":"chosen"}),
            json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","provider":"q","model":"actual","stopReason":"stop"}}),
            json!({"type":"message","id":"c","parentId":"a","message":{"role":"user","content":"branch"}}),
            json!({"type":"message","id":"d","parentId":"c","message":{"role":"assistant","provider":"q","model":"failed","stopReason":"error"}}),
            json!({"type":"model_change","id":"e","parentId":"d","provider":"third","modelId":"selected"}),
            json!({"type":"message","id":"f","parentId":null,"message":{"role":"user"}}),
        ];
        let read = || session_model(AgentTool::Pi, &path, "root");
        write(&path, &rows[..3]);
        assert_eq!(read(), selection("actual", Some("q")));
        write(&path, &rows[..5]);
        assert_eq!(read(), selection("chosen", Some("p")));
        write(&path, &rows[..6]);
        assert_eq!(read(), selection("selected", Some("third")));
        assert!(session_model(AgentTool::Pi, &path, "other").is_none());
        write(&path, &rows);
        assert!(read().is_none());
    }
}
