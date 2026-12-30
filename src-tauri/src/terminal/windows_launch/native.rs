//! Native evidence for the Windows PTY. A hook can announce a candidate,
//! but cannot pick an old mailbox, a neighboring file or a different project.
use super::{pin, Binding};
use crate::{
    adapters::AgentToolCommand,
    domain::{AgentTool, Session},
    error::{other, Result},
    terminal::{
        identity::{self, IdentityBridge, NativeIdentityEvent},
        transcript::{check_header, compressed_head, CodexArchive},
        windows_native::{same_path, Selection},
        TerminalRegistry,
    },
};
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Mutex, OnceLock, Weak},
};
use tauri::Manager;

struct Proof {
    id: String,
    source: PathBuf,
    _files: Vec<File>,
    archive: Option<CodexArchive>,
}

struct Announced {
    event: NativeIdentityEvent,
    source: PathBuf,
}

/// The real app and the disposable Windows integration harness both use
/// this path. No production launch accepts an externally supplied registry.
pub(super) struct Admission {
    pub(super) bridge: IdentityBridge,
    selection: Selection,
    _root: File,
    proof: OnceLock<Proof>,
    expanded: OnceLock<Proof>,
    previous: Vec<String>,
    pending: Mutex<Option<Announced>>,
    confirmed: std::sync::atomic::AtomicBool,
    app: Option<tauri::AppHandle>,
    harness: Option<Weak<TerminalRegistry>>,
    terminal_id: String,
}

impl Admission {
    pub(super) fn prepare(
        tool: &AgentToolCommand,
        cli: &Path,
        terminal_id: &str,
        binding: &Binding,
        test_root: Option<&Path>,
        app: Option<tauri::AppHandle>,
        harness: Option<Weak<TerminalRegistry>>,
    ) -> Result<(Self, AgentToolCommand, Vec<(String, String)>)> {
        let agent = binding.agent;
        let root = match (test_root, agent) {
            (Some(root), AgentTool::Antigravity) => root.join(".gemini/antigravity-cli"),
            (Some(root), _) => root.join(crate::platform::paths::agent_default_dir(agent)),
            (None, AgentTool::Antigravity) => crate::platform::paths::resolve_antigravity_cli_dir()
                .ok_or_else(|| other("未找到 Antigravity CLI 配置目录。"))?,
            (None, _) => crate::platform::paths::resolve_agent_data_dir(agent)
                .ok_or_else(|| other("未找到终端工具的会话目录。"))?,
        };
        let selection = Selection::new(
            agent,
            root,
            binding.cwd.clone(),
            &tool.args,
            binding.native_id.as_deref(),
            binding.session.get().map(|s| s.source.as_str()),
        )?;
        if selection.resume().is_none() {
            std::fs::create_dir_all(&selection.root)?;
        }
        let root = pin(&selection.root, true)?;
        if !same_path(&selection.root, &selection.root.canonicalize()?) {
            return Err(other("工具会话目录已重定向，无法确认会话来源。"));
        }
        let proof = OnceLock::new();
        let mut previous = Vec::new();
        if let Some((id, source)) = selection.resume() {
            let bound = binding
                .session
                .get()
                .ok_or_else(|| other("缺少续接会话。"))?;
            let session = binding
                .db
                .get_session(&bound.id)?
                .filter(|s| {
                    s.agent == agent
                        && s.root_native_session_id == id
                        && s.workspace_path_id == bound.workspace
                        && s.source_path == bound.source
                        && !s.is_archived()
                })
                .ok_or_else(|| other("续接会话的登记信息已变化。"))?;
            // A move leaves the old cwd in the transcript. Only this session's
            // relocation receipts count. Live hooks still need the current cwd.
            previous =
                crate::workspace::home::relocation::previous_session_cwds(&binding.db, &session)?;
            let selected = verify(&selection, id, source, &previous)?
                .ok_or_else(|| other("续接记录尚未写入。"))?;
            proof.get_or_init(|| selected);
        }
        let mut prepared =
            identity::prepare_at(tool, agent, terminal_id, Some(&selection.root), cli)?
                .ok_or_else(|| other("当前工具没有可核验的会话事件。"))?;
        if agent == AgentTool::ClaudeCode && crate::packages::official::enabled(&binding.db, agent)
        {
            prepared.attach_mcp(agent, cli)?;
        }
        let mut environment = prepared.environment;
        if matches!(agent, AgentTool::Codex | AgentTool::ClaudeCode) {
            environment.push((
                crate::platform::paths::agent_env_override(agent).into(),
                selection
                    .root
                    .to_str()
                    .ok_or_else(|| other("会话目录编码无效。"))?
                    .into(),
            ));
        }
        Ok((
            Self {
                bridge: prepared.bridge,
                selection,
                _root: root,
                proof,
                expanded: OnceLock::new(),
                previous,
                pending: Mutex::new(None),
                confirmed: false.into(),
                app,
                harness,
                terminal_id: terminal_id.into(),
            },
            prepared.command,
            environment,
        ))
    }

