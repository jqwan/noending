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
}
