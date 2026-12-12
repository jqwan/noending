//! Pi announces a new file before its first write. Only the already assigned
//! session may confirm this launch. No event can select another session.
use super::Binding;
use crate::{
    adapters::AgentToolCommand,
    error::{other, Result},
    terminal::identity::{self, IdentityBridge},
};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::*;

enum State {
    Pending(Instant),
    Confirmed(PathBuf),
    Revoked,
}

pub(super) struct Admission {
    _bridge: IdentityBridge,
    state: Arc<Mutex<State>>,
    new_file: std::sync::OnceLock<File>,
}

fn pin(path: &Path, directory: bool) -> Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (directory && !meta.is_dir())
        || (!directory && !meta.is_file())
    {
        return Err(other("Pi 会话记录已重定向或类型不符。"));
    }
    if !directory {
        use cap_fs_ext::MetadataExt;
        if cap_std::fs::File::from_std(file.try_clone()?)
            .metadata()?
            .nlink()
            != 1
        {
            return Err(other("Pi 会话记录存在其他链接。"));
        }
    }
    Ok(file)
}

// Compare to the already resolved launch directory without opening a path
// supplied by a transcript or hook (which could even name a network share).
fn matches_cwd(reported: Option<&str>, expected: &Path) -> bool {
    use crate::workspace::is_within;
    reported
        .zip(expected.to_str())
        .is_some_and(|(a, b)| is_within(a, b) && is_within(b, a))
}

fn check_header(file: &File, id: &str, cwd: &Path) -> Result<()> {
    let mut line = Vec::new();
    BufReader::new(file.take(1024 * 1024)).read_until(b'\n', &mut line)?;
    let header: serde_json::Value = serde_json::from_slice(&line)?;
    if header["type"] != "session"
        || header["id"] != id
        || !matches_cwd(header["cwd"].as_str(), cwd)
    {
        return Err(other("Pi 续接记录与当前会话或工作目录不符。"));
    }
    Ok(())
}