    pub(super) fn activate(&self, binding: Weak<Binding>) {
        if let Some(app) = &self.app {
            self.bridge
                .activate_runtime(app.clone(), self.terminal_id.clone());
        }
        self.bridge.activate_with_mail(Arc::new(move |event, hint| {
            if let Some(binding) = binding.upgrade() {
                if let Some(native) = &binding.native {
                    native.receive(&binding, Some(event), hint);
                }
            }
        }));
    }

    pub(super) fn retry(&self, binding: &Binding) {
        if !self.confirmed() && self.pending.lock().is_ok_and(|p| p.is_some()) {
            self.receive(binding, None, &mut false);
        }
    }

    pub(super) fn root(&self) -> &Path {
        &self.selection.root
    }

    pub(super) fn verified_resume(&self) -> bool {
        self.selection.resume().is_some() && self.proof.get().is_some()
    }

    pub(super) fn confirmed(&self) -> bool {
        self.confirmed.load(Ordering::Acquire)
    }

    pub(super) fn initial_source(&self) -> Option<PathBuf> {
        (self.confirmed() && self.selection.resume().is_none())
            .then_some(self.proof.get()?.source.clone())
    }

    pub(super) fn native_id(&self) -> Option<&str> {
        self.proof.get().map(|proof| proof.id.as_str())
    }

    // The writer may expand a head before its first hook or before the
    // ingestion refresh. Pin the plain file exactly once in either order.
    pub(super) fn event_source(&self, registered: &Path) -> Option<PathBuf> {
        let Some(proof) = self.proof.get().filter(|p| p.archive.is_some()) else {
            return Some(registered.to_owned());
        };
        let plain = proof.source.with_extension("");
        if !same_path(&proof.source, registered) && !same_path(&plain, registered) {
            return None;
        }
        self.expanded_source(&plain).then_some(plain)
    }

    pub(super) fn expanded_source(&self, path: &Path) -> bool {
        let Some(proof) = self.proof.get() else {
            return false;
        };
        let Some(archive) = &proof.archive else {
            return false;
        };
        let expected = proof.source.with_extension("");
        if !same_path(&expected, path) {
            return false;
        }
        if self.expanded.get().is_none() {
            let Ok(Some(next)) = verify(&self.selection, &proof.id, &expected, &self.previous)
            else {
                return false;
            };
            if !next
                ._files
                .last()
                .is_some_and(|f| archive.matches(f).unwrap_or(false))
            {
                return false;
            }
            self.expanded.get_or_init(|| next);
        }
        true
    }

    pub(super) fn admits(&self, session: &Session) -> bool {
        self.confirmed()
            && self.selection.matches_cwd(session.cwd.as_deref())
            && self.proof.get().is_some_and(|proof| {
                proof.id == session.root_native_session_id
                    && same_path(&proof.source, Path::new(&session.source_path))
            })
    }

    fn receive(&self, binding: &Binding, event: Option<NativeIdentityEvent>, hint: &mut bool) {
        if binding.revoked.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut pending) = self.pending.lock() else {
            return;
        };
        let mut candidate = if let Some(mut event) = event {
            let different = !self.selection.matches_id(&event.native_id)
                || self.native_id().is_some_and(|id| id != event.native_id)
                || pending
                    .as_ref()
                    .is_some_and(|old| old.event.native_id != event.native_id)
                || event.cwd.is_some() && !self.selection.matches_cwd(event.cwd.as_deref());
            if different {
                binding.revoked.store(true, Ordering::Release);
                return;
            }
            // Some early lifecycle events precede a reported path. They
            // cannot grant access and do not trigger a global discovery.
            if event.source_path.is_none() || event.cwd.is_none() {
                return;
            }
            if self.selection.agent == AgentTool::ClaudeCode {
                if let Some(source) = binding.projection.as_ref().and_then(|p| {
                    p.transcript(
                        Path::new(event.source_path.as_deref()?),
                        &self.selection.root,
                    )
                }) {
                    event.source_path = source.to_str().map(str::to_owned);
                }
            }
            let Some(source) = self.selection.source_for(&event) else {
                binding.revoked.store(true, Ordering::Release);
                return;
            };
            if pending.as_ref().is_some_and(|old| old.source != source)
                || self
                    .proof
                    .get()
                    .is_some_and(|old| old.source != source && !self.expanded_source(&source))
            {
                binding.revoked.store(true, Ordering::Release);
                return;
            }
            // A later lifecycle hook can reach us while the first transcript
            // header is incomplete. Keep the input fact for this exact source.
            if event.input.is_none() {
                event.input = pending.as_ref().and_then(|old| old.event.input.clone());
            }
            Announced { event, source }
        } else if let Some(candidate) = pending.take() {
            candidate
        } else {
            return;
        };

