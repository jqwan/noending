//! Claude Code closes its JSONL between appends. Its signed process publishes
//! a per-PID session record and attaches a tool-use ID to each MCP request.
use super::{denied, pending, worker_cwd, CliResult, ProcessIdentity, Record};
use crate::{domain::AgentTool, platform::paths};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Activity {
    pid: u32,
    #[serde(rename = "sessionId")]
    pub id: String,
    pub cwd: PathBuf,
    started_at: u64,
    kind: String,
}

fn root() -> Option<PathBuf> {
    paths::resolve_agent_data_dir(AgentTool::ClaudeCode)?
        .canonicalize()
        .ok()
}

fn regular(path: &Path) -> Option<File> {
    if path.canonicalize().ok()? != path {
        return None;
    }
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let m = f.metadata().ok()?;
    (m.is_file() && m.uid() == unsafe { libc::geteuid() } && m.nlink() == 1).then_some(f)
}

pub(super) fn loaded(id: &str) -> bool {
    let Some(dir) = root().and_then(|r| fs::read_dir(r.join("sessions")).ok()) else {
        return false;
    };
    dir.flatten().any(|entry| {
        let Some(worker) = entry
            .path()
            .file_stem()
            .and_then(|n| n.to_str())
            .and_then(|s| s.parse().ok())
            .and_then(ProcessIdentity::for_pid)
        else {
            return false;
        };
        state(&worker).is_ok_and(|s| s.id == id)
    })
}

fn state(worker: &ProcessIdentity) -> CliResult<Activity> {
    let path = root()
        .ok_or_else(denied)?
        .join("sessions")
        .join(format!("{}.json", worker.pid()));
    let file = regular(&path).ok_or_else(pending)?;
    if file.metadata().map_err(|_| denied())?.len() > 65536 {
        return Err(denied());
    }
    let state: Activity = serde_json::from_reader(file.take(65537)).map_err(|_| pending())?;
    if state.pid != worker.pid()
        || state.kind != "interactive"
        || !worker.is_live()
        || !Uuid::parse_str(&state.id).is_ok_and(|id| id.to_string() == state.id)
        || !state.cwd.is_absolute()
        || state.started_at < worker.started_millis().saturating_sub(1000)
        || state.started_at > worker.started_millis() + 60000
    {
        return Err(denied());
    }
    Ok(state)
}

pub(super) fn active(worker: &ProcessIdentity) -> CliResult<Activity> {
    let state = state(worker)?;
    if state.cwd.canonicalize().map_err(|_| denied())?
        != worker_cwd(worker)
            .and_then(|p| p.canonicalize().ok())
            .ok_or_else(denied)?
    {
        return Err(denied());
    }
    Ok(state)
}

pub(super) fn transcript(active: &Activity) -> CliResult<Record> {
    let projects = root().ok_or_else(denied)?.join("projects");
    let name = format!("{}.jsonl", active.id);
    // Only a top-level project transcript is eligible. Never follow a
    // subagent path or choose a winner among duplicate roots.
    let mut found = None;
    for entry in fs::read_dir(projects).map_err(|_| pending())? {
        let entry = entry.map_err(|_| denied())?;
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = entry.path().join(&name);
        if !path.try_exists().map_err(|_| denied())? {
            continue;
        }
        if found.is_some() {
            return Err(denied());
        }
        let f = regular(&path).ok_or_else(denied)?;
        let m = f.metadata().map_err(|_| denied())?;
        found = Some(Record {
            reported: path.clone(),
            path,
            dev: m.dev(),
            ino: m.ino(),
        });
    }
    found.ok_or_else(pending)
}

