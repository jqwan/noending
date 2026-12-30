//! Keep a private launch configuration where a tool requires it, but let
//! the tool own its live store. A shared root is never an identity grant.
use super::*;
use crate::terminal::{native_history, transcript};
use std::os::unix::fs::MetadataExt;

#[derive(Clone)]
pub(in crate::terminal) struct Store {
    pub root: PathBuf,
    pub args: Vec<String>,
    started: SystemTime,
    resume: Option<(PathBuf, u64, u64)>,
    expected_id: Option<String>,
    archive: Option<transcript::CodexArchive>,
    expanded: std::sync::Arc<OnceLock<(u64, u64)>>,
}

fn physical_dir(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(other("运行工具的数据目录必须是绝对路径。"));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Ok(path.canonicalize()?)
}

fn validate_record(
    path: &Path,
    agent: AgentTool,
    id: &str,
    cwd: &Path,
    previous: &[String],
) -> Result<Option<transcript::CodexArchive>> {
    if path.canonicalize()? != path || !path.is_file() {
        return Err(other("会话记录已重定向或不是普通文件。"));
    }
    if agent == AgentTool::Antigravity {
        let root = path
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| other("会话目录无效"))?;
        if !crate::adapters::antigravity::is_root_conversation(root, id) {
            return Err(other("无法确认 Antigravity 主会话。"));
        }
    } else {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        if agent == AgentTool::Codex && transcript::compressed_head(path) {
            return transcript::CodexArchive::inspect(&file, id, cwd.to_str(), previous).map(Some);
        }
        transcript::checked_transcript(&file, agent, id, cwd.to_str(), previous, true)?;
    }
    Ok(None)
}

impl Store {
    pub(in crate::terminal) fn verify_initial(&self, proof: &TranscriptAdmission) -> Option<()> {
        if !proof.source.is_file() || self.resume.is_some() {
            return None;
        }
        let path = self.source(
            proof.agent,
            &self.root,
            &proof.native_id,
            &proof.source,
            &proof.cwd,
            false,
        )?;
        if path != proof.source {
            return None;
        }
        if proof.agent == AgentTool::Antigravity {
            let reported =
                crate::adapters::antigravity::terminal_root_cwd(&self.root, &proof.native_id)
                    .ok()??;
            if Path::new(&reported).canonicalize().ok()? != proof.cwd {
                return None;
            }
        }
        Some(())
    }