        if !self.confirmed()
            && self.selection.agent == AgentTool::Codex
            && self.verified_resume()
            && !current_head(
                &self.selection,
                &candidate.event.native_id,
                &candidate.source,
            )
        {
            binding.revoked.store(true, Ordering::Release);
            return;
        }
        if self.proof.get().is_none() {
            let id = &candidate.event.native_id;
            match verify(&self.selection, id, &candidate.source, &[]) {
                Ok(Some(proof)) => {
                    // Discovery may have raced the first hook. Only the very same
                    // newly created file and project are admissible in that case.
                    let existing = binding.db.find_session_by_root_native_id(binding.agent, id);
                    if !existing.is_ok_and(|old| {
                        old.is_none_or(|old| {
                            !old.is_archived()
                                && same_path(&proof.source, Path::new(&old.source_path))
                                && binding.scope.owns_project(old.project_id.as_deref())
                                && self.selection.matches_cwd(old.cwd.as_deref())
                        })
                    }) {
                        binding.revoked.store(true, Ordering::Release);
                        return;
                    }
                    self.proof.get_or_init(|| proof);
                }
                // The CLI may block its first write until this hook returns.
                // The existing PTY watchdog will retry just this one candidate.
                Ok(None) => {
                    *pending = Some(candidate);
                    return;
                }
                Err(_) => {
                    binding.revoked.store(true, Ordering::Release);
                    return;
                }
            }
        }
        *pending = None;
        self.confirmed.store(true, Ordering::Release);
        candidate.event.source_path = candidate.source.to_str().map(str::to_owned);
        drop(pending);
        if binding.revoked.load(Ordering::Acquire) {
            return;
        }
        if let Some(app) = &self.app {
            let registry = app.state::<TerminalRegistry>();
            let db = &app.state::<crate::commands::AppState>().db;
            if let Some(scope) = registry.native_hook(db, &self.terminal_id, &candidate.event, hint)
            {
                crate::commands::ingestion::enqueue(app, scope);
            }
        } else if let Some(registry) = self.harness.as_ref().and_then(Weak::upgrade) {
            registry.apply_native_identity(&binding.db, &self.terminal_id, &candidate.event);
        }
    }
}

fn current_head(selection: &Selection, id: &str, path: &Path) -> bool {
    crate::adapters::codex::native_handoff_head(&selection.root, id)
        .is_ok_and(|head| head.is_some_and(|head| same_path(&head, path)))
}

// Walk from a host-chosen, pinned store. Each handle refuses reparse points
// and denies delete sharing, so a child cannot replace an ancestor mid-walk.
fn verify(
    selection: &Selection,
    id: &str,
    path: &Path,
    previous: &[String],
) -> Result<Option<Proof>> {
    let invalid = || other("终端记录与当前会话不符，无法确认原生身份。");
    let relative = path.strip_prefix(&selection.root).map_err(|_| invalid())?;
    let mut files = Vec::new();
    let mut cursor = selection.root.clone();
    for part in relative.components() {
        cursor.push(part);
        match cursor.symlink_metadata() {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
            Ok(_) => {}
        }
        files.push(pin(&cursor, cursor != path)?);
    }
    let file = files.last().ok_or_else(invalid)?;
    let meta = file.metadata()?;
    if !selection.accepts_birth(meta.created()?) || !same_path(path, &path.canonicalize()?) {
        return Err(invalid());
    }
    if meta.len() == 0 {
        return Ok(None);
    }
    let mut archive = None;
    if selection.agent == AgentTool::Antigravity {
        files.push(pin(
            &selection.root.join("conversation_summaries.db"),
            false,
        )?);
        let cwd = crate::adapters::antigravity::terminal_root_cwd(&selection.root, id)?;
        if !selection.matches_cwd(cwd.as_deref()) {
            return Err(invalid());
        }
    } else {
        if selection.agent == AgentTool::Codex && compressed_head(path) {
            archive = Some(CodexArchive::inspect(
                file,
                id,
                selection.cwd.to_str(),
                previous,
            )?);
            // Release only the archive so Codex can remove it after expansion.
            // All parent directories remain pinned.
            files.pop();
        } else {
            check_header(file, selection.agent, id, selection.cwd.to_str(), previous)?;
        }
        if selection.agent == AgentTool::Codex && !current_head(selection, id, path) {
            return Err(other("Codex 当前转录与登记记录不一致，请刷新会话后再试。"));
        }
    }
    Ok(Some(Proof {
        id: id.into(),
        source: path.into(),
        _files: files,
        archive,
    }))
}