pub(super) fn check(
    mut file: File,
    active: &Activity,
    call: &str,
    tool: &str,
    args: &[u8; 32],
    started: u64,
) -> CliResult<()> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let meta = file.metadata().map_err(|_| denied())?;
    if meta.nlink() != 1 {
        return Err(denied());
    }
    let offset = meta.len().saturating_sub(LIMIT);
    file.seek(SeekFrom::Start(offset)).map_err(|_| denied())?;
    let mut lines = BufReader::new(file.take(LIMIT)).split(b'\n');
    if offset > 0 {
        lines.next();
    }
    let mut matched_message: Option<String> = None;
    for line in lines {
        let line = line.map_err(|_| denied())?;
        if line.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_slice(&line).map_err(|_| pending())?;
        if !matches!(v["type"].as_str(), Some("user" | "assistant")) {
            continue;
        }
        let content = &v["message"]["content"];
        let blocks = content.as_array().map(Vec::as_slice).unwrap_or_default();
        if v["type"] == "user" {
            if matched_message.is_some()
                && (blocks.is_empty()
                    || blocks
                        .iter()
                        .any(|b| b["type"] != "tool_result" || b["tool_use_id"] == call))
            {
                return Err(denied());
            }
            continue;
        }
        let message = v["message"]["id"].as_str().unwrap_or_default();
        if matched_message
            .as_deref()
            .is_some_and(|prev| prev.is_empty() || prev != message)
        {
            return Err(denied());
        }
        for b in blocks
            .iter()
            .filter(|b| b["type"] == "tool_use" && b["id"] == call)
        {
            let timestamp = v["timestamp"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|t| t.timestamp_millis())
                .ok_or_else(denied)?;
            let cwd = v["cwd"]
                .as_str()
                .and_then(|s| Path::new(s).canonicalize().ok())
                .ok_or_else(denied)?;
            if matched_message.is_some()
                || v["isSidechain"] != false
                || !v["agentId"].is_null()
                || timestamp > chrono::Utc::now().timestamp_millis() + 1000
                || v["sessionId"] != active.id
                || v["message"]["role"] != "assistant"
                || timestamp < started.saturating_sub(1000) as i64
                || cwd != active.cwd.canonicalize().map_err(|_| denied())?
                || b["name"] != tool
                || !b["input"].is_object()
                || crate::external_session::turn::digest(b["input"].clone()).as_ref() != Some(args)
            {
                return Err(denied());
            }
            matched_message = Some(message.to_owned());
        }
    }
    if matched_message.is_some() {
        Ok(())
    } else {
        Err(pending())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn only_the_pending_call_on_the_current_root_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let now = chrono::Utc::now();
        let session = Activity {
            pid: 1,
            id: Uuid::new_v4().to_string(),
            cwd: tmp.path().canonicalize().unwrap(),
            started_at: now.timestamp_millis() as u64,
            kind: "interactive".into(),
        };
        let tool = "mcp__noending__mailbox_list";
        let args = crate::external_session::turn::digest(json!({"limit":3})).unwrap();
        let row = json!({"type":"assistant", "isSidechain":false, "sessionId":session.id,
        "cwd":session.cwd,"timestamp":now.to_rfc3339(),
        "message":{"role":"assistant","id":"m","content":[
            {"type":"tool_use","id":"one","name":tool,"input":{"limit":3}}
        ]}});
        let accepted = |rows: &[Value]| {
            let mut file = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
            for r in rows {
                writeln!(file, "{r}").unwrap();
            }
            check(
                file.reopen().unwrap(),
                &session,
                "one",
                tool,
                &args,
                session.started_at,
            )
            .is_ok()
        };
        assert!(accepted(std::slice::from_ref(&row)));
        for (field, val) in [
            ("/sessionId", json!(Uuid::new_v4().to_string())),
            ("/cwd", json!("/")),
            ("/isSidechain", json!(true)),
            ("/timestamp", json!("2000-01-01T00:00:00Z")),
            ("/message/content/0/id", json!("two")),
            (
                "/message/content/0/name",
                json!("mcp__noending__mailbox_read"),
            ),
            ("/message/content/0/input/limit", json!(4)),
        ] {
            let mut other = row.clone();
            *other.pointer_mut(field).unwrap() = val;
            assert!(!accepted(&[other]), "{field}");
        }
        let result = |id: &str| json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id}]}});
        assert!(accepted(&[row.clone(), result("two")]));
        for next in [
            row.clone(),
            result("one"),
            json!({"type":"user","message":{"content":"next"}}),
            json!({"type":"assistant","message":{"id":"next"}}),
        ] {
            assert!(!accepted(&[row.clone(), next]));
        }
    }

    #[test]
    fn activity_evidence_cannot_be_redirected_or_shared() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let path = root.join("active.json");
        fs::write(&path, "{}").unwrap();
        assert!(regular(&path).is_some());
        let link = root.join("other.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(regular(&link).is_none());
        fs::hard_link(&path, root.join("duplicate.json")).unwrap();
        assert!(regular(&path).is_none());
    }
}