    // None is reserved for older records which still need the private
    // launcher (e.g. relocated Pi cwd or an unpublished Codex page chain).
    pub(super) fn select(
        db: &Db,
        home: &NoEndingHome,
        roots: &crate::skills::Roots,
        agent: AgentTool,
        session: Option<&crate::domain::Session>,
        cwd: &Path,
        original: &Path,
    ) -> Result<Option<Self>> {
        let args = match agent {
            AgentTool::Codex => workspace_trust::codex_flags(Some(home), roots, cwd)?,
            AgentTool::Antigravity => {
                let mut settings = serde_json::json!({"trustedWorkspaces":[cwd]});
                if let (Ok(saved), Ok(exe)) = (
                    workspace_trust::json_config(&original.join("settings.json")),
                    std::env::current_exe(),
                ) {
                    if let Some(status) = crate::terminal::identity::antigravity::status_line(
                        &exe,
                        &serde_json::Value::Object(saved),
                    ) {
                        settings["statusLine"] = status;
                    }
                }
                vec!["--settings".into(), settings.to_string()]
            }
            _ => Vec::new(),
        };
        let mut root = physical_dir(original)?;
        let mut resume = None;
        let mut archive = None;
        if let Some(s) = session {
            let id = &s.root_native_session_id;
            if s.agent != agent
                || uuid::Uuid::parse_str(id)
                    .map(|u| u.to_string())
                    .as_ref()
                    .ok()
                    != Some(id)
            {
                return Err(other("无法核验原生会话 ID。"));
            }
            let private = home.root.canonicalize()?.join("terminal-state");
            let src = Path::new(&s.source_path);
            native_history::require_admission(&private, src, s)?;
            let previous = crate::workspace::home::relocation::previous_session_cwds(db, s)?;
            if agent == AgentTool::Pi && !previous.is_empty() {
                return Ok(None);
            }
            archive = validate_record(src, agent, id, cwd, &previous)?;
            let path = match agent {
                AgentTool::Codex => {
                    let head = crate::adapters::codex::native_handoff_head(&root, id)?;
                    match head {
                        Some(path) if native_history::same_transcript(&path, src) => path,
                        Some(_) => return Err(other(
                            "Codex 原生目录与旧终端有不同的记录，已保留双方内容，请核对后再续接。",
                        )),
                        None if src.starts_with(&private) => {
                            // Only a verified standalone head can be published.
                            // Never manufacture an incomplete paginated history.
                            if transcript::checked_transcript(
                                &fs::File::open(src)?,
                                agent,
                                id,
                                cwd.to_str(),
                                &previous,
                                true,
                            )?
                            .is_some()
                            {
                                return Ok(None);
                            }
                            native_history::publish_codex(&private, src, &root, id)?;
                            crate::adapters::codex::native_handoff_head(&root, id)?
                                .ok_or_else(|| other("无法定位已恢复的 Codex 转录。"))?
                        }
                        None => return Err(other("Codex 原生目录中未找到会话记录。")),
                    }
                }
                AgentTool::ClaudeCode => {
                    if src.starts_with(&private) {
                        let Some(layout) = native_history::private_location(&private, src, agent)
                        else {
                            return Err(other("Claude 会话目录无效。"));
                        };
                        let path = root.join(layout);
                        if path.canonicalize()? != path
                            || !native_history::same_transcript(src, &path)
                        {
                            return Ok(None);
                        }
                        path
                    } else {
                        src.to_owned()
                    }
                }
                AgentTool::Pi => src.to_owned(),
                AgentTool::Antigravity => {
                    if s.source_kind != "antigravity_cli_conversation"
                        && !(s.source_kind == "antigravity_conversation"
                            && src.components().any(|c| c.as_os_str() == "antigravity-cli"))
                    {
                        return Err(other("仅能续接 Antigravity CLI 会话。"));
                    }
                    // A legacy SQLite snapshot may differ from the desktop
                    // copy. Keep the exact database and its own WAL/catalog.
                    if src.starts_with(&private) {
                        root = src
                            .parent()
                            .and_then(Path::parent)
                            .ok_or_else(|| other("旧会话目录无效。"))?
                            .to_owned();
                    }
                    src.to_owned()
                }
                _ => return Err(super::super::unavailable(agent)),
            };
            if path.canonicalize()? != path
                || !native_history::same_transcript(src, &path)
                || (agent != AgentTool::Pi && !layout_ok(&root, &path, agent, id))
            {
                return Err(other("续接记录与原生会话来源不一致。"));
            }
            let meta = path.metadata()?;
            resume = Some((path, meta.dev(), meta.ino()));
        }
        Ok(Some(Self {
            root,
            args,
            started: SystemTime::now(),
            expected_id: session.map(|s| s.root_native_session_id.clone()),
            resume,
            archive,
            expanded: Default::default(),
        }))
    }

    // A resume is pinned before the first lifecycle hook. Match the open
    // descriptor as well as the path; a copied rollout is not that resume.
    pub(in crate::terminal) fn matches_resume_file(
        &self,
        id: &str,
        path: &Path,
        file: &fs::File,
    ) -> bool {
        let (Some((selected, dev, ino)), Ok(meta)) = (&self.resume, file.metadata()) else {
            return false;
        };
        self.expected_id.as_deref() == Some(id)
            && if self.archive.is_some() {
                self.expanded_from(selected, path)
                    && self.expanded.get() == Some(&(meta.dev(), meta.ino()))
            } else {
                (*dev, *ino) == (meta.dev(), meta.ino())
                    && native_history::same_transcript(selected, path)
            }
    }

