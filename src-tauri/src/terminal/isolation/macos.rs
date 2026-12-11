use super::FileScope;
use crate::{
    adapters::AgentToolCommand,
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
    workspace::home::NoEndingHome,
};
use portable_pty::CommandBuilder;
use std::{
    collections::{BTreeSet, HashMap},
    ffi::{CString, OsString},
    fs,
    io::{Read, Seek, SeekFrom},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

const ACTIVE_FILE: &str = ".noending-terminal.lock";
const PI_CONFIGS: &[&str] = &[
    "settings.json",
    "models.json",
    "auth.json",
    "mcp.json",
    "keybindings.json",
];
const CODEX_CONFIGS: &[&str] = &["config.toml", "auth.json"];
const CLAUDE_CONFIGS: &[&str] = &["settings.json", ".credentials.json"];
const CLAUDE_TEMP_FILES: &[&str] = &["settings.json", ".credentials.json", ".claude.json"];
const AGY_TOOL_CONFIGS: &[&str] = &["settings.json"];
const ADMISSION_FILE: &str = ".noending-transcript.json";
const AGY_CONFIGS: &[&str] = &["settings.json"];
const AGY_STALE_FILES: &[&str] = &[
    "settings.json",
    "jetski-standalone-oauth-token",
    "oauth_creds.json",
    "google_accounts.json",
];
const SANDBOX: &str = "/usr/bin/sandbox-exec";
// The launch policy follows descendants. Terminal shutdown signals members
// of its original OS session; an independent OS session retains the original
// immutable file scope until it exits.
const PROFILE: &str = r#"
(version 1)
(deny default)
(allow process-exec process-fork)
(allow signal (target self))
(allow sysctl-read)
(allow file-read* (literal "/"))
(allow file-read-metadata (literal "/tmp") (literal "/var") (literal "/etc"))
(allow system-info (info-type "vfs.disk-space"))
(allow ipc-posix-shm-read-data (ipc-posix-name "apple.shm.notification_center"))
(allow file-read* file-map-executable
  (subpath "/System") (subpath "/bin") (subpath "/usr/bin")
  (subpath "/usr/lib") (subpath "/usr/libexec") (subpath "/usr/share")
  (subpath "/private/etc") (literal "/private/var/select/sh")
  (literal "/dev/null") (literal "/dev/zero")
  (literal "/dev/urandom") (literal "/dev/random"))
(allow file-read* file-write* (literal "/dev/null"))
(allow mach-lookup
  (global-name "com.apple.system.logger")
  (global-name "com.apple.logd")
  (global-name "com.apple.system.notification_center")
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.trustd.agent")
  (global-name "com.apple.trustd")
  (global-name "com.apple.ocspd")
  (global-name "com.apple.SystemConfiguration.configd")
  (global-name "com.apple.mDNSResponder"))
(allow system-socket (socket-domain AF_INET AF_INET6 AF_UNIX))
(allow network-outbound (remote ip))
(allow network-outbound (remote unix-socket (literal "/private/var/run/mDNSResponder")))
(deny network-outbound (remote ip "localhost:*"))
(deny syscall-unix (syscall-number 9 471))
"#;

pub(in crate::terminal) struct NativeState {
    base: PathBuf,
    user_home: PathBuf,
    tool_home: PathBuf,
    source: Option<String>,
    pi_resume: Option<PathBuf>,
    retained: bool,
    transient_files: Vec<TemporaryConfig>,
    _active: Option<fs::File>,
    agent: AgentTool,
}

impl NativeState {
    pub(in crate::terminal) fn prepare(
        db: &Db,
        home: &NoEndingHome,
        agent: AgentTool,
        session: Option<&str>,
        terminal_id: &str,
    ) -> Result<Self> {
        if !matches!(
            agent,
            AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Antigravity | AgentTool::Pi
        ) {
            return Err(super::unavailable(agent));
        }
        let root = home.root.join("terminal-state");
        ensure_private_dir(&root)?;
        let base = root.join(terminal_id);
        fs::DirBuilder::new().mode(0o700).create(&base)?;
        let result = Self::initialize(db, home, agent, session, base.clone());
        if result.is_err() {
            let _ = fs::remove_dir_all(base);
        }
        result
    }

    fn initialize(
        db: &Db,
        home: &NoEndingHome,
        agent: AgentTool,
        session: Option<&str>,
        base: PathBuf,
    ) -> Result<Self> {
        let base = base.canonicalize()?;
        let active = fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(base.join(ACTIVE_FILE))?;
        crate::platform::file_lock::try_lock(&active)?;
        let user_home = base.join("home");
        let roots = crate::skills::Roots::current()?;
        let (relative, original, configs): (_, _, &[&str]) = match agent {
            AgentTool::Pi => (".pi/agent", roots.pi, PI_CONFIGS),
            AgentTool::Codex => (".codex", roots.codex, CODEX_CONFIGS),
            AgentTool::ClaudeCode => (".claude", roots.claude, CLAUDE_CONFIGS),
            AgentTool::Antigravity => (
                ".gemini/antigravity-cli",
                roots.home.join(".gemini/antigravity-cli"),
                AGY_TOOL_CONFIGS,
            ),
            _ => return Err(super::unavailable(agent)),
        };
        let tool_home = user_home.join(relative);
        fs::create_dir_all(&tool_home)?;
        fs::create_dir(base.join("tmp"))?;
        for file in configs {
            copy_config(&original.join(file), &tool_home.join(file))?;
        }
        if agent == AgentTool::ClaudeCode {
            // The global preferences may contain unrelated project history.
            for directory in [&user_home, &tool_home] {
                fs::write(
                    directory.join(".claude.json"),
                    r#"{ "hasCompletedOnboarding": true }"#,
                )?;
            }
        }
        if agent == AgentTool::Antigravity {
            for file in AGY_CONFIGS {
                copy_config(
                    &roots.home.join(".gemini").join(file),
                    &user_home.join(".gemini").join(file),
                )?;
            }
        }
        let tool_transients = if agent == AgentTool::ClaudeCode {
            CLAUDE_TEMP_FILES
        } else {
            configs
        };
        let mut transient_files = vec![TemporaryConfig::open(&tool_home, tool_transients)?];
        match agent {
            AgentTool::ClaudeCode => {
                transient_files.push(TemporaryConfig::open(&user_home, &[".claude.json"])?)
            }
            AgentTool::Antigravity => transient_files.push(TemporaryConfig::open(
                &user_home.join(".gemini"),
                AGY_CONFIGS,
            )?),
            _ => {}
        }
        let mut pi_resume = None;
        if agent == AgentTool::Pi {
            fs::create_dir(tool_home.join("sessions"))?;
        }
        if let Some(id) = session {
            let bound = db.get_session(id)?.ok_or_else(|| other("会话不存在。"))?;
            if agent == AgentTool::Pi {
                pi_resume = Some(crate::terminal::native_history::seed_pi(
                    home, &bound, &tool_home,
                )?);
            } else {
                seed_session(&bound, &original, home, &tool_home)?;
            }
        }
        Ok(Self {
            base,
            user_home,
            tool_home,
            source: None,
            pi_resume,
            retained: false,
            transient_files,
            _active: Some(active),
            agent,
        })
    }

    pub(in crate::terminal) fn home(&self) -> &Path {
        &self.tool_home
    }

    pub(in crate::terminal) fn register_source(&mut self, db: &Db) -> Result<()> {
        let root = if self.agent == AgentTool::Pi {
            self.tool_home.join("sessions")
        } else {
            self.tool_home.clone()
        };
        let path = root
            .to_str()
            .ok_or_else(|| other("隔离工具目录需要 UTF-8 路径。"))?;
        self.source = Some(db.add_ingest_source(self.agent, path)?.id);
        Ok(())
    }

    pub(in crate::terminal) fn retain(&mut self) {
        self.retained = true;
    }

    pub(in crate::terminal) fn discard(mut self, db: &Db) {
        if let Some(id) = self.source.take() {
            let _ = db.remove_ingest_source(&id);
        }
    }

    pub(in crate::terminal) fn configure(&self, command: &mut CommandBuilder) {
        command.env("HOME", &self.user_home);
        command.env("TMPDIR", self.base.join("tmp"));
        for (var, dir) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            command.env(var, self.user_home.join(dir));
        }
        match self.agent {
            AgentTool::Pi => {
                command.env("PI_CODING_AGENT_DIR", &self.tool_home);
                command.env(
                    "PI_CODING_AGENT_SESSION_DIR",
                    self.tool_home.join("sessions"),
                );
            }
            AgentTool::Codex => command.env("CODEX_HOME", &self.tool_home),
            AgentTool::ClaudeCode => command.env("CLAUDE_CONFIG_DIR", &self.tool_home),
            _ => (),
        };
    }
}

struct TemporaryConfig {
    // Capture the directory before launch, and unlink through its descriptor.
    // A different path or a replacement symlink cannot redirect the cleanup.
    directory: fs::File,
    names: Vec<CString>,
}

impl TemporaryConfig {
    fn open(directory: &Path, names: &[&str]) -> Result<Self> {
        let directory = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(directory)?;
        Self::new(directory, names)
    }

    fn new(directory: fs::File, names: &[&str]) -> Result<Self> {
        let names = names
            .iter()
            .map(|name| CString::new(*name).map_err(other))
            .collect::<Result<_>>()?;
        Ok(Self { directory, names })
    }

    fn remove(&self) {
        for name in &self.names {
            let result = unsafe { libc::unlinkat(self.directory.as_raw_fd(), name.as_ptr(), 0) };
            if result != 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[terminal] isolated tool configuration cleanup failed: {error}");
                }
            }
        }
    }
}

