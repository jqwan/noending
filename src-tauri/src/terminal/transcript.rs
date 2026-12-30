//! Validate the selected transcript independently of the way the host
//! selects it (native stores, legacy links, or pinned handles).
use crate::{
    adapters::codex::HistoryBase,
    domain::AgentTool,
    error::{other, Result},
};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

pub(super) fn same_directory(actual: &str, expected: &str) -> bool {
    #[cfg(windows)]
    {
        // A Win32 handle may return a verbatim path for an ordinary drive path.
        use crate::workspace::is_within;
        is_within(actual, expected) && is_within(expected, actual)
    }
    #[cfg(not(windows))]
    {
        actual == expected
    }
}

pub(super) fn checked_transcript(
    file: &File,
    tool: AgentTool,
    id: &str,
    cwd: Option<&str>,
    previous: &[String],
    require_root: bool,
) -> Result<Option<HistoryBase>> {
    if !file.metadata()?.is_file() {
        return Err(other("会话记录必须是普通文件。"));
    }
    check_reader(file, tool, id, cwd, previous, require_root)
}

const HEADER_LIMIT: u64 = 4 * 1024 * 1024;

fn check_reader(
    input: impl Read,
    tool: AgentTool,
    id: &str,
    cwd: Option<&str>,
    previous: &[String],
    require_root: bool,
) -> Result<Option<HistoryBase>> {
    let known_cwd = |value: &serde_json::Value| {
        value.as_str().is_some_and(|raw| {
            cwd.is_some_and(|expected| same_directory(raw, expected))
                || previous.iter().any(|old| same_directory(raw, old))
        })
    };
    let mut reader = BufReader::new(input.take(HEADER_LIMIT));
    let mut bytes = Vec::new();
    for _ in 0..32 {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        let Ok(line) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        if tool == AgentTool::Pi {
            if line["type"] == "session"
                && line["id"].as_str() == Some(id)
                && cwd.is_some()
                && known_cwd(&line["cwd"])
            {
                return Ok(None);
            }
            break;
        }
        if tool == AgentTool::Codex && line["type"] == "session_meta" {
            let meta = &line["payload"];
            if require_root
                && (crate::adapters::codex::is_internal_source(meta["thread_source"].as_str())
                    || !known_cwd(&meta["cwd"]))
            {
                return Err(other("Codex 记录不是当前目录下的主会话。"));
            }
            if cwd.is_some() && meta.get("cwd").is_some_and(|v| !known_cwd(v)) {
                return Err(other("Codex 记录的工作目录与原会话不一致。"));
            }
            if meta["id"].as_str().or_else(|| meta["session_id"].as_str()) == Some(id) {
                let base: Option<HistoryBase> =
                    serde_json::from_value(meta["history_base"].clone())?;
                if let Some(base) = &base {
                    if line["ordinal"]
                        .as_u64()
                        .is_some_and(|n| n != base.end_ordinal_exclusive)
                    {
                        return Err(other("Codex 当前版本的起始序号与历史引用不一致。"));
                    }
                }
                return Ok(base);
            }
            break;
        }
        if tool == AgentTool::ClaudeCode {
            if let Some(session) = line["sessionId"].as_str() {
                if require_root {
                    if session != id || line["isSidechain"].as_bool() == Some(true) {
                        break;
                    }
                    if line.get("cwd").is_none() {
                        continue;
                    }
                }
                if cwd.is_some() && line.get("cwd").is_some_and(|v| !known_cwd(v)) {
                    return Err(other("Claude Code 记录的工作目录与原会话不一致。"));
                }
                if session == id {
                    return Ok(None);
                }
                break;
            }
        }
    }
    Err(other("会话记录的原生 ID 与当前会话不符。"))
}

/// Codex replaces a compressed head with a writable sibling on resume.
/// Remember the decoded bytes, not just the shared thread ID: other pages
/// of this thread can have the same header. Never unpack into the live store.
#[derive(Clone)]
pub(super) struct CodexArchive {
    len: u64,
    digest: [u8; 32],
}

impl CodexArchive {
    // Prefilter work candidates without hashing their history. The launch
    // subsequently validates the full archive, project and current head.
    pub(super) fn check_candidate(path: &Path, id: &str) -> Result<()> {
        let input = zstd::stream::read::Decoder::new(File::open(path)?)?;
        check_reader(input, AgentTool::Codex, id, None, &[], false).map(|_| ())
    }