#[cfg(test)]
#[test]
fn codex_resume_checks_the_current_page_and_recorded_cwd() {
    use serde_json::json;
    // CI can supply an 8.3 TEMP alias. Keep a long, non-verbatim fixture
    // path so the index later exercises a real change in representation.
    let parent = std::env::temp_dir().canonicalize().unwrap();
    let path = crate::workspace::normalize_path(parent.to_str().unwrap()).unwrap();
    let dir = tempfile::tempdir_in(path).unwrap();
    let store = dir.path().join(".codex");
    let pages = store.join("sessions/2026/01/02");
    std::fs::create_dir_all(&pages).unwrap();
    let cwd = dir.path().join("new");
    let old = dir.path().join("old");
    let id = crate::storage::new_id();
    let version = crate::storage::new_id();
    let first = pages.join(format!("rollout-2026-01-02T03-04-01-{id}.jsonl"));
    let head = pages.join(format!("rollout-2026-01-02T03-04-02-{id}_{version}.jsonl"));
    let write = |path: &Path, cwd: &Path, base: serde_json::Value| {
        let row = json!({"type":"session_meta","timestamp":"2026-01-02T03:04:05Z",
            "payload":{"id":id,"cwd":cwd,"originator":"codex_cli_rs","cli_version":"0.177.3",
            "source":"cli","model_provider":"offline_fixture","history_mode":"paginated","history_base":base}});
        std::fs::write(path, format!("{row}\n")).unwrap();
    };
    write(&first, &cwd, json!(null));
    let base = json!({"thread_id":id,"end_ordinal_exclusive":1,"end_byte_offset":first.metadata().unwrap().len()});
    write(&head, &cwd, base.clone());
    let allowed = |path: &Path, previous: &[String]| {
        let selection = Selection::new(
            AgentTool::Codex,
            store.clone(),
            cwd.clone(),
            &["resume".into(), id.clone()],
            Some(&id),
            path.to_str(),
        )
        .unwrap();
        verify(&selection, &id, path, previous).is_ok_and(|proof| proof.is_some())
    };
    assert!(allowed(&head, &[]));
    assert!(
        !allowed(&first, &[]),
        "a prefix is not the active transcript"
    );
    write(&head, &old, base);
    assert!(!allowed(&head, &[]));
    assert!(allowed(&head, &[old.to_str().unwrap().to_owned()]));
    let index = rusqlite::Connection::open(store.join("state_5.sqlite")).unwrap();
    index
        .execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY,rollout_path TEXT)")
        .unwrap();
    index
        .execute(
            "INSERT INTO threads VALUES(?1,?2)",
            rusqlite::params![id, first.to_str().unwrap()],
        )
        .unwrap();
    assert!(allowed(&first, &[]));
    assert!(!allowed(&head, &[old.to_str().unwrap().to_owned()]));
    // Codex can switch to an extended-length path in its SQLite index
    // between the resume request and the first real hook.
    let extended = first.canonicalize().unwrap();
    assert_ne!(first.as_os_str(), extended.as_os_str());
    assert!(!first.to_str().unwrap().starts_with(r"\\?\"));
    assert!(extended.to_str().unwrap().starts_with(r"\\?\"));
    index
        .execute(
            "UPDATE threads SET rollout_path=?1",
            [extended.to_str().unwrap()],
        )
        .unwrap();
    assert!(allowed(&first, &[]));
    assert!(!allowed(&head, &[old.to_str().unwrap().to_owned()]));

    // The index keeps the plain path even while the tool stores a .zst.
    let archive = first.with_extension("jsonl.zst");
    let bytes = std::fs::read(&first).unwrap();
    std::fs::write(&archive, zstd::encode_all(bytes.as_slice(), 1).unwrap()).unwrap();
    assert!(!allowed(&archive, &[]));
    std::fs::remove_file(&first).unwrap();
    assert!(allowed(&archive, &[]));
    let selection = Selection::new(
        AgentTool::Codex,
        store.clone(),
        cwd.clone(),
        &["resume".into(), id.clone()],
        Some(&id),
        archive.to_str(),
    )
    .unwrap();
    let proof = verify(&selection, &id, &archive, &[]).unwrap().unwrap();
    std::fs::write(&first, bytes).unwrap();
    std::fs::remove_file(&archive).unwrap();
    let plain = verify(&selection, &id, &first, &[]).unwrap().unwrap();
    assert!(proof
        .archive
        .unwrap()
        .matches(plain._files.last().unwrap())
        .unwrap());
}