impl Admission {
    pub(super) fn prepare(
        tool: &AgentToolCommand,
        terminal_id: &str,
        binding: &Binding,
        sandbox: Option<&Path>,
        app: Option<tauri::AppHandle>,
    ) -> Result<(Self, AgentToolCommand)> {
        let invalid = || other("无法核实 Pi 会话选择器或记录位置。");
        let id = binding.native_id.clone();
        if uuid::Uuid::parse_str(&id)
            .ok()
            .is_none_or(|v| v.to_string() != id)
        {
            return Err(invalid());
        }
        let directory = if let Some(root) = sandbox {
            let dir = root.join("pi-sessions");
            std::fs::create_dir_all(&dir)?;
            dir
        } else {
            let store = crate::platform::paths::resolve_agent_data_dir(binding.agent)
                .filter(|p| p.is_absolute())
                .ok_or_else(invalid)?;
            std::fs::create_dir_all(&store)?;
            if !matches_cwd(store.to_str(), &store.canonicalize()?) {
                return Err(invalid());
            }
            let dir = if let Some(session) = binding.session.get() {
                let parent = Path::new(&session.source).parent().ok_or_else(invalid)?;
                if parent != store && parent.parent() != Some(&store) {
                    return Err(invalid());
                }
                parent.to_owned()
            } else {
                let fresh = store.join(format!("noending-{id}"));
                std::fs::create_dir(&fresh)?;
                fresh
            };
            if !matches_cwd(dir.to_str(), &dir.canonicalize()?) {
                return Err(invalid());
            }
            dir
        };
        let directory_handle = pin(&directory, true)?;
        let mut options = tool.args.iter().take_while(|arg| arg.as_str() != "--");
        let mut selector = None;
        while let Some(arg) = options.next() {
            match arg.as_str() {
                "--session" | "--session-id" if selector.is_none() => {
                    selector = Some((arg.as_str(), options.next().ok_or_else(invalid)?))
                }
                "--continue" | "--resume" | "-c" | "-r" | "--no-session" => return Err(invalid()),
                _ if arg.starts_with("--session") => return Err(invalid()),
                _ => {}
            }
        }
        let resume = match selector {
            Some(("--session-id", assigned))
                if assigned == &id && binding.session.get().is_none() =>
            {
                None
            }
            Some(("--session", path))
                if binding.session.get().is_some_and(|s| path == &s.source)
                    && Path::new(path).parent() == Some(&directory) =>
            {
                let file = pin(Path::new(path), false)?;
                check_header(&file, &binding.native_id, &binding.cwd)?;
                Some((PathBuf::from(path), file))
            }
            _ => return Err(invalid()),
        };
        let mut prepared =
            identity::prepare(tool, binding.agent, terminal_id)?.ok_or_else(invalid)?;
        prepared.command.args.splice(
            0..0,
            [
                "--session-dir".into(),
                directory.to_str().ok_or_else(invalid)?.into(),
            ],
        );
        let cwd = binding.cwd.clone();
        let terminal_id = terminal_id.to_owned();
        let state = Arc::new(Mutex::new(State::Pending(Instant::now())));
        let observed = state.clone();
        prepared.bridge.activate(Arc::new(move |event| {
            let _pin = &directory_handle;
            let mut current = observed.lock().unwrap_or_else(|e| e.into_inner());
            let path = event
                .source_path
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_default();
            if event.native_id != id
                || path.parent() != Some(&directory)
                || !path.extension().is_some_and(|e| e == "jsonl")
                || !matches_cwd(event.cwd.as_deref(), &cwd)
            {
                *current = State::Revoked;
                return;
            }
            let same_source = match &*current {
                State::Pending(_) => resume.as_ref().map_or_else(
                    || {
                        path.file_stem()
                            .and_then(|s| s.to_str())
                            .and_then(|s| s.rsplit('_').next())
                            == Some(id.as_str())
                            && path
                                .symlink_metadata()
                                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                    },
                    |(expected, _)| expected == &path,
                ),
                State::Confirmed(expected) => expected == &path,
                State::Revoked => false,
            };
            if !same_source {
                *current = State::Revoked;
                return;
            }
            *current = State::Confirmed(path.clone());
            drop(current);
            if let Some(app) = &app {
                use tauri::Manager;
                let registry = app.state::<crate::terminal::TerminalRegistry>();
                let db = &app.state::<crate::commands::AppState>().db;
                // Pi can announce a session before its first persisted line.
                // Never ask ingestion to scan surrounding global histories.
                if matches!(path.try_exists(), Ok(false)) {
                    registry.apply_native_identity(db, &terminal_id, &event);
                    return;
                }
                let Ok(file) = pin(&path, false) else {
                    return;
                };
                if check_header(&file, &id, &cwd).is_ok() {
                    if let Some(scope) = registry.native_ingest_request(db, &terminal_id, &event) {
                        crate::commands::ingestion::enqueue(app, scope);
                    }
                }
            }
        }));
        Ok((
            Self {
                _bridge: prepared.bridge,
                state,
                new_file: std::sync::OnceLock::new(),
            },
            prepared.command,
        ))
    }

    pub(super) fn admit_source(&self, source: &str, binding: &Binding) -> bool {
        let Ok(state) = self.state.lock() else {
            return false;
        };
        let State::Confirmed(path) = &*state else {
            return false;
        };
        if Path::new(source) != path {
            return false;
        }
        let Ok(file) = pin(path, false) else {
            return false;
        };
        check_header(&file, &binding.native_id, &binding.cwd).is_ok()
            && self.new_file.set(file).is_ok()
    }

    pub(super) fn confirmed(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|s| matches!(*s, State::Confirmed(_)))
    }

    pub(super) fn live(&self) -> bool {
        self.state.lock().is_ok_and(|s| match &*s {
            State::Pending(start) => start.elapsed() < Duration::from_secs(30),
            State::Confirmed(_) => true,
            State::Revoked => false,
        })
    }
}