    pub(super) fn inspect(
        file: &File,
        id: &str,
        cwd: Option<&str>,
        previous: &[String],
    ) -> Result<Self> {
        if !file.metadata()?.is_file() {
            return Err(other("Codex 压缩会话必须是普通文件。"));
        }
        let mut input = zstd::stream::read::Decoder::new(file)?;
        let mut header = Vec::new();
        input.by_ref().take(HEADER_LIMIT).read_to_end(&mut header)?;
        check_reader(header.as_slice(), AgentTool::Codex, id, cwd, previous, true)?;
        let mut hash = Sha256::new();
        hash.update(&header);
        let len = header.len() as u64 + std::io::copy(&mut input, &mut hash)?;
        Ok(Self {
            len,
            digest: hash.finalize().into(),
        })
    }

    pub(super) fn matches(&self, mut file: &File) -> Result<bool> {
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::Start(0))?;
        let mut hash = Sha256::new();
        let n = std::io::copy(&mut file.take(self.len), &mut hash)?;
        Ok(n == self.len && <[u8; 32]>::from(hash.finalize()) == self.digest)
    }
}

pub(super) fn compressed_head(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".jsonl.zst"))
}

#[cfg(any(windows, test))]
pub(crate) fn check_header(
    file: &File,
    tool: AgentTool,
    id: &str,
    cwd: Option<&str>,
    previous: &[String],
) -> Result<()> {
    checked_transcript(file, tool, id, cwd, previous, cfg!(windows)).map(|_| ())
}

pub(super) fn is_layout(path: &Path, tool: AgentTool, id: &str) -> bool {
    if uuid::Uuid::parse_str(id).is_err() {
        return false;
    }
    let plain;
    let path = if tool == AgentTool::Codex && compressed_head(path) {
        plain = path.with_extension("");
        plain.as_path()
    } else {
        path
    };
    let parts: Vec<_> = path
        .components()
        .map(|c| c.as_os_str().to_str().unwrap_or(""))
        .collect();
    match (tool, parts.as_slice()) {
        (AgentTool::ClaudeCode, ["projects", project, file]) => {
            !project.is_empty() && *file == format!("{id}.jsonl")
        }
        (AgentTool::Codex, ["sessions", year, month, day, file]) => {
            chrono::NaiveDate::parse_from_str(&format!("{year}-{month}-{day}"), "%Y-%m-%d").is_ok()
                && simple_rollout(file, id)
        }
        (AgentTool::Codex, ["archived_sessions", file]) => simple_rollout(file, id),
        _ => false,
    }
}

pub(super) fn simple_rollout(file: &str, id: &str) -> bool {
    let Some(stem) = file
        .strip_prefix("rollout-")
        .and_then(|name| name.strip_suffix(".jsonl"))
    else {
        return false;
    };
    let Some((time, ids)) = stem.split_once(&format!("-{id}")) else {
        return false;
    };
    (ids.is_empty()
        || ids
            .strip_prefix('_')
            .is_some_and(|version| uuid::Uuid::parse_str(version).is_ok()))
        && chrono::NaiveDateTime::parse_from_str(time, "%Y-%m-%dT%H-%M-%S").is_ok()
}

// Claude's custom-title and Pi's session_info are native metadata entries.
// Opening a Pi RPC session to rename it can also change the thinking level.
// Only append a name to a verified, idle local transcript. Never reserialize
// existing history or create a file when the original has moved.
pub(crate) fn rename_idle_transcript(s: &crate::domain::Session, name: &str) -> Result<()> {
    let root = crate::platform::paths::resolve_agent_data_dir(s.agent)
        .ok_or_else(|| other("未找到原生会话目录"))?;
    append_title(
        &root,
        Path::new(&s.source_path),
        s.agent,
        &s.root_native_session_id,
        s.cwd.as_deref(),
        name,
    )
}