    pub(super) fn selected(&self) -> Option<&Path> {
        self.resume.as_ref().map(|(path, _, _)| path.as_path())
    }

    pub(in crate::terminal) fn event_source(&self, id: &str, registered: &Path) -> Option<PathBuf> {
        if self.archive.is_none() {
            return Some(registered.to_owned());
        }
        let selected = self.selected()?;
        let plain = selected.with_extension("");
        if registered != selected && registered != plain {
            return None;
        }
        self.expanded_head(id, plain)
    }

    fn expanded_head(&self, id: &str, path: PathBuf) -> Option<PathBuf> {
        let archive = self.archive.as_ref()?;
        if self.expected_id.as_deref() != Some(id)
            || path != self.selected()?.with_extension("")
            || path.canonicalize().ok()? != path
        {
            return None;
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let identity = (meta.dev(), meta.ino());
        if self.expanded.get().is_none() {
            if crate::adapters::codex::native_handoff_head(&self.root, id).ok()?? != path
                || !archive.matches(&file).ok()?
            {
                return None;
            }
        }
        (*self.expanded.get_or_init(|| identity) == identity).then_some(path)
    }

    pub(super) fn expanded_from(&self, previous: &Path, source: &Path) -> bool {
        self.expanded.get().is_some()
            && self.selected() == Some(previous)
            && previous.with_extension("") == source
    }

    pub(super) fn source(
        &self,
        agent: AgentTool,
        stage: &Path,
        id: &str,
        reported: &Path,
        cwd: &Path,
        fixed_id: bool,
    ) -> Option<PathBuf> {
        if self
            .expected_id
            .as_deref()
            .is_some_and(|expected| expected != id)
            || uuid::Uuid::parse_str(id).ok()?.to_string() != id
        {
            return None;
        }
        let path = match agent {
            AgentTool::Antigravity => {
                if ![stage, self.root.as_path()].iter().any(|root| {
                    let logs = root.join("brain").join(id).join(".system_generated/logs");
                    reported == logs.join("transcript.jsonl")
                        || reported == logs.join("transcript_full.jsonl")
                        || reported == root.join("conversations").join(format!("{id}.db"))
                }) {
                    return None;
                }
                self.root.join("conversations").join(format!("{id}.db"))
            }
            AgentTool::ClaudeCode if reported.starts_with(stage.join("projects")) => {
                self.root.join(reported.strip_prefix(stage).ok()?)
            }
            _ => reported.to_owned(),
        };
        if let Some((selected, dev, ino)) = &self.resume {
            if self.archive.is_some() {
                return if agent == AgentTool::Codex {
                    self.expanded_head(id, path)
                } else {
                    None
                };
            }
            if &path != selected || path.canonicalize().ok()? != path {
                return None;
            }
            let meta = path.metadata().ok()?;
            return (meta.dev() == *dev && meta.ino() == *ino).then_some(path);
        }
        if !layout_ok(&self.root, &path, agent, id) || transcript::compressed_head(&path) {
            return None;
        }
        if agent == AgentTool::Pi
            && fixed_id
            && path
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            let parent = path.parent()?;
            return (parent.canonicalize().ok()? == parent).then_some(path);
        }
        if path.metadata().ok()?.created().ok()? < self.started {
            return None;
        }
        validate_record(&path, agent, id, cwd, &[]).ok()?;
        Some(path)
    }
}

fn layout_ok(root: &Path, path: &Path, agent: AgentTool, id: &str) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    if !relative
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return false;
    }
    match agent {
        AgentTool::Pi => {
            path.extension().is_some_and(|e| e == "jsonl")
                && path
                    .file_stem()
                    .and_then(|f| f.to_str())
                    .and_then(|s| s.rsplit('_').next())
                    == Some(id)
        }
        AgentTool::Antigravity => relative == Path::new("conversations").join(format!("{id}.db")),
        _ => transcript::is_layout(relative, agent, id),
    }
}