impl Drop for NativeState {
    fn drop(&mut self) {
        for directory in &self.transient_files {
            directory.remove();
        }
        if !self.retained {
            let _ = fs::remove_dir_all(&self.base);
        }
    }
}

fn open_child(parent: &fs::File, name: &str, flags: i32) -> std::io::Result<fs::File> {
    use std::os::fd::FromRawFd;
    let name = CString::new(name).map_err(std::io::Error::other)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

/// Normal exits clean up through captured descriptors. Startup also reclaims
/// stale copies after a hard quit. The OS-held lock excludes other live hosts.
pub(crate) fn clean_stale_credentials(home: &NoEndingHome) {
    let path = home.root.join("terminal-state");
    let Ok(root) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
    else {
        return;
    };
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name
            .to_str()
            .filter(|name| uuid::Uuid::parse_str(name).is_ok())
        else {
            continue;
        };
        let Ok(base) = open_child(&root, name, libc::O_RDONLY | libc::O_DIRECTORY) else {
            continue;
        };
        let Ok(lock) = open_child(&base, ACTIVE_FILE, libc::O_RDWR | libc::O_NONBLOCK) else {
            continue;
        };
        if !lock.metadata().is_ok_and(|meta| meta.is_file())
            || crate::platform::file_lock::try_lock(&lock).is_err()
        {
            continue;
        }
        let Ok(user) = open_child(&base, "home", libc::O_RDONLY | libc::O_DIRECTORY) else {
            continue;
        };
        let clean = |parent: &fs::File, name: &str, files: &[&str]| {
            if let Ok(directory) = open_child(parent, name, libc::O_RDONLY | libc::O_DIRECTORY) {
                if let Ok(config) = TemporaryConfig::new(directory, files) {
                    config.remove();
                }
            }
        };
        if let Ok(pi) = open_child(&user, ".pi", libc::O_RDONLY | libc::O_DIRECTORY) {
            clean(&pi, "agent", PI_CONFIGS);
        }
        clean(&user, ".codex", CODEX_CONFIGS);
        clean(&user, ".claude", CLAUDE_TEMP_FILES);
        if let Ok(gemini) = open_child(&user, ".gemini", libc::O_RDONLY | libc::O_DIRECTORY) {
            clean(&gemini, "antigravity-cli", AGY_TOOL_CONFIGS);
            if let Ok(config) = TemporaryConfig::new(gemini, AGY_STALE_FILES) {
                config.remove();
            }
        }
        if let Ok(config) = TemporaryConfig::new(user, &[".claude.json"]) {
            config.remove();
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct TranscriptAdmission {
    agent: AgentTool,
    native_id: String,
    source: PathBuf,
    cwd: PathBuf,
    pub(crate) project: String,
    resume_session: Option<String>,
}

impl TranscriptAdmission {
    pub(crate) fn permits_previous(&self, session_id: &str, source: &str) -> bool {
        self.resume_session.as_deref() == Some(session_id)
            || crate::terminal::native_history::same_transcript(&self.source, Path::new(source))
    }

    pub(crate) fn accepts(&self, agent: AgentTool, native_id: &str, cwd: Option<&str>) -> bool {
        agent == self.agent
            && native_id == self.native_id
            && cwd
                .and_then(|cwd| Path::new(cwd).canonicalize().ok())
                .as_ref()
                == Some(&self.cwd)
    }
}

pub(in crate::terminal) struct RestrictedIdentity {
    base: PathBuf,
    tool_home: PathBuf,
    cwd: PathBuf,
    project: String,
    resume_session: Option<String>,
    admitted: Option<TranscriptAdmission>,
}

impl RestrictedIdentity {
    pub(in crate::terminal) fn new(
        state: &NativeState,
        scope: &FileScope,
        session: Option<&str>,
    ) -> Self {
        Self {
            base: state.base.clone(),
            tool_home: state.tool_home.clone(),
            cwd: scope.cwd.clone(),
            project: scope.project.clone(),
            resume_session: session.map(str::to_string),
            admitted: None,
        }
    }

    pub(in crate::terminal) fn admit(
        &mut self,
        db: &Db,
        agent: AgentTool,
        expected_native_id: Option<&str>,
        event: &crate::terminal::identity::NativeIdentityEvent,
    ) -> Result<bool> {
        if expected_native_id.is_some_and(|id| id != event.native_id)
            || event
                .cwd
                .as_ref()
                .is_some_and(|cwd| Path::new(cwd).canonicalize().ok().as_ref() != Some(&self.cwd))
        {
            return Ok(false);
        }
        let Some(source) = event.source_path.as_deref() else {
            return Ok(expected_native_id.is_some());
        };
        let Some(source) = transcript_path(
            &self.tool_home,
            agent,
            &event.native_id,
            Path::new(source),
            expected_native_id == Some(event.native_id.as_str()),
        ) else {
            // Some startup hooks fire before a transcript exists. Fixed identities
            // can report activity without granting permission to import that path.
            return Ok(false);
        };
        if let Some(admission) = &self.admitted {
            return Ok(admission.source == source);
        }
        let admission = TranscriptAdmission {
            agent,
            native_id: event.native_id.clone(),
            source,
            cwd: self.cwd.clone(),
            project: self.project.clone(),
            resume_session: self.resume_session.clone(),
        };
        if db
            .find_session_by_root_native_id(agent, &event.native_id)?
            .is_some_and(|old| !admission.permits_previous(&old.id, &old.source_path))
        {
            return Ok(false);
        }
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .mode(0o600)
            .write(true)
            .open(self.base.join(ADMISSION_FILE))?;
        serde_json::to_writer(&mut file, &admission)?;
        file.sync_all()?;
        self.admitted = Some(admission);
        Ok(true)
    }

    pub(in crate::terminal) fn source(&self) -> Option<&Path> {
        self.admitted
            .as_ref()
            .map(|admission| admission.source.as_path())
    }

    pub(in crate::terminal) fn permits_binding(&self, session: &crate::domain::Session) -> bool {
        self.admitted.as_ref().is_some_and(|admission| {
            admission.accepts(
                session.agent,
                &session.root_native_session_id,
                session.cwd.as_deref(),
            ) && session.project_id.as_deref() == Some(self.project.as_str())
                && crate::terminal::native_history::same_transcript(
                    &admission.source,
                    Path::new(&session.source_path),
                )
        })
    }
}

fn transcript_path(
    root: &Path,
    agent: AgentTool,
    id: &str,
    reported: &Path,
    prespecified: bool,
) -> Option<PathBuf> {
    if uuid::Uuid::parse_str(id).ok()?.to_string() != id || !reported.starts_with(root) {
        return None;
    }
    let file = match agent {
        AgentTool::Pi if reported.starts_with(root.join("sessions")) => {
            let stem = reported.file_stem()?.to_str()?;
            if reported.extension()? != "jsonl" || stem.rsplit('_').next()? != id {
                return None;
            }
            // Pi announces a new session before writing its first message. Pin
            // the host-assigned ID and path now; ingestion still verifies the file.
            if prespecified
                && fs::symlink_metadata(reported)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                let parent = reported.parent()?;
                if parent.canonicalize().ok()?.as_path() == parent {
                    return Some(reported.into());
                }
            }
            reported.to_path_buf()
        }
        AgentTool::Antigravity => {
            let database = root.join("conversations").join(format!("{id}.db"));
            if reported != database && !reported.starts_with(root.join("brain").join(id)) {
                return None;
            }
            database
        }
        AgentTool::ClaudeCode
            if reported.starts_with(root.join("projects"))
                && reported.file_name()?.to_str()? == format!("{id}.jsonl") =>
        {
            reported.to_path_buf()
        }
        AgentTool::Codex
            if reported.starts_with(root.join("sessions"))
                || reported.starts_with(root.join("archived_sessions")) =>
        {
            if !reported
                .file_name()?
                .to_str()?
                .ends_with(&format!("-{id}.jsonl"))
            {
                return None;
            }
            reported.to_path_buf()
        }
        _ => return None,
    };
    (file.canonicalize().ok().as_ref() == Some(&file) && file.is_file()).then_some(file)
}

/// Sources in an isolated tool store may only update the transcript selected
/// by its host. The policy lives outside the writable tool Home.
pub(crate) fn isolated_transcript(
    root: &Path,
    path: &Path,
) -> Option<crate::error::Result<TranscriptAdmission>> {
    // Only the application-owned terminal-state root grants admission. A tool's
    // writable history can contain another terminal-state/<uuid>/home tree.
    let physical = (!path.starts_with(root))
        .then(|| root.canonicalize().ok())
        .flatten();
    let root = physical.as_deref().unwrap_or(root);
    let mut components = path.strip_prefix(root).ok()?.components();
    let id = components.next()?.as_os_str().to_str()?;
    if uuid::Uuid::parse_str(id).is_err() || components.next()?.as_os_str() != "home" {
        return None;
    }
    let base = root.join(id);
    Some((|| {
        let admission: TranscriptAdmission =
            serde_json::from_slice(&fs::read(base.join(ADMISSION_FILE))?)?;
        if path != admission.source || path.canonicalize()? != path {
            return Err(other("记录不是隔离终端已核验的会话。"));
        }
        Ok(admission)
    })())
}

// Scanner checks are defensive as they also run before a database session
// exists. The binding check above independently uses the exact managed root.
fn isolated_stage(path: &Path) -> Option<&Path> {
    path.ancestors()
        .filter(|base| {
            base.parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "terminal-state")
                && base
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                && path.starts_with(base.join("home"))
                && fs::symlink_metadata(base.join(ACTIVE_FILE)).is_ok_and(|meta| meta.is_file())
        })
        .last()
}

pub(crate) fn native_source_is_physical(path: &Path) -> bool {
    isolated_stage(path).is_none() || path.canonicalize().is_ok_and(|physical| physical == path)
}

pub(crate) fn native_sqlite_is_physical(path: &Path) -> bool {
    if isolated_stage(path).is_none() {
        return true;
    }
    native_source_is_physical(path)
        && ["-wal", "-shm", "-journal"].iter().all(|suffix| {
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            match fs::symlink_metadata(sidecar) {
                Ok(metadata) => metadata.is_file(),
                Err(error) => error.kind() == std::io::ErrorKind::NotFound,
            }
        })
}

fn ensure_private_dir(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let meta = fs::symlink_metadata(path)?;
            if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
                return Err(other("隔离工具状态目录不是私有普通目录。"));
            }
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn copy_config(source: &Path, destination: &Path) -> Result<()> {
    match fs::symlink_metadata(source) {
        Ok(meta) if meta.is_file() => {
            fs::copy(source, destination)?;
            fs::set_permissions(destination, fs::Permissions::from_mode(0o600))?;
        }
        Ok(_) => {} // Do not follow links to an unrelated project or credential.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn seed_session(
    session: &crate::domain::Session,
    original: &Path,
    home: &NoEndingHome,
    state: &Path,
) -> Result<()> {
    if matches!(session.agent, AgentTool::Codex | AgentTool::ClaudeCode) {
        crate::terminal::native_history::require_admission(
            &home.root.join("terminal-state"),
            Path::new(&session.source_path),
            session,
        )?;
        return crate::terminal::native_history::seed(
            session.agent,
            &session.root_native_session_id,
            Path::new(&session.source_path),
            original,
            &home.root.join("terminal-state"),
            state,
        );
    }
    crate::terminal::native_history::require_admission(
        &home.root.join("terminal-state"),
        Path::new(&session.source_path),
        session,
    )?;
    let source = Path::new(&session.source_path)
        .canonicalize()
        .map_err(|_| other("隔离续接找不到已记录会话的原始记录。"))?;
    let original = original.canonicalize().ok();
    let relative = original
        .as_ref()
        .and_then(|original| source.strip_prefix(original).ok());
    let isolated_root = home.root.join("terminal-state").canonicalize()?;
    let relative = relative
        .or_else(|| {
            // Previous isolated launches contain exactly the same tool layout.
            let mut path = source.strip_prefix(&isolated_root).ok()?.components();
            path.next()?;
            if path.next()?.as_os_str() != "home" {
                return None;
            }
            path.next()?;
            if session.agent == AgentTool::Antigravity {
                path.next()?;
            }
            Some(path.as_path())
        })
        .ok_or_else(|| other("旧会话记录不在可核验的运行工具目录，已拒绝隔离续接。"))?;
    if session.agent != AgentTool::Antigravity
        || session.source_kind != "antigravity_cli_conversation"
    {
        return Err(other("该会话格式不支持隔离续接。"));
    }
    super::antigravity::seed(&source, relative, state, &session.root_native_session_id)
}

pub(in crate::terminal) struct Prepared {
    pub(in crate::terminal) command: CommandBuilder,
}

fn rule(output: &mut String, operation: &str, filter: &str, path: &Path) -> Result<()> {
    let value = path
        .to_str()
        .ok_or_else(|| other("隔离路径需要 UTF-8 编码。"))?;
    // JSON string escape sequences for quotes, backslashes and the ASCII
    // spacing characters are valid SBPL. Reject characters requiring \u.
    if value.chars().any(char::is_control) {
        return Err(other("隔离路径不能包含控制字符。"));
    }
    output.push_str(&format!(
        "({operation} ({filter} {}))\n",
        serde_json::to_string(value)?
    ));
    Ok(())
}

// The official managed Pi launcher lives next to the user's configuration.
// It needs the installation's version pointer and the active release, not the agent directory.
fn pi_runtime_files(
    executable: &Path,
    profile: &mut String,
    files: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    // npm installs may execute the package entry directly via a symlink.
    if let Some(package) = executable.ancestors().find(|path| {
        path.ends_with("node_modules/@earendil-works/pi-coding-agent")
            || path.ends_with("node_modules/@mariozechner/pi-coding-agent")
    }) {
        rule(
            profile,
            "allow file-read* file-map-executable",
            "subpath",
            package,
        )?;
        return Ok(());
    }
    let Some(bin) = executable.parent().filter(|bin| bin.ends_with("agent/bin")) else {
        return Ok(());
    };
    if executable.file_name().is_none_or(|name| name != "pi") {
        return Ok(());
    }
    let install = bin.parent().unwrap().join("install");
    let pointer = install.join("current-version");
    if !pointer.is_file() {
        return Ok(());
    }
    if pointer.canonicalize()? != pointer {
        return Err(other("Pi 安装版本指针不是物理文件。"));
    }
    let version = fs::read_to_string(&pointer)?;
    let version = version.trim();
    if version.is_empty()
        || matches!(version, "." | "..")
        || !version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
    {
        return Err(other("Pi 安装版本无效。"));
    }
    let release = install.join("releases").join(version);
    if release.canonicalize()? != release || !release.is_dir() {
        return Err(other("Pi 安装目录不可用。"));
    }
    files.insert(pointer);
    rule(
        profile,
        "allow file-read* file-map-executable",
        "subpath",
        &release,
    )?;
    for parent in release.ancestors().skip(1) {
        rule(profile, "allow file-read-metadata", "literal", parent)?;
    }
    Ok(())
}

impl Prepared {
    pub(in crate::terminal) fn prepare(
        cmd: &AgentToolCommand,
        scope: &FileScope,
        state: &NativeState,
        runtime_files: &[PathBuf],
        local_ports: &[u16],
        rpc_socket: Option<&Path>,
        terminal_device: Option<&Path>,
    ) -> Result<Self> {
        let executable = Path::new(&cmd.program).canonicalize()?;
        if !executable.is_file() {
            return Err(other("隔离终端找不到运行工具的可执行文件。"));
        }
        let mut profile = String::from(PROFILE);
        if let Some(device) = terminal_device {
            rule(
                &mut profile,
                "allow file-read* file-write* file-ioctl",
                "literal",
                &device.canonicalize()?,
            )?;
            rule(
                &mut profile,
                "allow file-read* file-write* file-ioctl",
                "literal",
                Path::new("/dev/tty"),
            )?;
        }
        if matches!(state.agent, AgentTool::Antigravity | AgentTool::Pi) {
            profile.push_str(
                r#"
(allow network-bind (local ip "localhost:*"))
(allow network-inbound (local ip "localhost:*"))
"#,
            );
        }

        let mut read_only = BTreeSet::from([executable.clone()]);
        if let Ok(exe) = std::env::current_exe().and_then(fs::canonicalize) {
            read_only.insert(exe);
        }
        if let Ok(exe) = crate::cli::executable().and_then(|exe| Ok(exe.canonicalize()?)) {
            read_only.insert(exe);
        }
        let mut path = Vec::new();
        let node_bin = crate::platform::exec_resolver::nvm_node_bin(Path::new(&cmd.program))
            .map(Path::to_path_buf)
            .or_else(|| {
                std::env::var_os("PATH").and_then(|path| {
                    std::env::split_paths(&path).find(|bin| {
                        crate::platform::exec_resolver::nvm_node_bin(&bin.join("node")).is_some()
                    })
                })
            });
        if state.agent == AgentTool::Pi && node_bin.is_none() {
            if let Some(node) = crate::platform::exec_resolver::pi_node_executable() {
                let node = node.canonicalize()?;
                if let Some(bin) = node.parent() {
                    path.push(bin.to_path_buf());
                    read_only.insert(node);
                }
            }
        }
        if let Some(bin) = &node_bin {
            let root = bin
                .parent()
                .ok_or_else(|| other("Node 安装路径无效。"))?
                .canonicalize()?;
            rule(
                &mut profile,
                "allow file-read* file-map-executable",
                "subpath",
                &root,
            )?;
            for parent in root.ancestors().skip(1) {
                rule(&mut profile, "allow file-read-metadata", "literal", parent)?;
            }
            path.push(bin.clone());
        }
        if let Ok(ne) = crate::cli::executable() {
            if let Some(bin) = ne.parent() {
                path.push(bin.to_path_buf());
            }
        }
        path.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
        if state.agent == AgentTool::Pi {
            pi_runtime_files(&executable, &mut profile, &mut read_only)?;
        }
        for file in read_only {
            rule(
                &mut profile,
                "allow file-read* file-map-executable",
                "literal",
                &file,
            )?;
            for parent in file.ancestors().skip(1) {
                rule(&mut profile, "allow file-read-metadata", "literal", parent)?;
            }
        }
        for root in &scope.writable {
            rule(
                &mut profile,
                "allow file-read* file-write* file-map-executable",
                "subpath",
                root,
            )?;
            for parent in root.ancestors().skip(1) {
                rule(&mut profile, "allow file-read-metadata", "literal", parent)?;
            }
        }
        if let Some(root) = &scope.protected_home {
            rule(
                &mut profile,
                "deny file-read* file-write* file-map-executable",
                "subpath",
                root,
            )?;
        }
        for root in &scope.own_home_paths {
            rule(
                &mut profile,
                "allow file-read* file-write* file-map-executable",
                "subpath",
                root,
            )?;
        }
        for root in &scope.excluded {
            rule(
                &mut profile,
                "deny file-read* file-write* file-map-executable",
                "subpath",
                root,
            )?;
        }
        let state_parent = state
            .base
            .parent()
            .ok_or_else(|| other("隔离工具目录没有父目录。"))?;
        rule(
            &mut profile,
            "deny file-read* file-write* file-map-executable",
            "subpath",
            state_parent,
        )?;
        rule(
            &mut profile,
            "allow file-read* file-write* file-map-executable",
            "subpath",
            &state.base,
        )?;
        rule(
            &mut profile,
            "deny file-read* file-write*",
            "literal",
            &state.base.join(ADMISSION_FILE),
        )?;
        rule(
            &mut profile,
            "deny file-read* file-write*",
            "literal",
            &state.base.join(ACTIVE_FILE),
        )?;
        for directory in [&state.base, &state.user_home, &state.tool_home] {
            rule(&mut profile, "deny file-write-unlink", "literal", directory)?;
        }
        if state.agent == AgentTool::Pi {
            rule(
                &mut profile,
                "deny file-write-unlink",
                "literal",
                &state.user_home.join(".pi"),
            )?;
        }
        if state.agent == AgentTool::Antigravity {
            rule(
                &mut profile,
                "deny file-write-unlink",
                "literal",
                &state.user_home.join(".gemini"),
            )?;
        }
        // Ingestion runs in the host. Do not permit a terminal to put a
        // symlink in any directory the host traverses as a transcript store.
        for name in [
            "sessions",
            "archived_sessions",
            "projects",
            "conversations",
            "brain",
        ] {
            let path = state.tool_home.join(name);
            let value = path
                .to_str()
                .ok_or_else(|| other("隔离工具路径编码无效。"))?;
            profile.push_str(&format!(
                "(deny file-write-create (require-all (subpath {}) (vnode-type SYMLINK)))\n",
                serde_json::to_string(value)?
            ));
        }
        for parent in state.base.ancestors().skip(1) {
            rule(&mut profile, "allow file-read-metadata", "literal", parent)?;
        }
        for file in runtime_files {
            if let Ok(path) = file.canonicalize() {
                rule(
                    &mut profile,
                    "allow file-read* file-map-executable",
                    "literal",
                    &path,
                )?;
                for parent in path.ancestors().skip(1) {
                    rule(&mut profile, "allow file-read-metadata", "literal", parent)?;
                }
            }
        }
        let mut ports: BTreeSet<_> = local_ports.iter().copied().collect();
        if matches!(state.agent, AgentTool::Antigravity | AgentTool::Pi) {
            ports.extend(super::system_proxy::loopback_ports());
        }
        for port in ports {
            profile.push_str(&format!(
                "(allow network-outbound (remote tcp \"localhost:{port}\"))\n"
            ));
        }

        if let Some(socket) = rpc_socket {
            let path = socket.canonicalize()?;
            let value = path
                .to_str()
                .ok_or_else(|| other("终端代理地址编码无效。"))?;
            // A project can own /tmp. Its child must still be unable to replace
            // any Home's authenticated broker endpoint.
            profile.push_str(
                r#"(deny file-write* (regex #"^/private/tmp/ne-terminal-[0-9a-f-]+(/|$)"))"#,
            );
            profile.push('\n');
            profile.push_str(&format!(
                "(allow network-outbound (remote unix-socket (literal {})))\n",
                serde_json::to_string(value)?
            ));
            rule(&mut profile, "allow file-read-metadata", "literal", &path)?;
            for parent in path.ancestors().skip(1) {
                rule(&mut profile, "allow file-read-metadata", "literal", parent)?;
            }
        }
        // sandbox-exec reports profile/OS failures before the CLI can execute.
        let capability = Command::new(SANDBOX)
            .args(["-p", &profile, "/usr/bin/true"])
            .current_dir(&scope.cwd)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !capability.success() {
            return Err(other("macOS 无法应用终端文件隔离，已拒绝启动。"));
        }
        let path = std::env::join_paths(path).map_err(other)?;
        let no_daemon = state.agent == AgentTool::Codex
            && codex_supports_no_daemon(&executable, state, &path, node_bin.as_deref());
        let mut command = CommandBuilder::new(SANDBOX);
        command.env_clear();
        command.cwd(&scope.cwd);
        command.args([
            OsString::from("-p"),
            OsString::from(profile),
            executable.into_os_string(),
        ]);
        if no_daemon {
            // Codex's daemon inspects the process table via ps. A supported
            // foreground app-server stays inside the terminal's OS session.
            command.arg("--no-daemon");
        }
        if let Some(resume) = &state.pi_resume {
            // Pi receives option/value pairs (including its identity extension)
            // followed by an optional literal message. Replace only the selector.
            let index = cmd
                .args
                .chunks_exact(2)
                .take_while(|pair| pair[0] != "--")
                .position(|pair| pair[0] == "--session")
                .ok_or_else(|| other("Pi 续接命令缺少会话选择参数。"))?
                * 2
                + 1;
            command.args(&cmd.args[..index]);
            command.arg(resume);
            command.args(&cmd.args[index + 1..]);
        } else {
            command.args(&cmd.args);
        }
        command.env("PATH", path);
        command.env("SHELL", "/bin/sh");
        command.env("LANG", "en_US.UTF-8");
        let credentials: &[&str] = match state.agent {
            AgentTool::Pi => &[
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "GEMINI_API_KEY",
                "OPENROUTER_API_KEY",
                "GROQ_API_KEY",
                "XAI_API_KEY",
                "MISTRAL_API_KEY",
                "DEEPSEEK_API_KEY",
                "AI_GATEWAY_API_KEY",
            ],
            AgentTool::Codex => &["OPENAI_API_KEY"],
            AgentTool::ClaudeCode => &["ANTHROPIC_API_KEY"],
            AgentTool::Antigravity => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            _ => &[],
        };
        for &name in credentials {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        if state.agent == AgentTool::ClaudeCode {
            command.env("CLAUDE_CODE_TMPDIR", state.base.join("tmp"));
        }
        if state.agent == AgentTool::Antigravity {
            command.env("GODEBUG", "netdns=go");
        }
        state.configure(&mut command);
        Ok(Self { command })
    }
}

type CodexCapabilities = HashMap<PathBuf, (SystemTime, u64, bool)>;

fn codex_supports_no_daemon(
    executable: &Path,
    state: &NativeState,
    path: &std::ffi::OsStr,
    node_bin: Option<&Path>,
) -> bool {
    static CACHE: OnceLock<Mutex<CodexCapabilities>> = OnceLock::new();
    let Ok(metadata) = executable.metadata() else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    let cache = CACHE.get_or_init(Mutex::default);
    if let Ok(cache) = cache.lock() {
        if let Some((_, _, supported)) = cache
            .get(executable)
            .filter(|(mtime, bytes, _)| *mtime == modified && *bytes == metadata.len())
        {
            return *supported;
        }
    }
    let Ok(supported) = probe_codex_no_daemon(executable, state, path, node_bin) else {
        return false;
    };
    if let Ok(mut cache) = cache.lock() {
        cache.insert(executable.into(), (modified, metadata.len(), supported));
    }
    supported
}

fn probe_codex_no_daemon(
    executable: &Path,
    state: &NativeState,
    path: &std::ffi::OsStr,
    node_bin: Option<&Path>,
) -> std::io::Result<bool> {
    let temp = state.base.join("tmp");
    let stdout_path = temp.join(crate::storage::new_id());
    let mut stdout = fs::OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .read(true)
        .write(true)
        .open(&stdout_path)?;
    fs::remove_file(stdout_path)?;
    // The probe has its own read-only profile and a credential-free HOME.
    // In particular it cannot read the launch project's files or the staged
    // configuration, and it has no network allowance.
    let mut profile = String::from(
        r#"
(version 1)
(deny default)
(allow process-exec process-fork sysctl-read)
(allow signal (target self))
(allow file-read* file-map-executable
  (subpath "/System") (subpath "/bin") (subpath "/usr/bin")
  (subpath "/usr/lib") (subpath "/usr/libexec") (subpath "/usr/share")
  (subpath "/private/etc") (literal "/")
  (literal "/dev/null") (literal "/dev/urandom") (literal "/dev/random"))
"#,
    );
    let readonly = |profile: &mut String, filter, root: &Path| -> std::io::Result<()> {
        rule(
            profile,
            "allow file-read* file-map-executable",
            filter,
            root,
        )
        .map_err(std::io::Error::other)?;
        for parent in root.ancestors().skip(1) {
            rule(profile, "allow file-read-metadata", "literal", parent)
                .map_err(std::io::Error::other)?;
        }
        Ok(())
    };
    readonly(&mut profile, "literal", executable)?;
    readonly(&mut profile, "subpath", &temp)?;
    if let Some(node) = node_bin.and_then(Path::parent) {
        readonly(&mut profile, "subpath", &node.canonicalize()?)?;
    }
    let mut child = Command::new(SANDBOX)
        .args(["-p", &profile])
        .arg(executable)
        .arg("--help")
        .current_dir(&temp)
        .env_clear()
        .env("PATH", path)
        .env("HOME", &temp)
        .env("CODEX_HOME", &temp)
        .env("TMPDIR", &temp)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(stdout.try_clone()?)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(std::io::Error::other("Codex capabilities unavailable"));
            }
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    stdout.seek(SeekFrom::Start(0))?;
    let mut help = String::new();
    stdout.take(128 * 1024).read_to_string(&mut help)?;
    Ok(help
        .lines()
        .any(|line| line.split_whitespace().next() == Some("--no-daemon")))
}

#[derive(Clone, Debug)]
pub(in crate::terminal) struct ProcessGroup(Arc<Mutex<Option<i32>>>);

impl ProcessGroup {
    pub(in crate::terminal) fn start(pid: Option<u32>) -> Result<Self> {
        let pid = pid
            .and_then(|pid| i32::try_from(pid).ok())
            .filter(|pid| *pid > 1)
            .ok_or_else(|| other("无法核验隔离终端的进程组。"))?;
        if unsafe { libc::getpgid(pid) } != pid || unsafe { libc::getsid(pid) } != pid {
            return Err(other("隔离终端的进程组不独立，已拒绝启动。"));
        }
        Ok(Self(Arc::new(Mutex::new(Some(pid)))))
    }

    pub(crate) fn wait_before_reap(&self) {
        let pid = *self.0.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(pid) = pid {
            loop {
                let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid as libc::id_t,
                        info.as_mut_ptr(),
                        libc::WEXITED | libc::WNOWAIT,
                    )
                };
                if result == 0
                    || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                {
                    break;
                }
            }
        }
        let _ = self.kill_group();
    }

    fn kill_group(&self) -> std::io::Result<()> {
        let Some(group) = self.0.lock().unwrap_or_else(|err| err.into_inner()).take() else {
            return Ok(());
        };
        for pid in terminal_session_members(group) {
            // An ordinary job may have its own process group without being
            // independent of the PTY's session.
            if unsafe { libc::getsid(pid) } == group {
                unsafe {
                    libc::kill(pid, libc::SIGSTOP);
                }
            }
        }
        for pid in terminal_session_members(group) {
            if unsafe { libc::getsid(pid) } == group {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        if unsafe { libc::kill(-group, libc::SIGKILL) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }
}

fn terminal_session_members(session: i32) -> Vec<i32> {
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let cap = (count as usize).saturating_add(128);
    let mut pids = vec![0i32; cap];
    let size = std::mem::size_of_val(pids.as_slice()) as i32;
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(count.max(0) as usize);
    pids.retain(|&pid| pid > 1 && unsafe { libc::getsid(pid) } == session);
    pids
}

impl portable_pty::ChildKiller for ProcessGroup {
    fn kill(&mut self) -> std::io::Result<()> {
        self.kill_group()
    }
    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{fs::symlink, net::UnixListener};

    fn state_under(root: &Path, agent: AgentTool) -> NativeState {
        stage_at(root.join("state").join(agent.as_str()), agent)
    }

    fn stage_at(base: PathBuf, agent: AgentTool) -> NativeState {
        let user_home = base.join("home");
        let tool_home = user_home.join(match agent {
            AgentTool::Pi => ".pi/agent",
            AgentTool::Codex => ".codex",
            AgentTool::ClaudeCode => ".claude",
            AgentTool::Antigravity => ".gemini/antigravity-cli",
            _ => ".state",
        });
        fs::create_dir_all(&tool_home).unwrap();
        fs::create_dir(base.join("tmp")).unwrap();
        NativeState {
            base,
            user_home,
            tool_home,
            source: None,
            pi_resume: None,
            retained: false,
            transient_files: Vec::new(),
            _active: None,
            agent,
        }
    }

    fn execute(prepared: Prepared, cwd: &Path) -> std::process::Output {
        let argv = prepared.command.get_argv();
        let mut process = Command::new(&argv[0]);
        process.args(&argv[1..]).current_dir(cwd).env_clear();
        for (name, value) in prepared.command.iter_extra_env_as_str() {
            process.env(name, value);
        }
        process.output().unwrap()
    }

    #[test]
    fn isolated_identity_rejects_a_foreign_native_id_and_cwd_before_ingestion() {
        use crate::terminal::identity::NativeIdentityEvent;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let stage_root = root.join("terminal-state");
        fs::create_dir(&stage_root).unwrap();
        let base = stage_root.join(crate::storage::new_id());
        fs::create_dir(&base).unwrap();
        let state = stage_at(base, AgentTool::Codex);
        let project = root.join("project");
        let other_project = root.join("other");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&other_project).unwrap();
        let scope = FileScope {
            project: "p".into(),
            agent: None,
            cwd: project.clone(),
            writable: BTreeSet::from([project.clone()]),
            excluded: BTreeSet::new(),
            protected_home: None,
            own_home_paths: BTreeSet::new(),
        };
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let agent = AgentTool::Codex;
        let foreign = crate::storage::new_id();
        let current = crate::storage::new_id();
        let foreign_session = db
            .upsert_logical_session_unchecked(
                agent,
                &foreign,
                None,
                other_project.to_str(),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        let transcripts = state.tool_home.join("sessions");
        fs::create_dir(&transcripts).unwrap();
        let event = |id: &str, cwd: &Path| {
            let path = transcripts.join(format!("rollout-test-{id}.jsonl"));
            fs::write(&path, "").unwrap();
            NativeIdentityEvent {
                native_id: id.into(),
                cwd: Some(cwd.to_str().unwrap().into()),
                source_path: Some(path.to_str().unwrap().into()),
                source: Some("SessionStart".into()),
                activity: None,
                input: None,
            }
        };
        let spoof = event(&foreign, &project);
        let mut identity = RestrictedIdentity::new(&state, &scope, None);
        assert!(!identity.admit(&db, agent, None, &spoof).unwrap());
        assert!(!identity
            .admit(&db, agent, None, &event(&current, &other_project))
            .unwrap());
        let genuine = event(&current, &project);
        assert!(identity.admit(&db, agent, None, &genuine).unwrap());
        assert!(!identity.admit(&db, agent, Some(&current), &spoof).unwrap());
        assert!(
            isolated_transcript(&stage_root, Path::new(spoof.source_path.as_ref().unwrap()))
                .unwrap()
                .is_err()
        );

        let path = genuine.source_path.as_deref().unwrap();
        let metadata = serde_json::json!({});
        assert!(db
            .upsert_logical_session(
                agent,
                &foreign,
                None,
                None,
                project.to_str(),
                None,
                None,
                None,
                None,
                "test",
                path,
                &metadata
            )
            .is_err());
        assert!(db
            .upsert_logical_session(
                agent,
                &current,
                None,
                None,
                other_project.to_str(),
                None,
                None,
                None,
                None,
                "test",
                path,
                &metadata
            )
            .is_err());
        assert_eq!(
            db.get_session(&foreign_session)
                .unwrap()
                .unwrap()
                .cwd
                .as_deref(),
            other_project.to_str()
        );
        assert!(db
            .upsert_logical_session(
                agent,
                &current,
                None,
                None,
                project.to_str(),
                None,
                None,
                None,
                None,
                "test",
                path,
                &metadata
            )
            .is_ok());
    }

    #[test]
    fn admission_is_only_read_under_the_configured_outer_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let managed = root.join("noending/terminal-state");
        let outer = managed.join(crate::storage::new_id());
        let nested = outer
            .join("home/.codex/terminal-state")
            .join(crate::storage::new_id());
        let ordinary = root
            .join("ordinary/terminal-state")
            .join(crate::storage::new_id());
        for base in [&outer, &nested, &ordinary] {
            fs::create_dir_all(base.join("home")).unwrap();
            fs::write(base.join(ACTIVE_FILE), "").unwrap();
        }
        let lookalike = nested.join("home/record.jsonl");
        fs::write(&lookalike, "").unwrap();
        let admission = TranscriptAdmission {
            agent: AgentTool::Codex,
            native_id: crate::storage::new_id(),
            source: lookalike.clone(),
            cwd: root.clone(),
            project: "outer".into(),
            resume_session: None,
        };
        fs::write(
            nested.join(ADMISSION_FILE),
            serde_json::to_vec(&admission).unwrap(),
        )
        .unwrap();
        assert!(isolated_transcript(&managed, &lookalike).unwrap().is_err());
        assert_eq!(isolated_stage(&lookalike), Some(outer.as_path()));
        fs::write(
            outer.join(ADMISSION_FILE),
            serde_json::to_vec(&admission).unwrap(),
        )
        .unwrap();
        assert!(isolated_transcript(&managed, &lookalike).unwrap().is_ok());
        assert!(isolated_transcript(&managed, &ordinary.join("home/record.jsonl")).is_none());
    }

    #[test]
    #[ignore = "requires the four locally installed CLI executables, no credentials or model request"]
    fn installed_cli_launches_under_the_real_pty_policy() {
        use crate::adapters::ExecOptions;
        use crate::platform::exec_resolver::AgentToolInstallation;
        use std::io::Read;
        use std::time::{Duration, Instant};

        let mut failures = Vec::new();
        for (agent, key) in [
            (AgentTool::Codex, "NE_TEST_CODEX"),
            (AgentTool::ClaudeCode, "NE_TEST_CLAUDE"),
            (AgentTool::Antigravity, "NE_TEST_AGY"),
            (AgentTool::Pi, "NE_TEST_PI"),
        ] {
            let program = std::env::var(key)
                .unwrap_or_else(|_| panic!("{key} must name the installed executable"));
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let scope = FileScope {
                project: "probe".into(),
                agent: None,
                cwd: root.join("project"),
                writable: BTreeSet::from([root.join("project")]),
                excluded: BTreeSet::new(),
                protected_home: None,
                own_home_paths: BTreeSet::new(),
            };
            fs::create_dir(&scope.cwd).unwrap();
            let state = state_under(&root, agent);
            let version = AgentToolCommand {
                program: program.clone(),
                args: vec!["--version".into()],
                cwd: Some(scope.cwd.clone()),
            };
            let mut version_cmd =
                Prepared::prepare(&version, &scope, &state, &[], &[], None, None).unwrap();
            for name in [
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "GEMINI_API_KEY",
                "GOOGLE_API_KEY",
            ] {
                version_cmd.command.env_remove(name);
            }
            let version = execute(version_cmd, &scope.cwd);
            eprintln!(
                "{agent:?} version: status={} stdout={} stderr={}",
                version.status,
                String::from_utf8_lossy(&version.stdout).trim(),
                String::from_utf8_lossy(&version.stderr)
                    .chars()
                    .take(250)
                    .collect::<String>()
            );

            let install = AgentToolInstallation {
                agent,
                executable_path: program,
                version: None,
            };
            let command = crate::adapters::adapter_for(agent)
                .build_new_command(&install, &ExecOptions::default(), Some(&scope.cwd))
                .unwrap();
            let pty = crate::terminal::spawn::PtyPair::open().unwrap();
            let device = pty.device().expect("macOS PTY device");
            let prepared =
                Prepared::prepare(&command, &scope, &state, &[], &[], None, Some(&device)).unwrap();
            let mut command = prepared.command;
            for name in [
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "GEMINI_API_KEY",
                "GOOGLE_API_KEY",
            ] {
                command.env_remove(name);
            }
            command.env("TERM", "xterm-256color");
            let mut reader = pty.take_reader().unwrap();
            let _writer = pty.take_writer().unwrap();
            let mut child = pty.spawn_command(&command).unwrap();
            let group = ProcessGroup::start(child.process_id()).unwrap();
            let _master = pty.into_master();
            let (send, recv) = std::sync::mpsc::channel();
            let reader = std::thread::spawn(move || {
                let mut bytes = [0; 4096];
                while let Ok(n) = reader.read(&mut bytes) {
                    if n == 0 || send.send(bytes[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            let start = Instant::now();
            let mut output = Vec::new();
            while start.elapsed() < Duration::from_secs(4) {
                if let Ok(bytes) = recv.recv_timeout(Duration::from_millis(250)) {
                    output.extend(bytes);
                }
            }
            let alive = unsafe { libc::kill(child.process_id().unwrap() as i32, 0) } == 0;
            let early = child.try_wait().unwrap().map(|status| status.exit_code());
            group.kill_group().unwrap();
            child.wait().unwrap();
            reader.join().unwrap();
            let text = String::from_utf8_lossy(&output);
            eprintln!(
                "{agent:?} tui: alive={alive} early={early:?} output={}",
                text.chars()
                    .filter(|ch| !ch.is_control())
                    .take(640)
                    .collect::<String>()
            );
            if !version.status.success() || early.is_some() || output.is_empty() {
                failures.push(agent);
            }
        }
        assert!(
            failures.is_empty(),
            "{failures:?} failed the interactive compatibility probe"
        );
    }

    #[test]
    #[ignore = "requires installed Codex and Claude Code, with synthetic local history only"]
    fn installed_codex_and_claude_resume_only_the_selected_local_history() {
        use crate::{adapters::ExecOptions, platform::exec_resolver::AgentToolInstallation};
        use std::{
            io::{Read, Write},
            time::{Duration, Instant},
        };

        const MARKER: &str = "noending-local-resume-fixture";
        let timestamp = "2026-01-02T03:04:05.000Z";
        let mut failures = Vec::new();
        for (agent, probe) in [
            (AgentTool::Codex, "NE_TEST_CODEX"),
            (AgentTool::ClaudeCode, "NE_TEST_CLAUDE"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let base = root.path().canonicalize().unwrap();
            let home = NoEndingHome::new(base.join("noending").to_str().unwrap(), None).unwrap();
            home.ensure_dirs().unwrap();
            let stages = home.root.join("terminal-state");
            fs::create_dir(&stages).unwrap();
            let state = stage_at(stages.join(crate::storage::new_id()), agent);
            let db = Db::open(&home.db_path).unwrap();
            let cwd = base.join("project");
            let original = base.join("original-cli-data");
            fs::create_dir(&cwd).unwrap();
            assert!(Command::new("/usr/bin/git")
                .arg("init")
                .current_dir(&cwd)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success());
            let id = crate::storage::new_id();
            let other = crate::storage::new_id();
            let fixture = |id: &str, text: &str| {
                let (relative, lines) = if agent == AgentTool::Codex {
                    (
                        PathBuf::from(format!(
                            "sessions/2026/01/02/rollout-2026-01-02T03-04-05-{id}.jsonl"
                        )),
                        vec![
                            serde_json::json!({"type":"session_meta","timestamp":timestamp,"payload":{
                                "id":id,"cwd":cwd,"timestamp":timestamp,"originator":"codex_cli_rs",
                                "cli_version":"0.175.0","source":"cli","model_provider":"offline_fixture"
                            }}),
                            serde_json::json!({"type":"event_msg","timestamp":timestamp,
                            "payload":{"type":"user_message","message":text,"images":[],"local_images":[],"text_elements":[]}}),
                            serde_json::json!({"type":"response_item","timestamp":timestamp,"payload":{
                                "type":"message","role":"user","content":[{"type":"input_text","text":text}]
                            }}),
                        ],
                    )
                } else {
                    let encoded: String = cwd
                        .to_string_lossy()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                        .collect();
                    (
                        PathBuf::from(format!("projects/{encoded}/{id}.jsonl")),
                        vec![
                            serde_json::json!({"type":"user","uuid":crate::storage::new_id(),
                            "parentUuid":null,"cwd":cwd,"sessionId":id,"timestamp":timestamp,
                            "version":"2.1.304","isSidechain":false,"userType":"external",
                            "message":{"role":"user","content":text}}),
                        ],
                    )
                };
                let source = original.join(&relative);
                fs::create_dir_all(source.parent().unwrap()).unwrap();
                fs::write(
                    &source,
                    lines
                        .iter()
                        .map(|line| format!("{line}\n"))
                        .collect::<String>(),
                )
                .unwrap();
                relative
            };
            let relative = fixture(&id, MARKER);
            let neighboring = fixture(&other, "separate-local-fixture");
            let stored = db
                .upsert_logical_session(
                    agent,
                    &id,
                    None,
                    None,
                    cwd.to_str(),
                    None,
                    None,
                    None,
                    None,
                    "fixture",
                    original.join(&relative).to_str().unwrap(),
                    &serde_json::json!({}),
                )
                .unwrap()
                .0;
            seed_session(
                &db.get_session(&stored).unwrap().unwrap(),
                &original,
                &home,
                &state.tool_home,
            )
            .unwrap();
            assert!(state.tool_home.join(&relative).exists());
            assert!(!state.tool_home.join(neighboring).exists());

            if agent == AgentTool::Codex {
                fs::write(
                    state.tool_home.join("config.toml"),
                    format!(
                        r#"
model_provider = "offline_fixture"
[model_providers.offline_fixture]
name = "Offline fixture"
base_url = "http://127.0.0.1:9/v1"
wire_api = "responses"
[projects."{}"]
trust_level = "trusted"
"#,
                        cwd.display()
                    ),
                )
                .unwrap();
            } else {
                let fixture_preferences = serde_json::json!({
                    "hasCompletedOnboarding": true, "theme": "dark",
                    "customApiKeyResponses": {"approved": ["fixture-not-a-secret"], "rejected": []},
                    "projects": { (cwd.to_str().unwrap()): { "hasTrustDialogAccepted":true } }
                })
                .to_string();
                for directory in [&state.user_home, &state.tool_home] {
                    fs::write(directory.join(".claude.json"), &fixture_preferences).unwrap();
                }
            }
            let install = AgentToolInstallation {
                agent,
                executable_path: std::env::var(probe).unwrap(),
                version: None,
            };
            let command = crate::adapters::adapter_for(agent)
                .build_resume_command(&install, &ExecOptions::default(), &id, Some(&cwd), None)
                .unwrap();
            let scope = FileScope {
                project: "probe".into(),
                agent: None,
                cwd: cwd.clone(),
                writable: BTreeSet::from([cwd]),
                excluded: BTreeSet::new(),
                protected_home: None,
                own_home_paths: BTreeSet::new(),
            };
            let pty = crate::terminal::spawn::PtyPair::open().unwrap();
            let device = pty.device().unwrap();
            let mut command =
                Prepared::prepare(&command, &scope, &state, &[], &[], None, Some(&device))
                    .unwrap()
                    .command;
            for name in [
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "GEMINI_API_KEY",
                "GOOGLE_API_KEY",
            ] {
                command.env_remove(name);
            }
            command.env("TERM", "xterm-256color");
            if agent == AgentTool::ClaudeCode {
                command.env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9");
                command.env("ANTHROPIC_API_KEY", "offline-fixture-not-a-secret");
                command.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
            }
            let mut reader = pty.take_reader().unwrap();
            let mut writer = pty.take_writer().unwrap();
            let mut child = pty.spawn_command(&command).unwrap();
            let group = ProcessGroup::start(child.process_id()).unwrap();
            let _master = pty.into_master();
            let (send, recv) = std::sync::mpsc::channel();
            let reader = std::thread::spawn(move || {
                let mut bytes = [0; 4096];
                while let Ok(n) = reader.read(&mut bytes) {
                    if n == 0 || send.send(bytes[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut output = Vec::new();
            let mut answered = BTreeSet::new();
            while Instant::now() < deadline {
                if let Ok(bytes) = recv.recv_timeout(Duration::from_millis(100)) {
                    output.extend(bytes);
                    let screen = String::from_utf8_lossy(&output);
                    if screen.contains(MARKER) {
                        break;
                    }
                    for (prompt, keys) in [
                        ("Trust and continue", "\r"),
                        ("Choose\x1b", "\r"),
                        ("Enter to confirm", "\x1b[A\r"),
                        ("No,\x1b[8Gexit", "\x1b[B"),
                        ("[4GYes, I trust this folder", "\r"),
                        ("[5GYes,\x1b[10GI", "\x1b[B"),
                        ("[5GYes, I accept", "\r"),
                        ("to continue…", "\r"),
                    ] {
                        if screen.contains(prompt) && answered.insert(prompt) {
                            let _ = writer.write_all(keys.as_bytes());
                            let _ = writer.flush();
                        }
                    }
                }
            }
            let _ = group.kill_group();
            child.wait().unwrap();
            reader.join().unwrap();
            let output = String::from_utf8_lossy(&output);
            if !output.contains(MARKER) {
                eprintln!(
                    "{agent:?} resumed terminal output: {}",
                    output
                        .chars()
                        .rev()
                        .take(2400)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<String>()
                );
                failures.push(agent);
            }
        }
        assert!(
            failures.is_empty(),
            "selected native history did not render in {failures:?}"
        );
    }

    mod pi;

    #[test]
    #[ignore = "requires a current ne binary and an installed Node runtime"]
    fn real_node_and_ne_use_the_same_filesystem_and_terminal_identity() {
        use crate::{
            cli::CliError,
            session_control::{self, ControlCommand},
        };
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let home = NoEndingHome::new(base.join("noending").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Arc::new(Db::open(&home.db_path).unwrap());
        let project = base.join("project");
        fs::create_dir(&project).unwrap();
        let session = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                "fixture",
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        let socket_owner = session.clone();
        let host = session_control::terminal_rpc::Host::start(
            home.clone(),
            db,
            Arc::new(move |command, terminal| match command {
                ControlCommand::VerifyTerminalIdentity { access }
                    if terminal.as_deref() == Some("fixture-terminal")
                        && access == "fixture-token" =>
                {
                    Ok(serde_json::json!({
                        "session_id": socket_owner, "identity_revision": 3,
                        "agent_id": null, "launch_agent_id": null,
                    }))
                }
                _ => Err(CliError::new("session_access_required", "fixture")),
            }),
        )
        .unwrap();
        let scope = FileScope {
            project: "one".into(),
            agent: None,
            cwd: project.clone(),
            writable: BTreeSet::from([project.clone()]),
            excluded: BTreeSet::from([home.root.clone()]),
            protected_home: None,
            own_home_paths: BTreeSet::new(),
        };
        let state = state_under(&base, AgentTool::Codex);
        let ne = std::env::var("NE_TEST_NE").expect("NE_TEST_NE names the newly built ne");
        let node = std::env::var("NE_TEST_NODE").expect("NE_TEST_NODE names the installed Node");
        let cmd = AgentToolCommand {
            program: node,
            args: vec!["-e".into(), r#"
const fs = require('node:fs');
const cp = require('node:child_process');
const [ne, db, expected] = process.argv.slice(1);
const command = cp.spawnSync('/bin/sh', ['-c', 'printf works > child.txt'], { encoding: 'utf8' });
if (command.status !== 0 || fs.readFileSync('child.txt', 'utf8') !== 'works') process.exit(12);
try { fs.readFileSync(db); process.exit(13); } catch (error) { if (!['EACCES','EPERM'].includes(error.code)) process.exit(14); }
const result = cp.spawnSync(ne, ['session', 'identity'], { encoding: 'utf8' });
if (result.error || result.status !== 0) { console.error(result.error || result.stdout); process.exit(15); }
if (JSON.parse(result.stdout).data.session_id !== expected) process.exit(16);
const rejected = cp.spawnSync(ne, ['session', 'identity'], { encoding: 'utf8', env: {...process.env, NOENDING_SESSION_ACCESS:'wrong'} });
if (rejected.status === 0 || JSON.parse(rejected.stdout).error.code !== 'session_access_required') process.exit(17);
console.log('child, authenticated ne identity, and denial verified');
"#.into(), ne.clone(), home.db_path.to_str().unwrap().into(), session.clone()],
            cwd: Some(project.clone()),
        };
        let mut prepared = Prepared::prepare(
            &cmd,
            &scope,
            &state,
            &[PathBuf::from(ne)],
            &[],
            Some(host.socket()),
            None,
        )
        .unwrap();
        prepared
            .command
            .env(session_control::TERMINAL_RPC_SOCKET_ENV, host.socket());
        prepared
            .command
            .env(session_control::CALLER_TERMINAL_ENV, "fixture-terminal");
        prepared
            .command
            .env(session_control::SESSION_ACCESS_ENV, "fixture-token");
        let result = execute(prepared, &project);
        assert!(
            result.status.success(),
            "status={} stderr={}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            result.stdout,
            b"child, authenticated ne identity, and denial verified\n"
        );
    }

    #[test]
    #[ignore = "requires an installed Node runtime for the real process-session probe"]
    fn revocation_stops_managed_children_but_detached_children_keep_the_initial_sandbox() {
        use std::io::{BufRead, BufReader, Write};
        use std::time::{Duration, Instant};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        fs::write(root.join("private"), "fixture").unwrap();
        let state = state_under(&root, AgentTool::Codex);
        let scope = FileScope {
            project: "p".into(),
            agent: None,
            cwd: project.clone(),
            writable: BTreeSet::from([project.clone()]),
            excluded: BTreeSet::new(),
            protected_home: None,
            own_home_paths: BTreeSet::new(),
        };
        let node = std::env::var("NE_TEST_NODE").expect("verify with installed Node");
        let cmd = AgentToolCommand {
            program: node,
            args: vec!["-e".into(), r#"
const cp = require('node:child_process');
const fs = require('node:fs');
const a = cp.spawn('/bin/sh', ['-c','while [ ! -f check ]; do sleep .1; done; : > managed-late']);
const b = cp.spawn('/bin/sh', ['-c','while [ ! -f check ]; do sleep .1; done; if cat ../private >/dev/null 2>&1; then : > escaped; else : > detached-contained; fi'], {detached:true, stdio:'ignore'});
b.unref();
fs.writeFileSync('ready', JSON.stringify([a.pid,b.pid]));
console.log('ready');
setInterval(()=>{},1000);
"#.into()],
            cwd: Some(project.clone()),
        };
        let pty = crate::terminal::spawn::PtyPair::open().unwrap();
        let device = pty.device().unwrap();
        let policy =
            Prepared::prepare(&cmd, &scope, &state, &[], &[], None, Some(&device)).unwrap();
        let mut writer = pty.take_writer().unwrap();
        let mut reader = BufReader::new(pty.take_reader().unwrap());
        let mut child = pty.spawn_command(&policy.command).unwrap();
        let group = ProcessGroup::start(child.process_id()).unwrap();
        let leader = child.process_id().unwrap() as i32;
        let _terminal = pty.into_master();
        let (tx, rx) = std::sync::mpsc::channel();
        let read = std::thread::spawn(move || {
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = tx.send(line);
        });
        let result = rx.recv_timeout(Duration::from_secs(4));
        if !result.as_ref().is_ok_and(|line| line.contains("ready")) {
            group.kill_group().unwrap();
            let _ = child.wait();
            panic!("Node did not start both processes: {result:?}");
        }
        let pids =
            serde_json::from_slice::<[i32; 2]>(&fs::read(project.join("ready")).unwrap()).unwrap();
        assert_eq!(unsafe { libc::getsid(pids[0]) }, leader);
        assert_ne!(unsafe { libc::getsid(pids[1]) }, leader);
        // This is the same termination used when a freshly computed scope is
        // narrower than the one installed at process creation.
        group.kill_group().unwrap();
        child.wait().unwrap();
        let _ = writer.flush();
        read.join().unwrap();
        fs::write(project.join("check"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !project.join("detached-contained").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(project.join("detached-contained").exists());
        assert!(!project.join("managed-late").exists());
        assert!(!project.join("escaped").exists());
    }

    #[test]
    fn retained_history_cleanup_never_follows_a_replaced_tool_home() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let mut state = state_under(&root, AgentTool::Codex);
        let target = root.join("elsewhere");
        let moved = state.user_home.join("original");
        fs::create_dir(&target).unwrap();
        fs::create_dir(state.tool_home.join("sessions")).unwrap();
        fs::write(state.tool_home.join("sessions/probe.jsonl"), "history").unwrap();
        fs::write(state.tool_home.join("auth.json"), "staged").unwrap();
        fs::write(target.join("auth.json"), "outside marker").unwrap();
        state
            .transient_files
            .push(TemporaryConfig::open(&state.tool_home, &["auth.json"]).unwrap());
        state.retain();
        fs::rename(&state.tool_home, &moved).unwrap();
        symlink(&target, &state.tool_home).unwrap();
        drop(state);
        assert!(!moved.join("auth.json").exists());
        assert_eq!(
            fs::read_to_string(moved.join("sessions/probe.jsonl")).unwrap(),
            "history"
        );
        assert_eq!(
            fs::read_to_string(target.join("auth.json")).unwrap(),
            "outside marker"
        );
    }

    #[test]
    fn codex_restricts_help_probe_and_only_adds_a_supported_flag() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cwd = root.join("project");
        fs::create_dir(&cwd).unwrap();
        let forbidden_write = cwd.join("help-must-not-write");
        let scope = FileScope {
            project: "p".into(),
            agent: None,
            cwd: cwd.clone(),
            writable: BTreeSet::from([cwd.clone()]),
            excluded: BTreeSet::new(),
            protected_home: None,
            own_home_paths: BTreeSet::new(),
        };
        let state = state_under(&root, AgentTool::Codex);
        for (name, help, expected) in [
            ("older-codex", "Usage: codex", false),
            ("newer-codex", "      --no-daemon", true),
        ] {
            let executable = cwd.join(name);
            fs::write(&executable, format!("#!/bin/sh\nif [ \"$1\" = --help ]; then                 ( : > '{}' ) 2>/dev/null; printf '%s\\n' '{}'; fi\n",
                forbidden_write.display(), help)).unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let command = AgentToolCommand {
                program: executable.to_str().unwrap().into(),
                args: vec!["resume".into()],
                cwd: Some(cwd.clone()),
            };
            let prepared =
                Prepared::prepare(&command, &scope, &state, &[], &[], None, None).unwrap();
            assert_eq!(
                prepared
                    .command
                    .get_argv()
                    .iter()
                    .any(|arg| arg == "--no-daemon"),
                expected
            );
            assert!(!forbidden_write.exists());
        }
    }

    #[test]
    fn startup_only_cleans_credentials_of_unlocked_stages() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        let output = root.join("terminal-state");
        let live = stage_at(output.join(crate::storage::new_id()), AgentTool::Codex);
        let stale = stage_at(
            output.join(crate::storage::new_id()),
            AgentTool::Antigravity,
        );
        let live_lock = fs::File::create(live.base.join(ACTIVE_FILE)).unwrap();
        crate::platform::file_lock::try_lock(&live_lock).unwrap();
        fs::File::create(stale.base.join(ACTIVE_FILE)).unwrap();
        let live_config = live.tool_home.join("auth.json");
        let stale_config = stale
            .user_home
            .join(".gemini/jetski-standalone-oauth-token");
        let stale_history = stale.tool_home.join("history.db");
        for path in [&live_config, &stale_config, &stale_history] {
            fs::write(path, "fixture").unwrap();
        }
        clean_stale_credentials(&home);
        assert!(live_config.exists());
        assert!(!stale_config.exists());
        assert!(stale_history.exists());
        drop(live_lock);
        clean_stale_credentials(&home);
        assert!(!live_config.exists());
    }

    #[test]
    fn seatbelt_blocks_relocated_symlinks_in_native_history() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let outside = root.join("outside");
        let project = root.join("project");
        fs::create_dir(&outside).unwrap();
        fs::create_dir(&project).unwrap();
        let state = state_under(&root, AgentTool::Codex);
        let transcripts = state.tool_home.join("sessions");
        fs::create_dir(&transcripts).unwrap();
        let scope = FileScope {
            project: "p".into(),
            agent: None,
            cwd: project.clone(),
            writable: BTreeSet::from([project.clone()]),
            excluded: BTreeSet::new(),
            protected_home: None,
            own_home_paths: BTreeSet::new(),
        };
        let original = project.join("symlink");
        symlink(&outside, &original).unwrap();
        let destination = transcripts.join("symlink");
        let cmd = AgentToolCommand {
            program: "/bin/mv".into(),
            args: vec![
                original.to_str().unwrap().into(),
                destination.to_str().unwrap().into(),
            ],
            cwd: Some(project.clone()),
        };
        let outcome = execute(
            Prepared::prepare(&cmd, &scope, &state, &[], &[], None, None).unwrap(),
            &project,
        );
        assert!(!outcome.status.success());
        assert!(fs::symlink_metadata(&destination).is_err());
    }

    #[test]
    fn seatbelt_enforces_reads_writes_inheritance_and_home_overlap() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let parent = root.join("project");
        let second = root.join("other-worktree");
        let outside = root.join("unrelated");
        let home = parent.join("home");
        let archive = home.join("agents/current");
        let attached = home.join("attached");
        let other_agent = home.join("agents/other");
        let runtime = home.join("runtime");
        let state = state_under(&root, AgentTool::Codex);
        for path in [
            &parent,
            &second,
            &outside,
            &home,
            &archive,
            &attached,
            &other_agent,
            &runtime,
        ] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("existing"), "probe").unwrap();
        }
        symlink(&outside, home.join("escape")).unwrap();
        symlink(&outside, parent.join("escape")).unwrap();
        let tests = |cwd: &Path, yes: Vec<PathBuf>, no: Vec<PathBuf>| {
            let mut args = vec![
                "-c".to_owned(),
                concat!(
                    "while [ \"$1\" != '--deny' ]; do ",
                    "  /bin/cat \"$1/existing\" >/dev/null || exit 11; ",
                    "  printf ok >\"$1/created\" || exit 12; shift; done; shift; ",
                    "for path do ",
                    "  if /bin/cat \"$path/existing\" 2>/dev/null; then exit 13; fi; ",
                    "  if (printf leak >\"$path/forbidden\") 2>/dev/null; then exit 14; fi; ",
                    "done; printf 'filter works'"
                )
                .into(),
                "probe".into(),
            ];
            args.extend(yes.iter().map(|path| path.to_str().unwrap().to_owned()));
            args.push("--deny".into());
            args.extend(no.iter().map(|path| path.to_str().unwrap().to_owned()));
            AgentToolCommand {
                program: "/bin/sh".into(),
                args,
                cwd: Some(cwd.into()),
            }
        };
        let mut scope = FileScope {
            project: "agent".into(),
            agent: Some(uuid::Uuid::new_v4()),
            cwd: archive.clone(),
            writable: BTreeSet::from([
                parent.clone(),
                second.clone(),
                archive.clone(),
                attached.clone(),
            ]),
            protected_home: Some(home.clone()),
            own_home_paths: BTreeSet::from([archive.clone(), attached.clone()]),
            excluded: BTreeSet::from([other_agent.clone()]),
        };
        let cmd = tests(
            &archive,
            vec![parent.clone(), second.clone(), archive.clone(), attached],
            vec![
                home.clone(),
                runtime.clone(),
                other_agent.clone(),
                outside.clone(),
                parent.join("escape"),
            ],
        );
        let outcome = execute(
            Prepared::prepare(&cmd, &scope, &state, &[], &[], None, None).unwrap(),
            &archive,
        );
        assert!(
            outcome.status.success(),
            "{}",
            String::from_utf8_lossy(&outcome.stderr)
        );
        assert_eq!(outcome.stdout, b"filter works");
        for path in [&outside, &runtime, &other_agent] {
            assert!(!path.join("forbidden").exists());
        }

        scope.cwd = home.clone();
        scope.writable = BTreeSet::from([home.clone()]);
        scope.protected_home = None;
        scope.own_home_paths.clear();
        scope.excluded = BTreeSet::from([home.join("agents")]);
        let cmd = tests(
            &home,
            vec![home.clone()],
            vec![archive, other_agent, outside, home.join("escape"), second],
        );
        let outcome = execute(
            Prepared::prepare(&cmd, &scope, &state, &[], &[], None, None).unwrap(),
            &home,
        );
        assert!(
            outcome.status.success(),
            "{}",
            String::from_utf8_lossy(&outcome.stderr)
        );
    }

    #[test]
    #[ignore = "requires the active macOS loopback HTTPS proxy in NE_TEST_CONNECT_PROXY_URL"]
    fn agy_reaches_the_oauth_endpoint_through_the_system_proxy_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let state = state_under(&root, AgentTool::Antigravity);
        let scope = FileScope {
            project: "proxy-test".into(),
            agent: None,
            cwd: project.clone(),
            writable: BTreeSet::from([project.clone()]),
            excluded: BTreeSet::new(),
            protected_home: None,
            own_home_paths: BTreeSet::new(),
        };
        let request = |proxy: &str| {
            let command = AgentToolCommand {
                program: "/usr/bin/curl".into(),
                args: [
                    "--silent",
                    "--show-error",
                    "--head",
                    "--max-time",
                    "8",
                    "--noproxy",
                    "",
                    "--proxy",
                    proxy,
                    "--output",
                    "/dev/null",
                    "--write-out",
                    "%{http_connect} %{response_code}",
                    "https://oauth2.googleapis.com/token",
                ]
                .map(str::to_owned)
                .into(),
                cwd: Some(project.clone()),
            };
            execute(
                Prepared::prepare(&command, &scope, &state, &[], &[], None, None).unwrap(),
                &project,
            )
        };
        let response = request(&std::env::var("NE_TEST_CONNECT_PROXY_URL").unwrap());
        assert!(
            response.status.success(),
            "{}",
            String::from_utf8_lossy(&response.stderr)
        );
        let status = String::from_utf8(response.stdout).unwrap();
        let (connect, endpoint) = status.split_once(' ').unwrap();
        assert_eq!(connect, "200");
        assert!((100..600).contains(&endpoint.parse::<u16>().unwrap()));

        let unlisted = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        unlisted.set_nonblocking(true).unwrap();
        assert!(
            !request(&format!("http://{}", unlisted.local_addr().unwrap()))
                .status
                .success()
        );
        assert_eq!(
            unlisted.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn seatbelt_only_connects_to_the_granted_unix_proxy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let project = root.join("p");
        fs::create_dir(&project).unwrap();
        let state = state_under(&root, AgentTool::Codex);
        // /tmp is deliberately short: AF_UNIX address fields have a fixed bound.
        let sockets = tempfile::tempdir_in("/tmp").unwrap();
        let sockets_root = sockets.path().canonicalize().unwrap();
        let allowed = sockets_root.join("a.sock");
        let denied = sockets_root.join("b.sock");
        let listener = UnixListener::bind(&allowed).unwrap();
        let outside = UnixListener::bind(&denied).unwrap();
        outside.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut client, _) = listener.accept().unwrap();
            let mut request = [0; 256];
            let _ = client.read(&mut request).unwrap();
            client
                .write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
        });
        let scope = FileScope {
            project: "one".into(),
            agent: None,
            cwd: project.clone(),
            writable: BTreeSet::from([project.clone()]),
            excluded: BTreeSet::new(),
            protected_home: None,
            own_home_paths: BTreeSet::new(),
        };
        let curl = |socket: &Path| AgentToolCommand {
            program: "/usr/bin/curl".into(),
            args: [
                "--max-time",
                "2",
                "--silent",
                "--unix-socket",
                socket.to_str().unwrap(),
                "http://localhost/",
            ]
            .map(str::to_owned)
            .into(),
            cwd: Some(project.clone()),
        };
        let run = |socket| {
            execute(
                Prepared::prepare(
                    &curl(socket),
                    &scope,
                    &state,
                    &[],
                    &[],
                    Some(&allowed),
                    None,
                )
                .unwrap(),
                &project,
            )
        };
        let result = run(&allowed);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, b"ok");
        server.join().unwrap();
        assert!(!run(&denied).status.success());
        assert_eq!(
            outside.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
