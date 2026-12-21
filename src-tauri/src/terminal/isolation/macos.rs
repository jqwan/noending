mod codex_events;
mod directory_confirmation;
mod native;
mod workspace_trust;
pub(in crate::terminal) use directory_confirmation::native as native_directory_decision;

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

const TERMINALS: &str = "terminals";
const ACTIVE_FILE: &str = ".noending-terminal.lock";
const PI_CONFIGS: &[&str] = &[
    "settings.json",
    "models.json",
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
const PROFILE: &str = r##"
(version 1)
(allow default)
(deny file-read* file-write* file-map-executable)
(allow file-read* file-map-executable
 (subpath "/System") (subpath "/usr/bin") (subpath "/usr/lib") (subpath "/usr/libexec")
 (subpath "/usr/share") (subpath "/usr/sbin") (subpath "/bin") (subpath "/sbin")
 (subpath "/private/etc") (literal "/private/var/select/sh") (subpath "/private/var/db/timezone")
 (subpath "/Library/Developer") (subpath "/Library/Apple") (subpath "/Library/Preferences")
 (subpath "/opt/homebrew/Cellar") (subpath "/opt/homebrew/opt")
 (literal "/dev/urandom") (literal "/dev/random"))
(allow file-read* (literal "/") (literal "/etc") (literal "/dev"))
(allow file-read-metadata (literal "/dev") (literal "/usr")
  (literal "/private") (literal "/private/tmp") (literal "/tmp") (literal "/var"))
(allow file-read* file-write* (literal "/dev/null") (literal "/dev/tty")
  (literal "/dev/zero") (subpath "/dev/fd") (regex #"^/dev/ttys[0-9]+$"))
"##;
// Keep the host's control rules last, even when a project is a parent of TEMP.
const CONTROL_RULES: &str = r##"
; Private staging must remain inaccessible even to a process started before the move.
(deny file-read* file-write* file-map-executable (regex #"/\.access/noending-move-[0-9a-f-]+(/|$)"))
; The host owns the identity broker and transcript admission records.
(deny file-read* file-write* file-map-executable (regex #"/noending-identity-[0-9a-f-]+(/|$)"))
(deny file-write* (regex #"^/private/tmp/ne-terminal-[0-9a-f-]+(/|$)"))
"##;

pub(in crate::terminal) struct NativeState {
    events: OnceLock<PathBuf>,
    base: PathBuf,
    user_home: PathBuf,
    host_home: PathBuf,
    tool_home: PathBuf,
    store: Option<native::Store>,

    pi_resume: Option<PathBuf>,
    #[cfg(test)]
    retained: bool,
    transient_files: Vec<TemporaryConfig>,
    _active: Option<fs::File>,
    agent: AgentTool,
}

fn launch_root(home: &NoEndingHome) -> Result<PathBuf> {
    // Never create a stage or reap directories through a redirected runtime.
    if !home.runtime_dir.symlink_metadata()?.is_dir() {
        return Err(other("终端运行目录已重定向。"));
    }
    Ok(home.runtime_dir.join(TERMINALS))
}

impl NativeState {
    pub(in crate::terminal) fn prepare(
        db: &Db,
        home: &NoEndingHome,
        agent: AgentTool,
        session: Option<&str>,
        terminal_id: &str,
        scope: &FileScope,
    ) -> Result<Self> {
        if !matches!(
            agent,
            AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Antigravity | AgentTool::Pi
        ) {
            return Err(super::unavailable(agent));
        }
        let root = launch_root(home)?;
        ensure_private_dir(&root)?;
        let base = root.join(terminal_id);
        fs::DirBuilder::new().mode(0o700).create(&base)?;
        let result = crate::skills::Roots::current().and_then(|roots| {
            if !crate::terminal::directory_confirmation::approved(db, &roots, agent, &scope.cwd)?
                && agent != AgentTool::Pi
            {
                return Err(other("运行工具未信任此目录，请先在对应工具中确认。"));
            }
            Self::initialize(
                db,
                home,
                agent,
                session,
                base.clone(),
                scope,
                roots,
                crate::platform::paths::resolve_agent_data_dir(AgentTool::Pi),
            )
        });
        if result.is_err() {
            let _ = fs::remove_dir_all(base);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn initialize(
        db: &Db,
        home: &NoEndingHome,
        agent: AgentTool,
        session: Option<&str>,
        base: PathBuf,
        scope: &FileScope,
        roots: crate::skills::Roots,
        pi_sessions: Option<PathBuf>,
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
        let (relative, original, configs): (_, _, &[&str]) = match agent {
            AgentTool::Pi => (".pi/agent", roots.pi.clone(), PI_CONFIGS),
            AgentTool::Codex => (".codex", roots.codex.clone(), CODEX_CONFIGS),
            AgentTool::ClaudeCode => (".claude", roots.claude.clone(), CLAUDE_CONFIGS),
            AgentTool::Antigravity => (
                ".gemini/antigravity-cli",
                roots.home.join(".gemini/antigravity-cli"),
                AGY_TOOL_CONFIGS,
            ),
            _ => return Err(super::unavailable(agent)),
        };
        let tool_home = user_home.join(relative);
        let bound = session
            .map(|id| db.get_session(id)?.ok_or_else(|| other("会话不存在。")))
            .transpose()?;
        let native_root = if agent == AgentTool::Pi {
            pi_sessions.ok_or_else(|| other("无法定位 Pi 原生记录目录。"))?
        } else {
            original.clone()
        };
        let store = native::Store::select(
            db,
            home,
            &roots,
            agent,
            bound.as_ref(),
            &scope.cwd,
            &native_root,
        )?;
        let direct_codex = agent == AgentTool::Codex && store.is_some();
        let direct_agy = agent == AgentTool::Antigravity && store.is_some();
        fs::create_dir_all(&tool_home)?;
        let mut transient_files = Vec::new();
        fs::create_dir(base.join("tmp"))?;
        if !direct_codex && !direct_agy {
            for file in configs {
                // These are read and projected once from the host by workspace_trust.
                if matches!(
                    (agent, *file),
                    (AgentTool::Codex, "config.toml")
                        | (AgentTool::Antigravity | AgentTool::Pi, "settings.json")
                ) {
                    continue;
                }
                copy_config(&original.join(file), &tool_home.join(file))?;
            }
            workspace_trust::stage_for_home(
                Some(home),
                agent,
                &roots,
                &scope.cwd,
                &user_home,
                &tool_home,
            )?;
            transient_files.push(TemporaryConfig::open(
                &tool_home,
                if agent == AgentTool::ClaudeCode {
                    CLAUDE_TEMP_FILES
                } else {
                    configs
                },
            )?);
        }
        link_login(agent, &roots, &user_home, &tool_home)?;
        if !direct_codex {
            link_tool_resources(agent, &roots, &user_home, &tool_home)?;
        }
        if let Some(store) = &store {
            match agent {
                AgentTool::ClaudeCode => {
                    let projects = store.root.join("projects");
                    fs::create_dir_all(&projects)?;
                    if !projects.symlink_metadata()?.is_dir() {
                        return Err(other("Claude 项目记录目录已重定向。"));
                    }
                    std::os::unix::fs::symlink(projects, tool_home.join("projects"))?;
                }
                AgentTool::Antigravity => {
                    // Keep the CLI database, WAL and summary catalog together.
                    // Hooks and MCP settings stay in the launch-only sibling.
                    fs::remove_dir(&tool_home)?;
                    std::os::unix::fs::symlink(&store.root, &tool_home)?;
                }
                _ => {}
            }
        }
        if agent == AgentTool::Antigravity {
            workspace_trust::agy_default_project(&user_home, &roots)?;
            workspace_trust::agy_mcp(home, &user_home, &roots)?;
            for file in AGY_CONFIGS {
                copy_config(
                    &roots.home.join(".gemini").join(file),
                    &user_home.join(".gemini").join(file),
                )?;
            }
        }
        if agent == AgentTool::Pi {
            transient_files.push(TemporaryConfig::open(&tool_home, &["trust.json"])?);
        }
        match agent {
            AgentTool::ClaudeCode => {
                transient_files.push(TemporaryConfig::open(&user_home, &[".claude.json"])?)
            }
            AgentTool::Antigravity => {
                let config = user_home.join(".gemini/config");
                if config.is_dir() {
                    transient_files.push(TemporaryConfig::open(&config, &["mcp_config.json"])?);
                }
                transient_files.push(TemporaryConfig::open(
                    &user_home.join(".gemini"),
                    AGY_STALE_FILES,
                )?);
            }
            _ => {}
        }
        let mut pi_resume = None;
        if let Some(store) = &store {
            if agent == AgentTool::Pi {
                pi_resume = store.selected().map(Path::to_owned);
            }
        } else if let Some(bound) = bound {
            if agent == AgentTool::Pi {
                fs::create_dir(tool_home.join("sessions"))?;
                pi_resume = Some(crate::terminal::native_history::seed_pi(
                    db, home, &bound, &tool_home,
                )?);
            } else {
                seed_session(&bound, &original, home, &tool_home)?;
            }
        }
        Ok(Self {
            events: OnceLock::new(),
            base,
            host_home: roots.home,
            user_home,
            tool_home,
            store,
            pi_resume,
            #[cfg(test)]
            retained: false,
            transient_files,
            _active: Some(active),
            agent,
        })
    }

    pub(in crate::terminal) fn home(&self) -> &Path {
        &self.tool_home
    }

    pub(in crate::terminal) fn configure(&self, command: &mut CommandBuilder) {
        // Preserve the user's normal shell, caches, proxy and development
        // tools. Only AGY has no separate home override for its CLI store.
        let home = if self.agent == AgentTool::Antigravity {
            &self.user_home
        } else {
            &self.host_home
        };
        command.env("HOME", home);
        match self.agent {
            AgentTool::Pi => {
                command.env("PI_CODING_AGENT_DIR", &self.tool_home);
                command.env(
                    "PI_CODING_AGENT_SESSION_DIR",
                    self.store
                        .as_ref()
                        .map(|s| s.root.clone())
                        .unwrap_or_else(|| self.tool_home.join("sessions")),
                );
            }
            AgentTool::Codex => command.env(
                "CODEX_HOME",
                self.store
                    .as_ref()
                    .map(|s| &s.root)
                    .unwrap_or(&self.tool_home),
            ),
            AgentTool::ClaudeCode => {
                command.env("CLAUDE_CONFIG_DIR", &self.tool_home);
                command.env("CLAUDE_CODE_TMPDIR", self.base.join("tmp"));
            }
            _ => (),
        };
    }
}

// Let the provider own refresh, locking and logout. Never copy back secrets
// from a writable terminal stage, or change the system keychain search list.
fn link_login(
    agent: AgentTool,
    roots: &crate::skills::Roots,
    user_home: &Path,
    tool_home: &Path,
) -> Result<()> {
    use std::os::unix::fs::{symlink, MetadataExt};
    match agent {
        AgentTool::Pi => {
            // Pi locks the resolved path before refreshing. The initial link
            // must also exist before first login, when auth.json is absent.
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&roots.pi)?;
            let dir = roots.pi.symlink_metadata()?;
            if !dir.is_dir() || dir.uid() != unsafe { libc::geteuid() } {
                return Err(other("Pi 登录目录已重定向或不属于当前用户。"));
            }
            let source = roots.pi.canonicalize()?.join("auth.json");
            match source.symlink_metadata() {
                Ok(m) if m.is_file() && m.nlink() == 1 && m.uid() == unsafe { libc::geteuid() } => {
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => {
                    return Err(other(
                        "Pi 登录文件不是当前用户的独立普通文件，无法安全复用。",
                    ))
                }
            }
            symlink(source, tool_home.join("auth.json"))?;
        }
        AgentTool::Antigravity => {
            // macOS security resolves the default keychain relative to HOME.
            // Keep .gemini/config private and expose no other Library content.
            let host = roots.home.canonicalize()?;
            let source = host.join("Library/Keychains");
            match source.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Ok(m)
                    if m.is_dir()
                        && m.uid() == unsafe { libc::geteuid() }
                        && source.canonicalize()? == source => {}
                _ => return Err(other("无法确认当前用户的 macOS 钥匙串目录。")),
            }
            let library = user_home.join("Library");
            ensure_private_dir(&library)?;
            symlink(source, library.join("Keychains"))?;
        }
        _ => {}
    }
    Ok(())
}

// Pi checks its private bin directory before PATH. Snapshot only its search
// tools so a download or replacement in one terminal cannot change the host.
fn stage_pi_tools(source: &Path, tool_home: &Path) {
    let Ok(bin) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(source.join("bin"))
    else {
        return;
    };
    let target = tool_home.join("bin");
    let Ok(dir) = fs::create_dir(&target).and_then(|_| fs::File::open(&target)) else {
        return;
    };
    for name in ["fd", "rg"] {
        // The cache is optional. Leave missing tools to Pi's normal lookup.
        let Ok(file) = open_child(&bin, name, libc::O_RDONLY | libc::O_NONBLOCK) else {
            continue;
        };
        let Ok(meta) = file.metadata() else { continue };
        let mode = meta.permissions().mode();
        if !meta.is_file() || meta.len() == 0 || mode & 0o100 == 0 || mode & 0o6000 != 0 {
            continue;
        }
        let slot = CString::new(name).unwrap();
        // APFS shares the original data blocks until either copy changes.
        if unsafe { libc::fclonefileat(file.as_raw_fd(), dir.as_raw_fd(), slot.as_ptr(), 0) } == 0 {
            continue;
        }
        // Cross-volume launches need a real copy. Preserve extended attributes
        // and never expose a partial executable to Pi.
        let Ok(tmp) = tempfile::NamedTempFile::new_in(&target) else {
            continue;
        };
        let copied = unsafe {
            libc::fcopyfile(
                file.as_raw_fd(),
                tmp.as_file().as_raw_fd(),
                std::ptr::null_mut(),
                libc::COPYFILE_DATA | libc::COPYFILE_XATTR,
            )
        };
        if copied == 0
            && tmp
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o700))
                .is_ok()
        {
            let _ = tmp.persist_noclobber(target.join(name));
        }
    }
}

// The temporary tool root carries trust and transcript selection. Resolve
// existing user resources in place so updates are visible and no secrets or
// extension trees are copied. File access still goes through the same policy.
fn link_tool_resources(
    agent: AgentTool,
    roots: &crate::skills::Roots,
    user_home: &Path,
    tool_home: &Path,
) -> Result<()> {
    let link = |from: &Path, to: &Path, names: &[&str]| -> Result<()> {
        for name in names {
            let path = from.join(name);
            if path.is_absolute() && path.exists() {
                let dest = to.join(name);
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                std::os::unix::fs::symlink(path, dest)?;
            }
        }
        Ok(())
    };
    match agent {
        AgentTool::Codex => {
            // Codex serializes writers by thread ID under CODEX_HOME, not by
            // rollout inode. Use its own lock namespace even for new threads
            // whose IDs are unknown until the first event. Never substitute
            // a private lock on failure or share the native config/index.
            let locks = roots.codex.join("thread-writer-locks");
            if !locks.is_absolute() {
                return Err(other("Codex 数据目录必须是绝对路径，无法共享会话写入锁。"));
            }
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&locks)?;
            if !fs::symlink_metadata(&locks)?.is_dir() {
                return Err(other("Codex 会话锁目录不是普通目录，已停止启动。"));
            }
            std::os::unix::fs::symlink(
                locks.canonicalize()?,
                tool_home.join("thread-writer-locks"),
            )?;
            link(
                &roots.codex,
                tool_home,
                &["skills", "plugins", "prompts", "AGENTS.md"],
            )
        }
        AgentTool::ClaudeCode => link(
            &roots.claude,
            tool_home,
            &["skills", "plugins", "commands", "agents", "CLAUDE.md"],
        ),
        AgentTool::Pi => {
            stage_pi_tools(&roots.pi, tool_home);
            link(
                &roots.pi,
                tool_home,
                &["skills", "extensions", "themes", "prompts"],
            )
        }
        AgentTool::Antigravity => link(
            &roots.home,
            user_home,
            &[
                ".agents/skills",
                ".gemini/config/skills",
                ".gemini/config/mcp_config.json",
            ],
        ),
        _ => Err(super::unavailable(agent)),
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
        #[cfg(test)]
        if self.retained {
            return;
        }
        if let Some(path) = self.events.get() {
            codex_events::cleanup(path);
        }
        let _ = fs::remove_dir_all(&self.base);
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
    if let Ok(path) = launch_root(home) {
        clean_stale_stages(&path, true);
    }
    // Older installations can still have the only copy of a conversation.
    // Never reap those stores as temporary directories.
    clean_stale_stages(&home.root.join("terminal-state"), false);
}

fn clean_stale_stages(path: &Path, temporary: bool) {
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
        if temporary {
            // A stage is host-owned, has a UUID name and a lock. Removal must
            // not follow links to the native store or a replaced directory.
            use std::os::unix::fs::MetadataExt;
            let dir = entry.path();
            if let (Ok(before), Ok(now)) = (base.metadata(), dir.symlink_metadata()) {
                if now.is_dir() && (before.dev(), before.ino()) == (now.dev(), now.ino()) {
                    let _ = fs::remove_dir_all(dir);
                }
            }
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
            // Unlink the stage alias (or an older private copy), never its target.
            clean(&pi, "agent", &["trust.json", "auth.json"]);
        }
        clean(&user, ".codex", CODEX_CONFIGS);
        clean(&user, ".claude", CLAUDE_TEMP_FILES);
        if let Ok(gemini) = open_child(&user, ".gemini", libc::O_RDONLY | libc::O_DIRECTORY) {
            clean(&gemini, "antigravity-cli", AGY_TOOL_CONFIGS);
            clean(&gemini, "config", &["mcp_config.json"]);
            if let Ok(config) = TemporaryConfig::new(gemini, AGY_STALE_FILES) {
                config.remove();
            }
        }
        if let Ok(config) = TemporaryConfig::new(user, &[".claude.json"]) {
            config.remove();
        }
    }
}

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TranscriptAdmission {
    pub(crate) agent: AgentTool,
    pub(crate) native_id: String,
    pub(crate) source: PathBuf,
    pub(crate) cwd: PathBuf,
    pub(crate) project: String,
    pub(crate) resume_session: Option<String>,
}

impl TranscriptAdmission {
    pub(crate) fn permits_previous(&self, session_id: &str, source: &str) -> bool {
        self.resume_session.as_deref() == Some(session_id)
            || crate::terminal::native_history::same_transcript(&self.source, Path::new(source))
    }

    pub(crate) fn accepts(&self, agent: AgentTool, native_id: &str, cwd: Option<&str>) -> bool {
        if agent != self.agent || native_id != self.native_id {
            return false;
        }
        let Some(actual) = cwd.and_then(|cwd| Path::new(cwd).canonicalize().ok()) else {
            return false;
        };
        if actual == self.cwd {
            return true;
        }
        // An admission issued before in-place vault organization is bound to
        // this stage's Home. Only the exact application-owned alias is valid.
        let Some(root) = self
            .source
            .ancestors()
            .find(|p| p.ends_with("terminal-state"))
            .and_then(Path::parent)
        else {
            return false;
        };
        let Ok(rel) = self.cwd.strip_prefix(root) else {
            return false;
        };
        rel.starts_with("agents")
            && root
                .join("vault/.noending-v1")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
            && crate::workspace::vault::physical(root, rel) == actual
    }
}

pub(in crate::terminal) struct RestrictedIdentity {
    pub(in crate::terminal) events: Option<(PathBuf, PathBuf)>,
    base: PathBuf,
    tool_home: PathBuf,
    cwd: PathBuf,
    project: String,
    resume_session: Option<String>,
    admitted: Option<TranscriptAdmission>,
    store: Option<native::Store>,
}

impl RestrictedIdentity {
    pub(in crate::terminal) fn new(
        state: &NativeState,
        scope: &FileScope,
        session: Option<&str>,
    ) -> Self {
        Self {
            events: state
                .events
                .get()
                .zip(state.store.as_ref())
                .map(|(p, s)| (p.clone(), s.root.clone())),
            base: state.base.clone(),
            tool_home: state.tool_home.clone(),
            cwd: scope.cwd.clone(),
            project: scope.project.clone(),
            resume_session: session.map(str::to_string),
            admitted: None,
            store: state.store.clone(),
        }
    }

    pub(in crate::terminal) fn admit(
        &mut self,
        db: &Db,
        agent: AgentTool,
        expected_native_id: Option<&str>,
        event: &crate::terminal::identity::NativeIdentityEvent,
    ) -> Result<bool> {
        if expected_native_id.is_some_and(|id| id != event.native_id) {
            return Ok(false);
        }
        if let Some(cwd) = &event.cwd {
            if Path::new(cwd).canonicalize().ok().as_ref() != Some(&self.cwd) {
                let Some(session) = self
                    .resume_session
                    .as_deref()
                    .map(|id| db.get_session(id))
                    .transpose()?
                    .flatten()
                else {
                    return Ok(false);
                };
                if session.agent != agent
                    || session.root_native_session_id != event.native_id
                    || session.project_id.as_deref() != Some(&self.project)
                    || !crate::workspace::home::relocation::previous_session_cwds(db, &session)?
                        .contains(cwd)
                {
                    return Ok(false);
                }
            }
        }
        let Some(source) = event.source_path.as_deref() else {
            return Ok(expected_native_id.is_some());
        };
        let selected = if let Some(store) = &self.store {
            store.source(
                agent,
                &self.tool_home,
                &event.native_id,
                Path::new(source),
                &self.cwd,
                expected_native_id.is_some(),
            )
        } else {
            transcript_path(
                &self.tool_home,
                agent,
                &event.native_id,
                Path::new(source),
                expected_native_id == Some(event.native_id.as_str()),
            )
        };
        let Some(source) = selected else {
            // Some startup hooks fire before a transcript exists. Fixed identities
            // can report activity without granting permission to import that path.
            return Ok(false);
        };
        // When a relocated Pi session or legacy rollout needs a launch-only
        // hard link, bind the original. No durable record may point into runtime.
        let temporary_alias = self.store.is_none()
            && self
                .base
                .parent()
                .is_some_and(|p| p.ends_with("runtime/terminals"));
        let source = if temporary_alias {
            let Some(key) = self.resume_session.as_deref() else {
                return Ok(false);
            };
            let Some(session) = db.get_session(key)? else {
                return Ok(false);
            };
            let original = PathBuf::from(&session.source_path);
            if session.agent != agent
                || session.root_native_session_id != event.native_id
                || !crate::terminal::native_history::same_transcript(&source, &original)
            {
                return Ok(false);
            }
            original
        } else {
            source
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
            .is_some_and(|old| {
                if agent == AgentTool::Codex && self.resume_session.is_some() {
                    // Prefix snapshots also carry this thread's ID. Only the shared head
                    // can accept input and advance the existing session.
                    !crate::terminal::native_history::same_transcript(
                        &admission.source,
                        Path::new(&old.source_path),
                    )
                } else {
                    !admission.permits_previous(&old.id, &old.source_path)
                }
            })
        {
            return Ok(false);
        }
        if self.store.is_none() && !temporary_alias {
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .mode(0o600)
                .write(true)
                .open(self.base.join(ADMISSION_FILE))?;
            serde_json::to_writer(&mut file, &admission)?;
            file.sync_all()?;
        }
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
            let filename = reported.file_name()?.to_str()?;
            if !filename.ends_with(&format!("-{id}.jsonl"))
                && !(prespecified && crate::terminal::native_history::simple_rollout(filename, id))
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

const READ: &str = "allow file-read* file-map-executable";
const WRITE: &str = "allow file-read* file-write* file-map-executable";

fn grant(profile: &mut String, root: &Path, access: &str) -> Result<()> {
    for p in root.ancestors().skip(1) {
        rule(profile, "allow file-read-metadata", "literal", p)?;
    }
    rule(
        profile,
        access,
        if root.is_dir() { "subpath" } else { "literal" },
        root,
    )
}

fn runtime_access(
    profile: &mut String,
    state: &NativeState,
    program: &Path,
    paths: &[PathBuf],
) -> Result<()> {
    grant(profile, program, READ)?;
    // npm wrappers load their package and platform binary relative to the
    // entry point. Never grant arbitrary PATH entries or the entire profile.
    if let Some(modules) = program.ancestors().find(|p| p.ends_with("node_modules")) {
        if let Some(package) = program
            .strip_prefix(modules)
            .ok()
            .and_then(|x| x.iter().next())
        {
            grant(profile, &modules.join(package), READ)?;
        }
    }
    for name in ["node", "git", "npm", "npx", "rg"] {
        if let Some(tool) = paths
            .iter()
            .filter(|p| p.is_absolute())
            .map(|p| p.join(name))
            .find(|p| p.is_file())
        {
            grant(profile, &tool, READ)?;
            let real = tool.canonicalize()?;
            grant(profile, &real, READ)?;
            if matches!(name, "npm" | "npx") && real.ends_with(format!("npm/bin/{name}-cli.js")) {
                if let Some(npm) = real.parent().and_then(Path::parent) {
                    grant(profile, npm, READ)?;
                }
            }
        }
    }
    if let Some(store) = &state.store {
        let root = match state.agent {
            AgentTool::ClaudeCode => store.root.join("projects"),
            _ => store.root.clone(),
        };
        if root.parent().is_none() || state.host_home.starts_with(&root) {
            return Err(other("运行工具的数据目录范围过大。"));
        }
        grant(profile, &root, WRITE)?;
        // Pi permits an explicit JSONL path outside its default sessions
        // directory. Grant only the native record verified by Store::select.
        if state.agent == AgentTool::Pi {
            if let Some(selected) = store.selected().filter(|p| !p.starts_with(&root)) {
                if !selected.symlink_metadata()?.is_file() || selected.canonicalize()? != selected {
                    return Err(other("Pi 续接记录已变化。"));
                }
                rule(profile, WRITE, "literal", selected)?;
            }
        }
    }
    for name in [
        "skills",
        "plugins",
        "prompts",
        "agents",
        "commands",
        "themes",
        "extensions",
        "CLAUDE.md",
        "AGENTS.md",
        "thread-writer-locks",
    ] {
        let link = state.tool_home.join(name);
        if let Ok(raw) = link.read_link() {
            if raw.is_absolute() && raw.canonicalize().ok().as_ref() == Some(&raw) {
                grant(
                    profile,
                    &raw,
                    if name == "thread-writer-locks" {
                        WRITE
                    } else {
                        READ
                    },
                )?;
            }
        }
    }
    if state.agent == AgentTool::Pi {
        if program.ends_with("bin/pi") {
            let install = program
                .parent()
                .and_then(Path::parent)
                .unwrap()
                .join("install");
            if install.join("current-version").is_file() && install.canonicalize()? == install {
                grant(profile, &install, READ)?;
            }
        }
        if let Ok(file) = state.tool_home.join("auth.json").read_link() {
            grant(profile, &file, WRITE)?;
            rule(profile, WRITE, "subpath", &file.with_extension("json.lock"))?;
        }
    }
    if state.agent == AgentTool::Antigravity {
        for path in [
            "Library/Keychains",
            ".agents/skills",
            ".gemini/config/skills",
            ".gemini/config/mcp_config.json",
        ] {
            if let Ok(source) = state.user_home.join(path).read_link() {
                if source.is_absolute() && source.canonicalize().ok().as_ref() == Some(&source) {
                    grant(profile, &source, READ)?;
                }
            }
        }
    }
    Ok(())
}

impl Prepared {
    #[cfg(test)]
    pub(in crate::terminal) fn prepare(
        cmd: &AgentToolCommand,
        scope: &FileScope,
        state: &NativeState,
    ) -> Result<Self> {
        Self::with_resources(cmd, scope, state, None, &[])
    }
    pub(in crate::terminal) fn with_resources(
        cmd: &AgentToolCommand,
        scope: &FileScope,
        state: &NativeState,
        hook: Option<&Path>,
        files: &[PathBuf],
    ) -> Result<Self> {
        let executable = Path::new(&cmd.program).canonicalize()?;
        if !executable.is_file() {
            return Err(other("隔离终端找不到运行工具的可执行文件。"));
        }
        let mut profile = String::from(PROFILE);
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
                }
            }
        }
        if let Some(bin) = &node_bin {
            path.push(bin.clone());
        }
        if let Some(existing) = std::env::var_os("PATH") {
            path.extend(std::env::split_paths(&existing));
        }
        if let Ok(ne) = crate::cli::executable() {
            if let Some(bin) = ne.parent() {
                path.push(bin.to_path_buf());
            }
        }
        path.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
        runtime_access(&mut profile, state, &executable, &path)?;
        if let Ok(ne) = crate::cli::executable() {
            grant(&mut profile, &ne, READ)?;
        }
        grant(&mut profile, &std::env::current_exe()?, READ)?;
        #[cfg(test)]
        if let Some(ne) = std::env::var_os("NE_TEST_NE") {
            grant(&mut profile, Path::new(&ne), READ)?;
        }
        let mut metadata = BTreeSet::new();
        for root in scope.grants.keys() {
            // Common ancestors only need one rule, even for hundreds of projects.
            for parent in root.ancestors().skip(1) {
                if !metadata.insert(parent) {
                    break;
                }
                rule(&mut profile, "allow file-read-metadata", "literal", parent)?;
            }
            rule(&mut profile, WRITE, "subpath", root)?;
        }
        for root in &scope.excluded {
            rule(
                &mut profile,
                "deny file-read* file-write* file-map-executable",
                "subpath",
                root,
            )?;
        }
        if let Some(root) = &scope.archive_root {
            rule(
                &mut profile,
                "deny file-read* file-write* file-map-executable",
                "subpath",
                root,
            )?;
            // Node checks the ancestors of its entry with lstat. Neither
            // listing all archives nor writing their parent is needed for it.
            rule(&mut profile, "allow file-read-metadata", "literal", root)?;
        }
        // Only this launch's staging area and the verified archive may
        // be writable inside Home.
        grant(&mut profile, &state.user_home, WRITE)?;
        grant(&mut profile, &state.base.join("tmp"), WRITE)?;
        for file in files {
            rule(&mut profile, READ, "literal", file)?;
            rule(&mut profile, "deny file-write*", "literal", file)?;
        }
        for root in &scope.own_archives {
            rule(
                &mut profile,
                "allow file-read* file-write* file-map-executable",
                "subpath",
                root,
            )?;
        }
        // A directory rename must not move protected descendants out of
        // their path-based rules. Avoid repeating common ancestors.
        let mut parents = BTreeSet::new();
        // Login and the next launch's Home are desktop settings outside
        // the current vault. Protect their names even before first creation.
        let pointer = state
            .host_home
            .join("Library/Application Support")
            .join(crate::platform::paths::APP_IDENTIFIER)
            .join(crate::workspace::home::BOOTSTRAP_FILE_NAME);
        for path in [
            crate::platform::login::item_path(&state.host_home),
            crate::workspace::home::pointer_staging_path(&pointer),
            pointer,
        ] {
            let dir = super::protected_path(path.parent().unwrap())?;
            rule(
                &mut profile,
                "deny file-write*",
                "literal",
                &dir.join(path.file_name().unwrap()),
            )?;
            parents.extend(
                dir.ancestors()
                    .filter(|p| p.parent().is_some())
                    .map(Path::to_owned),
            );
        }
        for root in scope
            .excluded
            .iter()
            .chain(scope.archive_root.iter())
            .chain(scope.grants.keys())
        {
            parents.extend(
                root.ancestors()
                    .skip(1)
                    .filter(|p| p.parent().is_some())
                    .map(Path::to_owned),
            );
        }
        for parent in parents {
            rule(&mut profile, "deny file-write-unlink", "literal", &parent)?;
        }
        // Keep control files under desktop control,
        // including during atomic replacement of a grant.
        let launch_parent = state
            .base
            .parent()
            .ok_or_else(|| other("终端运行目录无效。"))?;
        let temporary = launch_parent.ends_with("runtime/terminals");
        let home = if temporary {
            launch_parent.parent().and_then(Path::parent)
        } else {
            launch_parent
                .parent()
                .filter(|_| launch_parent.ends_with("terminal-state"))
        };
        if let Some(home) = home {
            // Grants never include the ability to modify authorizations, the
            // installed connector, remote pairing, service locks or settings.
            for path in [home.to_owned(), home.join("vault")] {
                rule(&mut profile, "deny file-write-unlink", "literal", &path)?;
                for name in ["data", "agents", "teams", "role-templates", "remote"] {
                    rule(
                        &mut profile,
                        "deny file-write-unlink",
                        "literal",
                        &path.join(name),
                    )?;
                }
                rule(
                    &mut profile,
                    "deny file-write*",
                    "subpath",
                    &path.join("teams"),
                )?;
            }
            // The remote store contains pairing keys, including private
            // staging files during atomic replacement. Protect both layouts.
            for name in ["runtime/remote", "vault/remote"] {
                rule(
                    &mut profile,
                    "deny file-read* file-write* file-map-executable",
                    "subpath",
                    &home.join(name),
                )?;
            }
            if temporary {
                // Allow writes only inside this launch's home and scratch
                // space. Other terminals' credentials are private too.
                let runtime = serde_json::to_string(&home.join("runtime"))?;
                let stages = serde_json::to_string(launch_parent)?;
                let stage = serde_json::to_string(&state.base)?;
                let user = serde_json::to_string(&state.user_home)?;
                let tmp = serde_json::to_string(&state.base.join("tmp"))?;
                profile.push_str(&format!(
                    "(deny file-write* (require-all (subpath {runtime}) (require-not (subpath {user})) (require-not (subpath {tmp}))))\n\
                     (deny file-read* file-map-executable (require-all (subpath {stages}) (require-not (literal {stages})) (require-not (subpath {stage}))))\n"
                ));
            } else {
                rule(
                    &mut profile,
                    "deny file-write*",
                    "subpath",
                    &home.join("runtime"),
                )?;
            }
            for name in [".access", "vault/.noending-v1"] {
                rule(
                    &mut profile,
                    "deny file-write*",
                    "subpath",
                    &home.join(name),
                )?;
            }
            let data = home.join(crate::workspace::home::DATA_DIR_NAME);
            for dir in
                BTreeSet::from([super::protected_path(&data)?, data, home.join("vault/data")])
            {
                rule(&mut profile, "deny file-write-unlink", "literal", &dir)?;
                for name in super::DATA_CONTROLS {
                    // Native launch approvals contain per-host credentials.
                    let policy = if name.ends_with(".json") {
                        "deny file-read* file-write* file-map-executable"
                    } else {
                        "deny file-write*"
                    };
                    rule(&mut profile, policy, "subpath", &dir.join(name))?;
                }
            }
        }
        // Keep any legacy transcript admissions under host control.
        if let Some(home) = home {
            let old = home.join("terminal-state");
            rule(&mut profile, "deny file-write-unlink", "literal", &old)?;
            profile.push_str(&format!(
                r##"(deny file-write* (require-all (subpath {}) (regex #"/terminal-state/[^/]+(/\.noending-(terminal\.lock|transcript\.json))?$")))
"##,
                serde_json::to_string(&old)?
            ));
        }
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
            for name in ["Library", "Library/Keychains"] {
                rule(
                    &mut profile,
                    "deny file-write-unlink",
                    "literal",
                    &state.user_home.join(name),
                )?;
            }
            rule(
                &mut profile,
                "deny file-write-unlink",
                "literal",
                &state.user_home.join(".gemini"),
            )?;
        }
        if let Some(store) = &state.store {
            let protected = match state.agent {
                AgentTool::ClaudeCode => Some(state.tool_home.join("projects")),
                AgentTool::Antigravity => Some(state.tool_home.clone()),
                _ => None,
            };
            if let Some(alias) = protected {
                rule(&mut profile, "deny file-write-unlink", "literal", &alias)?;
            }
            rule(
                &mut profile,
                "deny file-write-unlink",
                "literal",
                &store.root,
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
            let path = match &state.store {
                Some(store) if state.agent == AgentTool::Pi => {
                    if name != "sessions" {
                        continue;
                    }
                    store.root.clone()
                }
                Some(store) => store.root.join(name),
                None => state.tool_home.join(name),
            };
            let value = path
                .to_str()
                .ok_or_else(|| other("隔离工具路径编码无效。"))?;
            profile.push_str(&format!(
                "(deny file-write-create (require-all (subpath {}) (vnode-type SYMLINK)))\n",
                serde_json::to_string(value)?
            ));
        }
        profile.push_str(CONTROL_RULES);
        // A terminal must never become a client of another terminal's server
        // or the user's unsandboxed CLI daemon.
        profile.push_str(&format!("(deny network-outbound (remote unix-socket (subpath \"/private/tmp/codex-daemon-{}\")))\n",unsafe{libc::geteuid()}));
        if let Some(hook) = hook {
            let hook = hook.canonicalize()?;
            grant(&mut profile, &hook, READ)?;
            rule(&mut profile, "deny file-write*", "subpath", &hook)?;
        }
        // sandbox-exec reports profile/OS failures before the CLI can execute.
        let path = std::env::join_paths(path).map_err(other)?;
        let (no_daemon, remote) = if state.agent == AgentTool::Codex {
            codex_capabilities(&executable, state, &path, node_bin.as_deref())
        } else {
            (false, false)
        };
        let events = if no_daemon && remote && hook.is_some() {
            codex_events::launch_args(cmd, state, &mut profile, &executable)?
        } else {
            None
        };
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
        let mut command = CommandBuilder::new(SANDBOX);
        // Installed-tool tests must not inherit host credentials.
        #[cfg(test)]
        command.env_clear();
        command.cwd(&scope.cwd);
        command.args([OsString::from("-p"), OsString::from(profile)]);
        if let Some(args) = events {
            command.args(args);
        } else {
            command.arg(executable.into_os_string());
            if no_daemon {
                // Codex's daemon inspects the process table via ps. A supported
                // foreground app-server stays inside the terminal's OS session.
                command.arg("--no-daemon");
            }
            if let Some(store) = &state.store {
                command.args(&store.args);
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
                let sessions = resume.parent().ok_or_else(|| other("Pi 续接目录无效"))?;
                if state.store.is_some() || sessions == state.tool_home.join("sessions") {
                    command.args(&cmd.args[..index]);
                    command.arg(resume);
                } else {
                    let entries = fs::read_dir(sessions)?.collect::<std::io::Result<Vec<_>>>()?;
                    if sessions.parent() != Some(state.tool_home.join("sessions").as_path())
                        || entries.len() != 1
                        || entries[0].path() != *resume
                        || !entries[0].file_type()?.is_file()
                    {
                        return Err(other("Pi 续接目录中出现其他会话，已停止启动。"));
                    }
                    command.args(&cmd.args[..index - 1]);
                    command.arg("--continue");
                    command.arg("--session-dir");
                    command.arg(sessions);
                }
                command.args(&cmd.args[index + 1..]);
            } else {
                command.args(&cmd.args);
            }
        }
        command.env("PATH", path);
        command.env("TMPDIR", state.base.join("tmp"));
        if command.get_env("LANG").is_none() {
            command.env("LANG", "en_US.UTF-8");
        }
        state.configure(&mut command);
        Ok(Self { command })
    }
}

type CodexCapabilities = HashMap<PathBuf, (SystemTime, u64, (bool, bool))>;

fn codex_capabilities(
    executable: &Path,
    state: &NativeState,
    path: &std::ffi::OsStr,
    node_bin: Option<&Path>,
) -> (bool, bool) {
    static CACHE: OnceLock<Mutex<CodexCapabilities>> = OnceLock::new();
    let Ok(metadata) = executable.metadata() else {
        return (false, false);
    };
    let Ok(modified) = metadata.modified() else {
        return (false, false);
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
    let Ok(supported) = probe_codex_capabilities(executable, state, path, node_bin) else {
        return (false, false);
    };
    if let Ok(mut cache) = cache.lock() {
        cache.insert(executable.into(), (modified, metadata.len(), supported));
    }
    supported
}

fn probe_codex_capabilities(
    executable: &Path,
    state: &NativeState,
    path: &std::ffi::OsStr,
    node_bin: Option<&Path>,
) -> std::io::Result<(bool, bool)> {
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
    let supports = |flag: &str| {
        help.lines()
            .any(|line| line.split_whitespace().next() == Some(flag))
    };
    Ok((
        supports("--no-daemon"),
        supports("--remote") && supports("app-server") && supports("queue"),
    ))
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
pub(super) mod tests {
    use super::*;
    use std::os::unix::{fs::symlink, net::UnixListener};

    pub(in crate::terminal::isolation) fn check_project_files(
        scope: &FileScope,
        home: &NoEndingHome,
        peer: &Path,
        database: bool,
        archives: bool,
    ) {
        let state = stage_at(
            home.root
                .join("terminal-state")
                .join(crate::storage::new_id()),
            AgentTool::Codex,
        );
        let mut state = state;
        state.host_home = home.root.join("mock-user");
        let login = state
            .host_home
            .join("Library/LaunchAgents/app.noending.desktop.background.plist");
        let pointer = state
            .host_home
            .join("Library/Application Support/app.noending.desktop/home.json");
        for path in [&login, &pointer] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "fixture").unwrap();
        }
        fs::write(peer.join("probe"), "example").unwrap();
        for path in [
            "data/desktop-connector/ne",
            "data/zcode-mailbox-plugin/index.js",
            "data/codex-desktop-mailbox.json",
            "data/workbuddy-native-session.json",
            "runtime/remote/devices.json",
            "runtime/remote/peers.json",
            "runtime/service.json",
            ".access/service.lock",
            "teams/fixture.toml",
        ] {
            let path = home.root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "test").unwrap();
        }
        let backups = home.data_dir.join("backups");
        fs::create_dir_all(&backups).unwrap();
        fs::write(backups.join("snapshot.txt"), "fixture").unwrap();
        let alias = home.root.join("data-link");
        if !alias.exists() {
            symlink(&backups, alias).unwrap();
        }
        let command = AgentToolCommand {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), r#"
                own=$PWD
                cd "$1/agents" || exit 11
                if /bin/ls -1 >/dev/null 2>&1; then [ "$3" = yes ] || exit 12; else [ "$3" = no ] || exit 34; fi
                if (printf ok > "$1/data-sibling") 2>/dev/null; then exit 13; fi
                if /bin/ls "$1/data" >/dev/null 2>&1; then [ "$3" = yes ] || exit 21; else [ "$3" = no ] || exit 22; fi
                if ( printf ok > "$1/data/backups/new-$$" ) 2>/dev/null; then [ "$3" = yes ] || exit 23; else [ "$3" = no ] || exit 24; fi
                probe() {
                    if /bin/cat "$1" >/dev/null 2>&1; then [ "$2" = yes ] || exit 14; else [ "$2" = no ] || exit 15; fi
                    if ( : 3<>"$1" ) 2>/dev/null; then [ "$2" = yes ] || exit 16; else [ "$2" = no ] || exit 17; fi
                }
                probe "$1/data/noending.db" "$3"
                probe "$1/data/backups/snapshot.txt" "$3"
                probe "$1/data-link/snapshot.txt" "$3"
                probe "$2/probe" "$4"
                if [ "$3" = no ]; then
                    if /usr/bin/stat -f %HT "$1/vault" >/dev/null 2>&1; then exit 30; fi
                    if ( : > "$1/agents/new-$$" ) 2>/dev/null; then exit 31; fi
                    if /bin/ls -1 "$1/vault" >/dev/null 2>&1; then exit 32; fi
                    if ( : > "$1/vault/new-$$" ) 2>/dev/null; then exit 33; fi
                fi
                if [ "$5" = yes ]; then
                    printf ok > "$own/self.txt" || exit 25
                    probe "$own/self.txt" yes
                fi
                for key in data/desktop-connector/ne data/zcode-mailbox-plugin/index.js data/codex-desktop-mailbox.json data/workbuddy-native-session.json runtime/remote/devices.json runtime/service.json .access/service.lock teams/fixture.toml teams/workspace.toml vault/teams/workspace.toml vault/remote/devices.json vault/data/desktop-connector/ne; do
                    if ( : 3<>"$1/$key" ) 2>/dev/null; then exit 26; fi
                done
                probe "$1/runtime/remote/peers.json" no
                probe "$1/data/codex-desktop-mailbox.json" no
                if [ -L "$1/teams" ]; then
                    probe "$1/vault/remote/peers.json" no
                fi
                for suffix in -wal -shm -journal; do
                    if test "$3" = no && ( : 3<>"$1/data/noending.db$suffix" ) 2>/dev/null; then exit 18; fi
                done
                if ( : 3<>"$1/teams/workspace.toml" ) 2>/dev/null; then exit 19; fi
                if ( : 3<>"$1/data/project-permissions/test.json" ) 2>/dev/null; then exit 20; fi
                for path in "$6" "$7" "${7%/*}/.home.json.writing" "$1/runtime/stop-on-window-close" "$1/.access/background.lock"; do
                    if ( : 3<>"$path" ) 2>/dev/null; then exit 27; fi
                done
                if (printf ok > "${6%/*}/other.plist") 2>/dev/null; then exit 28; fi
                if (printf ok > "${7%/*}/other.json") 2>/dev/null; then exit 29; fi
                exit 0
            "#.into(), "fixture".into(),home.root_str(),peer.to_string_lossy().into_owned(),
            (if database {"yes"} else {"no"}).into(), (if archives {"yes"} else {"no"}).into(), (if scope.agent.is_some() {"yes"} else {"no"}).into(),
            login.into_os_string().into_string().unwrap(), pointer.into_os_string().into_string().unwrap()],
            cwd: Some(scope.cwd.clone()),
        };
        let output = execute(
            Prepared::prepare(&command, scope, &state).unwrap(),
            &scope.cwd,
        );
        assert!(output.status.success(), "{database} {archives} {output:?}");
    }

    // Reproduce persisted stages written by pre-native versions for
    // migration tests. New launches never register these roots.
    impl NativeState {
        fn register_source(&self, db: &Db) -> Result<()> {
            let root = if self.agent == AgentTool::Pi {
                self.tool_home.join("sessions")
            } else {
                self.tool_home.clone()
            };
            db.add_ingest_source(self.agent, root.to_str().unwrap())?;
            Ok(())
        }
        fn retain(&mut self) {
            self.retained = true;
        }
    }

    fn state_under(root: &Path, agent: AgentTool) -> NativeState {
        stage_at(root.join("state").join(agent.as_str()), agent)
    }

    pub(in crate::terminal::isolation) fn stage_at(base: PathBuf, agent: AgentTool) -> NativeState {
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
            events: OnceLock::new(),
            host_home: base.join("home"),
            base,
            user_home,
            tool_home,
            store: None,
            pi_resume: None,
            retained: false,
            transient_files: Vec::new(),
            _active: None,
            agent,
        }
    }

    pub(in crate::terminal::isolation) fn execute(
        prepared: Prepared,
        cwd: &Path,
    ) -> std::process::Output {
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
            grants: std::collections::BTreeMap::from([(project.clone(), (0, 0))]),
            excluded: BTreeSet::new(),
            archive_root: None,
            own_archives: BTreeSet::new(),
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
    fn claude_keeps_only_previously_accepted_permission_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let host = workspace_launch::fixture_roots(&root);
        let cwd = root.join("project");
        fs::create_dir(&cwd).unwrap();
        let state = state_under(&root, AgentTool::ClaudeCode);
        let stage = || {
            workspace_trust::stage(
                AgentTool::ClaudeCode,
                &host,
                &cwd,
                &state.user_home,
                &state.tool_home,
            )
            .unwrap();
            let cfg: serde_json::Value =
                serde_json::from_slice(&fs::read(state.tool_home.join(".claude.json")).unwrap())
                    .unwrap();
            cfg.get("bypassPermissionsModeAccepted").cloned()
        };
        assert_eq!(stage(), None);
        fs::write(
            host.home.join(".claude.json"),
            r#"{"bypassPermissionsModeAccepted":true}"#,
        )
        .unwrap();
        assert_eq!(stage(), Some(serde_json::json!(true)));
        fs::write(
            host.claude.join("settings.json"),
            r#"{"skipDangerousModePermissionPrompt":false}"#,
        )
        .unwrap();
        assert_eq!(stage(), None);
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
                grants: std::collections::BTreeMap::from([(root.join("project"), (0, 0))]),
                excluded: BTreeSet::new(),
                archive_root: None,
                own_archives: BTreeSet::new(),
            };
            fs::create_dir(&scope.cwd).unwrap();
            let home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
            home.ensure_dirs().unwrap();
            let db = Db::open(&home.db_path).unwrap();
            let host = workspace_launch::fixture_roots(&root);
            if agent == AgentTool::ClaudeCode {
                fs::write(
                    host.home.join(".claude.json"),
                    serde_json::json!({
                        "bypassPermissionsModeAccepted": true,
                        "projects": {(root.to_str().unwrap()): {"hasTrustDialogAccepted":false}}
                    })
                    .to_string(),
                )
                .unwrap();
                fs::write(
                    host.codex.join("config.toml"),
                    format!(
                        "[projects.'{}']\ntrust_level='trusted'",
                        scope.cwd.display()
                    ),
                )
                .unwrap();
                assert!(crate::terminal::directory_confirmation::approved(
                    &db, &host, agent, &scope.cwd
                )
                .unwrap());
            }
            if agent == AgentTool::Pi {
                fs::create_dir(scope.cwd.join(".pi")).unwrap();
                fs::write(scope.cwd.join(".pi/settings.json"), "{}").unwrap();
            }
            let state =
                workspace_launch::native_launch(&db, &home, &host, &scope, agent, None).unwrap();
            let version = AgentToolCommand {
                program: program.clone(),
                args: vec!["--version".into()],
                cwd: Some(scope.cwd.clone()),
            };
            let mut version_cmd = Prepared::prepare(&version, &scope, &state).unwrap();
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
            let prepared = Prepared::prepare(&command, &scope, &state).unwrap();
            let mut command = prepared.command;
            for name in [
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "GEMINI_API_KEY",
                "GOOGLE_API_KEY",
            ] {
                command.env_remove(name);
            }
            command.env("NO_COLOR", "1");
            crate::terminal::spawn::configure_display(&mut command);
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
            let start = Instant::now();
            let mut output = Vec::new();
            while start.elapsed() < Duration::from_secs(4) {
                if let Ok(bytes) = recv.recv_timeout(Duration::from_millis(250)) {
                    if bytes.windows(4).any(|q| q == b"\x1b[6n") {
                        std::io::Write::write_all(&mut writer, b"\x1b[1;1R").ok();
                    }
                    output.extend(bytes);
                }
            }
            let alive = unsafe { libc::kill(child.process_id().unwrap() as i32, 0) } == 0;
            let early = child.try_wait().unwrap().map(|status| status.exit_code());
            group.kill_group().unwrap();
            child.wait().unwrap();
            reader.join().unwrap();
            let text = String::from_utf8_lossy(&output);
            let foreground = text.matches("\x1b[38;").count();
            eprintln!("{agent:?} extended foreground sequences: {foreground}");
            if agent == AgentTool::Codex {
                assert!(foreground > 0, "Codex inherited the host's NO_COLOR");
            }
            eprintln!(
                "{agent:?} tui: alive={alive} early={early:?} output={}",
                text.chars()
                    .filter(|ch| !ch.is_control())
                    .take(640)
                    .collect::<String>()
            );
            if agent == AgentTool::ClaudeCode {
                assert!(
                    !text.contains("responsibility"),
                    "the recorded permission-mode consent was lost"
                );
            }
            if agent == AgentTool::Pi {
                assert!(!text.contains("Trust project folder?"));
                assert!(
                    text.contains("ctrl+o"),
                    "Pi did not reach the interactive editor"
                );
            }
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
            crate::workspace::vault::mac::migrate(&home).unwrap();
            let stages = home.root.join("terminal-state");
            fs::create_dir(&stages).unwrap();
            let host = workspace_launch::fixture_roots(&base);
            let db = Db::open(&home.db_path).unwrap();
            let owner = crate::agent::create_user_profile(
                &db,
                &home,
                &crate::workspace::wiring::WorkspaceLayer::new(&home),
                &workspace_launch::fixture_roots(&base),
                crate::agent::AgentProfileInput {
                    template: None,
                    name: "Owner".into(),
                    soul_md: None,
                },
            )
            .unwrap()
            .0;
            let cwd = crate::agent::directory(&home).join(owner.to_string());
            let original = if agent == AgentTool::Codex {
                &host.codex
            } else {
                &host.claude
            };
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
            // Simulate an original archive, the short-lived moved layout,
            // then a cold upgrade. The CLI history is never rewritten.
            let agents = home.root.join("agents");
            fs::rename(&agents, home.root.join("vault/agents")).unwrap();
            std::os::unix::fs::symlink("vault/agents", &agents).unwrap();
            crate::workspace::vault::mac::migrate(&home).unwrap();
            assert_eq!(cwd.canonicalize().unwrap(), cwd);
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
            let scope = FileScope::resolve(&db, &home, &cwd, None, true).unwrap();
            let state =
                workspace_launch::native_launch(&db, &home, &host, &scope, agent, Some(&stored))
                    .unwrap();
            let store = state.store.as_ref().unwrap();
            assert_eq!(store.selected(), Some(original.join(&relative).as_path()));
            assert!(store
                .source(
                    agent,
                    &state.tool_home,
                    &id,
                    &original.join(neighboring),
                    &cwd,
                    true
                )
                .is_none());

            if agent == AgentTool::Codex {
                fs::write(
                    original.join("config.toml"),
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
            let scope = FileScope::resolve(&db, &home, &cwd, None, true).unwrap();
            assert_eq!(scope.agent, Some(owner));
            let pty = crate::terminal::spawn::PtyPair::open().unwrap();
            let mut command = Prepared::prepare(&command, &scope, &state).unwrap().command;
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

    mod codex_pages;
    mod pi;
    mod workspace_launch;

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
        crate::workspace::vault::mac::migrate(&home).unwrap();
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
            grants: std::collections::BTreeMap::from([(project.clone(), (0, 0))]),
            excluded: BTreeSet::from([home.root.join("vault")]),
            archive_root: None,
            own_archives: BTreeSet::new(),
        };
        let state = stage_at(
            home.root
                .join("terminal-state")
                .join(crate::storage::new_id()),
            AgentTool::Codex,
        );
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
const mcp = cp.spawn(ne, ['mcp', 'serve'], {stdio: ['pipe', 'pipe', 'inherit']});
const timeout = setTimeout(() => {mcp.kill(); process.exit(18)}, 10000);
const send = (method, params, id) => mcp.stdin.write(JSON.stringify({jsonrpc:'2.0', method, params, id}) + '\n');
let verified = false;
require('node:readline').createInterface({input:mcp.stdout}).on('line', line => {
    const {id, result, error} = JSON.parse(line);
    if (error) throw Error(JSON.stringify(error));
    if (id === 1) {
        send('notifications/initialized', {});
        send('tools/call', {name:'session_identity', arguments:{}}, 2);
    } else if (id === 2) {
        const identity = result.structuredContent;
        if (!identity.ok || identity.data.session_id !== expected) throw Error(JSON.stringify(identity));
        verified = true;
        mcp.stdin.end();
    }
});
mcp.on('close', status => {
    clearTimeout(timeout);
    if (!verified || status !== 0) process.exit(19);
    console.log('child, authenticated ne CLI and MCP identity, and denial verified');
});
send('initialize', {protocolVersion:'2025-11-25',capabilities:{},clientInfo:{name:'fixture',version:'1'}}, 1);
"#.into(), ne.clone(), home.db_path.to_str().unwrap().into(), session.clone()],
            cwd: Some(project.clone()),
        };
        let mut prepared = Prepared::prepare(&cmd, &scope, &state).unwrap();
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
            b"child, authenticated ne CLI and MCP identity, and denial verified\n"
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
            grants: std::collections::BTreeMap::from([(project.clone(), (0, 0))]),
            excluded: BTreeSet::from([root.join("private")]),
            archive_root: None,
            own_archives: BTreeSet::new(),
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
        let policy = Prepared::prepare(&cmd, &scope, &state).unwrap();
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
            grants: std::collections::BTreeMap::from([(cwd.clone(), (0, 0))]),
            excluded: BTreeSet::new(),
            archive_root: None,
            own_archives: BTreeSet::new(),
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
            let prepared = Prepared::prepare(&command, &scope, &state).unwrap();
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
        // A concurrently spawning test can briefly inherit the open file
        // before exec. Release the lock explicitly for this second scan.
        live_lock.unlock().unwrap();
        drop(live_lock);
        clean_stale_credentials(&home);
        assert!(!live_config.exists());
    }

    #[test]
    fn runtime_cleanup_skips_active_stages_and_never_follows_native_links() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let store = launch_root(&home).unwrap();
        ensure_private_dir(&store).unwrap();
        let external = root.join("native");
        fs::create_dir(&external).unwrap();
        fs::write(external.join("history"), "original").unwrap();
        let pending = store.join(crate::storage::new_id());
        fs::create_dir(&pending).unwrap();
        let alias = store.join(crate::storage::new_id());
        symlink(&external, &alias).unwrap();
        let stage = stage_at(store.join(crate::storage::new_id()), AgentTool::ClaudeCode);
        symlink(&external, stage.tool_home.join("projects")).unwrap();
        let lock = fs::File::create(stage.base.join(ACTIVE_FILE)).unwrap();
        crate::platform::file_lock::try_lock(&lock).unwrap();
        clean_stale_credentials(&home);
        assert!(stage.base.is_dir());
        drop(lock);
        clean_stale_credentials(&home);
        assert!(!stage.base.exists());
        assert!(pending.is_dir() && alias.is_symlink());
        assert_eq!(
            fs::read_to_string(external.join("history")).unwrap(),
            "original"
        );
        assert!(!root.join("terminal-state").exists());
        let redirected = root.join("redirect");
        fs::rename(&home.runtime_dir, &redirected).unwrap();
        symlink(&redirected, &home.runtime_dir).unwrap();
        assert!(launch_root(&home).is_err());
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
            grants: std::collections::BTreeMap::from([(project.clone(), (0, 0))]),
            excluded: BTreeSet::new(),
            archive_root: None,
            own_archives: BTreeSet::new(),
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
        let outcome = execute(Prepared::prepare(&cmd, &scope, &state).unwrap(), &project);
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
        let database = home.join("data");
        let other_link = root.join("other-agent-linked");
        let native = root.join("user/.codex/sessions");
        let ordinary = parent.join("terminal-state/ordinary");
        let state = stage_at(
            runtime.join(TERMINALS).join(crate::storage::new_id()),
            AgentTool::Codex,
        );
        let sibling = runtime
            .join(TERMINALS)
            .join(crate::storage::new_id())
            .join("home");
        let remote = runtime.join("remote");
        for path in [
            &sibling,
            &remote,
            &state.tool_home,
            &state.base.join("tmp"),
            &ordinary,
            &parent,
            &second,
            &outside,
            &home,
            &archive,
            &attached,
            &other_agent,
            &runtime,
            &database,
            &other_link,
            &native,
        ] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("existing"), "probe").unwrap();
        }
        symlink(&database, home.join("database-link")).unwrap();
        symlink(&other_agent, parent.join("other-link")).unwrap();
        symlink(&outside, parent.join("escape")).unwrap();
        let tests = |cwd: &Path, yes: Vec<PathBuf>, no: Vec<PathBuf>| {
            let mut args = vec![
                "-c".to_owned(),
                concat!(
                    "/bin/cat \"$1/existing\" >/dev/null || exit 15; ",
                    "if (printf leak >\"$1/created\") 2>/dev/null; then exit 16; fi; shift; ",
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
                runtime.to_string_lossy().into_owned(),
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
            archive_root: Some(home.join("agents")),
            own_archives: BTreeSet::from([archive.clone()]),
            grants: std::collections::BTreeMap::from([
                (parent.clone(), (0, 0)),
                (second.clone(), (0, 0)),
            ]),
            excluded: BTreeSet::from([other_agent.clone(), database.clone(), other_link.clone()]),
        };
        let mut open = vec![
            state.tool_home.clone(),
            state.base.join("tmp"),
            ordinary,
            parent.clone(),
            second,
            home.clone(),
        ];
        let mut blocked = vec![
            outside,
            native,
            parent.join("escape"),
            sibling,
            remote,
            database.clone(),
            other_agent,
            other_link,
            home.join("database-link"),
            parent.join("other-link"),
        ];
        for is_agent in [true, false] {
            if !is_agent {
                scope.agent = None;
                scope.cwd = parent.clone();
                scope.own_archives.clear();
                scope.excluded.insert(attached.clone());
                blocked.extend([archive.clone(), attached.clone()]);
            } else {
                open.extend([archive.clone(), attached.clone()]);
            }
            let cmd = tests(&scope.cwd, open.clone(), blocked.clone());
            let outcome = execute(Prepared::prepare(&cmd, &scope, &state).unwrap(), &scope.cwd);
            assert!(outcome.status.success(), "{:?}", outcome);
            assert_eq!(outcome.stdout, b"filter works");
            for path in &blocked {
                assert!(!path.join("forbidden").exists());
            }
            open.retain(|p| p != &archive && p != &attached);
        }
    }

    #[test]
    #[ignore = "uses installed Codex network diagnostics with an empty account"]
    fn installed_codex_anonymous_network_diagnostics() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let state = state_under(&root, AgentTool::Codex);
        let scope = FileScope {
            project: "network".into(),
            agent: None,
            cwd: project.clone(),
            grants: std::collections::BTreeMap::from([(project.clone(), (0, 0))]),
            excluded: BTreeSet::from([root.join("data")]),
            archive_root: Some(root.join("agents")),
            own_archives: BTreeSet::new(),
        };
        let cmd = AgentToolCommand {
            program: std::env::var("NE_TEST_CODEX").unwrap(),
            args: ["doctor", "--network-only", "--no-color", "--ascii"]
                .map(str::to_owned)
                .into(),
            cwd: Some(project.clone()),
        };
        let output = execute(Prepared::prepare(&cmd, &scope, &state).unwrap(), &project);
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let reachable = text.contains("[ok] reachability");
        eprintln!(
            "anonymous provider reachable={reachable}, HTTP 405={}, anonymous handshake 401={}",
            text.contains("HTTP 405"),
            text.contains("401 Unauthorized")
        );
        assert!(
            output.status.success() && reachable,
            "Codex network probe failed"
        );
    }

    #[test]
    #[ignore = "requires the active macOS loopback HTTPS proxy in NE_TEST_CONNECT_PROXY_URL"]
    fn agy_reaches_the_oauth_endpoint_through_the_system_proxy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let state = state_under(&root, AgentTool::Antigravity);
        let scope = FileScope {
            project: "proxy-test".into(),
            agent: None,
            cwd: project.clone(),
            grants: std::collections::BTreeMap::from([(project.clone(), (0, 0))]),
            excluded: BTreeSet::new(),
            archive_root: None,
            own_archives: BTreeSet::new(),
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
                Prepared::prepare(&command, &scope, &state).unwrap(),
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
    }

    #[test]
    fn terminal_can_reach_local_unix_services() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let project = root.join("p");
        fs::create_dir(&project).unwrap();
        let state = state_under(&root, AgentTool::Codex);
        // /tmp is deliberately short: AF_UNIX address fields have a fixed bound.
        let sockets = tempfile::tempdir_in("/tmp").unwrap();
        let sockets_root = sockets.path().canonicalize().unwrap();
        let allowed = sockets_root.join("a.sock");
        let listener = UnixListener::bind(&allowed).unwrap();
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
            grants: std::collections::BTreeMap::from([(project.clone(), (0, 0))]),
            excluded: BTreeSet::new(),
            archive_root: None,
            own_archives: BTreeSet::new(),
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
                Prepared::prepare(&curl(socket), &scope, &state).unwrap(),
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
    }
}