fn append_title(
    root: &Path,
    path: &Path,
    tool: AgentTool,
    id: &str,
    cwd: Option<&str>,
    name: &str,
) -> Result<()> {
    use serde_json::{json, Value};
    use std::io::{Seek, SeekFrom, Write};
    let invalid = || other("无法核实原生会话文件，已取消改名");
    let canonical = path.canonicalize()?;
    let home = root.canonicalize()?;
    let relative = canonical.strip_prefix(&home).map_err(|_| invalid())?;
    if !path.is_absolute()
        || !path.symlink_metadata()?.is_file()
        || !match tool {
            AgentTool::ClaudeCode => is_layout(relative, tool, id),
            AgentTool::Pi => relative.extension().is_some_and(|s| s == "jsonl") && !id.is_empty(),
            _ => false,
        }
    {
        return Err(invalid());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // Deny concurrent writers and replacement.
    }
    let mut file = options.open(&canonical)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.nlink() != 1 {
            return Err(invalid());
        }
        file.try_lock().map_err(|_| other("会话文件正在使用"))?;
    }
    let len = file.metadata()?.len();
    checked_transcript(&file, tool, id, cwd, &[], true)?;
    let entry = if tool == AgentTool::ClaudeCode {
        json!({"type":"custom-title","customTitle":name,"sessionId":id})
    } else {
        file.rewind()?;
        let mut header = String::new();
        BufReader::new((&file).take(HEADER_LIMIT)).read_line(&mut header)?;
        if serde_json::from_str::<Value>(&header)?["version"] != 3 {
            return Err(other("该 Pi 会话格式不支持改名"));
        }
        let mut last = String::new();
        // The active leaf is the last persisted entry. Bound the tail read.
        let start = len.saturating_sub(HEADER_LIMIT);
        file.seek(SeekFrom::Start(start))?;
        let mut reader = BufReader::new(&file);
        if start > 0 {
            reader.skip_until(b'\n')?;
        }
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            if !line.trim().is_empty() {
                last = line;
            }
        }
        let leaf: Value = serde_json::from_str(&last).map_err(|_| invalid())?;
        let parent = if leaf["type"] == "session" {
            None
        } else {
            Some(leaf["id"].as_str().ok_or_else(invalid)?)
        };
        json!({"type":"session_info","id":&crate::storage::new_id()[..8],
            "parentId":parent,"timestamp":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true),"name":name})
    };
    file.seek(SeekFrom::End(-1))?;
    let mut end = [0];
    file.read_exact(&mut end)?;
    if end[0] != b'\n' || file.metadata()?.len() != len || path.canonicalize()? != canonical {
        return Err(invalid());
    }
    let mut bytes = serde_json::to_vec(&entry)?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_data()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, Write};

    fn file(bytes: &[u8]) -> File {
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(bytes).unwrap();
        f.rewind().unwrap();
        f
    }

    #[test]
    fn compressed_resume_checks_root_and_all_decoded_bytes() {
        let mut history = br#"{"type":"session_meta","payload":{"id":"thread","cwd":"/project"}}
"#
        .to_vec();
        history.resize(HEADER_LIMIT as usize + 64, b' ');
        history.extend_from_slice(b"{}\n");
        let bytes = zstd::encode_all(&history[..], 1).unwrap();
        let inspect = |data: &[u8], id: &str, cwd: &str| {
            CodexArchive::inspect(&file(data), id, Some(cwd), &[])
        };
        assert!(inspect(&bytes, "other", "/project").is_err());
        assert!(inspect(&bytes, "thread", "/other").is_err());
        assert!(inspect(&bytes[..bytes.len() - 1], "thread", "/project").is_err());
        let side = br#"{"type":"session_meta","payload":{"id":"thread","cwd":"/project","thread_source":"subagent"}}"#;
        assert!(inspect(
            &zstd::encode_all(&side[..], 1).unwrap(),
            "thread",
            "/project"
        )
        .is_err());

        let archive = inspect(&bytes, "thread", "/project").unwrap();
        assert!(!archive
            .matches(&file(&history[..history.len() - 1]))
            .unwrap());
        history.extend_from_slice(b"{}\n");
        assert!(archive.matches(&file(&history)).unwrap());
        history[HEADER_LIMIT as usize] = b'x';
        assert!(!archive.matches(&file(&history)).unwrap());
    }

    #[test]
    fn native_names_append_only_metadata_and_reject_wrong_or_partial_sources() {
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let id = crate::storage::new_id();
        for tool in [AgentTool::Pi, AgentTool::ClaudeCode] {
            let path = root.path().join(format!("projects/test/{id}.jsonl"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let first = if tool == AgentTool::Pi {
                json!({"type":"session","version":3,"id":id,"cwd":"/test"})
            } else {
                json!({"type":"user","sessionId":id,"cwd":"/test"})
            };
            let history = format!(
                "{first}\n{}\n",
                json!({"type":"message","id":"deadbeef","message":{"role":"user","content":"原文"}})
            );
            let change = |native: &str| {
                append_title(root.path(), &path, tool, native, Some("/test"), "春山")
            };
            let partial = format!("{history}{{");
            std::fs::write(&path, &partial).unwrap();
            assert!(change(&id).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), partial);
            std::fs::write(&path, &history).unwrap();
            assert!(change(&crate::storage::new_id()).is_err());
            change(&id).unwrap();
            let after = std::fs::read_to_string(&path).unwrap();
            let row: serde_json::Value =
                serde_json::from_str(after.strip_prefix(&history).unwrap()).unwrap();
            if tool == AgentTool::Pi {
                assert_eq!(row["type"], "session_info");
                assert_eq!(row["parentId"], "deadbeef");
                assert_eq!(row["name"], "春山");
            } else {
                assert_eq!(
                    row,
                    json!({"type":"custom-title","sessionId":id,"customTitle":"春山"})
                );
            }
        }
    }
}
