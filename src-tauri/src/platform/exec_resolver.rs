//! Executable resolution for agent CLIs.
//!
//! A GUI app launched from Finder / Explorer does not inherit the user's
//! interactive shell PATH, so `Command::new("claude")` is not reliable.
//! We resolve concrete executable paths once, cache them in
//! `agent_tool_installations`, and re-verify on every app start.

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::domain::AgentTool;
use crate::error::{other, Result};

#[derive(Debug, Clone, Serialize)]
pub struct AgentToolInstallation {
    pub agent: AgentTool,
    pub executable_path: String,
    pub version: Option<String>,
}

/// Resolve known npm launchers without passing caller text through cmd.exe.
#[cfg(windows)]
pub(crate) fn npm_entry(shim: &Path) -> Option<(PathBuf, PathBuf)> {
    if !shim.is_absolute() {
        return None;
    }
    let dir = shim.parent()?;
    let entries: &[&str] = match shim.file_name()?.to_str()?.to_ascii_lowercase().as_str() {
        "codex.cmd" => &[r"node_modules\@openai\codex\bin\codex.js"],
        "claude.cmd" => &[r"node_modules\@anthropic-ai\claude-code\cli.js"],
        "pi.cmd" => &[
            r"node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js",
            r"node_modules\@earendil-works\pi-coding-agent\dist\cli.js",
            r"node_modules\@mariozechner\pi-coding-agent\dist\bundle\cli.js",
            r"node_modules\@mariozechner\pi-coding-agent\dist\cli.js",
        ],
        _ => return None,
    };
    let source = std::fs::read_to_string(shim).ok()?;
    let entry = entries.iter().find(|file| {
        source.contains(&format!(r#""%dp0%\{file}" %*"#)) && dir.join(file).is_file()
    })?;
    let local = dir.join("node.exe");
    let node = if local.is_file() {
        local
    } else {
        crate::platform::exec_resolver::resolve_executable("node")?
    };
    if !node.is_absolute() || !node.file_name()?.to_str()?.eq_ignore_ascii_case("node.exe") {
        return None;
    }
    // Node can reject verbatim Windows script paths with EISDIR on the drive.
    // Only hand off the ordinary spelling if it resolves to the same file.
    let script = dir.join(entry);
    let plain = crate::platform::paths::normalize_external_path(&script);
    if plain != script && plain.canonicalize().ok()? != script.canonicalize().ok()? {
        return None;
    }
    Some((node, plain))
}

/// Extra directories to probe beyond the inherited PATH, because GUI apps
/// on macOS commonly miss homebrew / nvm / cargo locations.
fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if let Some(home) = crate::platform::paths::resolve_home() {
        if cfg!(target_os = "macos") {
            dirs.push(home.join(".local/bin"));
            dirs.push(home.join(".cargo/bin"));
            #[cfg(target_os = "macos")]
            dirs.extend(nvm_bin_dirs(
                &home,
                std::env::var_os("NVM_DIR").as_deref().map(Path::new),
            ));
            // fnm / volta style default node
            dirs.push(home.join(".volta/bin"));
        } else if cfg!(target_os = "windows") {
            dirs.push(home.join("AppData/Roaming/npm"));
            dirs.push(home.join(".cargo/bin"));
        } else {
            dirs.push(home.join(".local/bin"));
            dirs.push(home.join(".cargo/bin"));
        }
    }
    if cfg!(target_os = "macos") {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    dirs
}

/// nvm installs global npm packages separately for each Node version.
#[cfg(target_os = "macos")]
fn nvm_bin_dirs(home: &Path, configured: Option<&Path>) -> Vec<PathBuf> {
    let root = configured
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".nvm"));
    let mut versions: Vec<_> = std::fs::read_dir(root.join("versions/node"))
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let version = node_version(path.file_name()?.to_str()?)?;
            let bin = path.join("bin");
            bin.is_dir().then_some((version, bin))
        })
        .collect();
    versions.sort_unstable_by(|a, b| b.cmp(a));
    versions.into_iter().map(|(_, bin)| bin).collect()
}

#[cfg(target_os = "macos")]
fn node_version(name: &str) -> Option<[u32; 3]> {
    let mut parts = name.strip_prefix('v')?.split('.');
    let version = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(version)
}

#[cfg(target_os = "macos")]
pub(crate) fn cli_node_bin(program: &Path) -> Option<PathBuf> {
    if let Some(bin) = nvm_node_bin(program) {
        return Some(bin.to_owned());
    }
    // Pi's standalone launcher can live in ~/.local/bin with no Node beside it.
    // Match its managed runtime first, then look beyond the GUI's sparse PATH.
    if !program.is_absolute() || program.file_name()? != "pi" {
        return None;
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| super::paths::resolve_home().map(|home| home.join(".local/share")));
    data.into_iter()
        .map(|root| root.join("pi-node/current/bin"))
        .chain(candidate_dirs())
        .find(|dir| dir.is_absolute() && is_executable_file(&dir.join("node")))
}

/// An nvm-installed npm shim usually invokes `node` via its shebang.
#[cfg(target_os = "macos")]
pub(crate) fn nvm_node_bin(program: &Path) -> Option<&Path> {
    if !program.is_absolute() {
        return None;
    }
    let bin = program.parent()?;
    let version = bin.parent()?;
    if bin.file_name()?.to_str()? != "bin"
        || !version.parent()?.ends_with("versions/node")
        || node_version(version.file_name()?.to_str()?).is_none()
        || !is_executable_file(&bin.join("node"))
    {
        return None;
    }
    Some(bin)
}

#[cfg(target_os = "macos")]
pub(crate) fn use_cli_node(command: &mut std::process::Command) {
    let Some(bin) = cli_node_bin(Path::new(command.get_program())) else {
        return;
    };
    let inherited = command
        .get_envs()
        .find(|(key, _)| *key == "PATH")
        .map(|(_, value)| value.map(std::ffi::OsStr::to_os_string))
        .unwrap_or_else(|| std::env::var_os("PATH"));
    let paths = std::iter::once(bin.clone()).chain(
        inherited
            .as_deref()
            .into_iter()
            .flat_map(std::env::split_paths)
            .filter(|dir| *dir != bin),
    );
    if let Ok(path) = std::env::join_paths(paths) {
        command.env("PATH", path);
    }
}

fn candidate_file_names(name: &str) -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        let exts = std::env::var("PATHEXT")
            .map(|v| {
                v.split(';')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|_| vec![".EXE".into(), ".CMD".into(), ".BAT".into()]);
        let mut out = vec![
            format!("{}.exe", name),
            format!("{}.cmd", name),
            format!("{}.bat", name),
        ];
        for e in exts {
            out.push(format!("{}{}", name, e.to_lowercase()));
        }
        out
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec![name.to_string()]
    }
}

/// Probe the CLI version with a HARD timeout. Best effort — an agent
/// without `--version` support still resolves, just without a version
/// string, and a hanging probe can never stall app startup.
fn probe_version(exec: &PathBuf) -> Option<String> {
    const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
    let mut command = std::process::Command::new(exec);
    #[cfg(target_os = "macos")]
    use_cli_node(&mut command);
    // Version probes must not share the parent terminal's console/title.
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    let mut child = command
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => break None,
        }
    };
    let status = status?;
    if !status.success() {
        return None;
    }
    // The child exited within the deadline; the pipe is complete, read it
    // (take() avoids blocking forever on a pathological descriptor).
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        use std::io::Read;
        let _ = pipe.read_to_string(&mut stdout);
    }
    let text = stdout
        .trim()
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Locate an executable by bare name, outside the inherited PATH.
///
/// Extracted out of [`resolve`] because the candidate-dir logic exists for a
/// reason that has nothing to do with Agents: a GUI app started by Finder /
/// Explorer does not inherit the shell PATH, so `Command::new("git")` fails
/// even when git is installed. The WorkspaceResolver needs
/// the same guarantee for `git`, so the locator is generic and `resolve`
/// becomes one of its callers.
///
/// A `name` that already contains a separator, or is absolute, is used as
/// given — a caller that knows where its binary lives must not be second-guessed.
/// Returns `None` when nothing executable is found; never an error, because
/// every caller treats "no binary" as an observation rather than a failure.
pub fn resolve_executable(name: &str) -> Option<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let explicit = Path::new(name);
    if explicit.is_absolute() || name.contains('/') || name.contains('\\') {
        return is_executable_file(explicit).then(|| explicit.to_path_buf());
    }
    find_executable(name, candidate_dirs())
}

fn find_executable(name: &str, dirs: Vec<PathBuf>) -> Option<PathBuf> {
    for dir in dirs {
        for file in candidate_file_names(name) {
            let candidate = dir.join(&file);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_executable_file(p: &Path) -> bool {
    p.is_file() && (cfg!(target_os = "windows") || is_executable_unix(p))
}

/// Executable names to probe for an agent tool, in order. These may also serve
/// management commands such as DSH plugins; they do not imply support for
/// terminal sessions. Check the adapter's terminal capability separately.
pub fn cli_names(agent: AgentTool) -> Vec<&'static str> {
    match agent {
        AgentTool::Codex => vec!["codex"],
        AgentTool::ClaudeCode => vec!["claude"],
        AgentTool::Pi => vec!["pi"],
        AgentTool::Qoder => vec![],
        // Electron GUI: only /Applications/WorkBuddy.app/Contents/MacOS/Electron.
        AgentTool::WorkBuddy => vec![],
        // dsh's CLI ships inside the app bundle (not on PATH by default).
        // Boot-style launches still need a user-chosen profile and stay
        // unavailable; the `plugin --profile desktop` subcommand, however,
        // names its profile explicitly and is safe to resolve here.
        // macOS uses the bundled absolute path; Windows is PATH-only until
        // the in-bundle path is verified on a real install.
        AgentTool::Dsh => dsh_cli_names(),
        // Desktop app: its runtime lives inside the bundle (`zcode.cjs`) and
        // is not usable standalone — the app hosts it.
        AgentTool::ZCode => vec![],
        // The official Antigravity CLI (`agy`, install script at
        // antigravity.google/cli/install.sh), a native binary on PATH.
        AgentTool::Antigravity => vec!["agy"],
    }
}

pub fn resolve(agent: AgentTool) -> Result<AgentToolInstallation> {
    let names: Vec<&str> = cli_names(agent);
    if names.is_empty() {
        // Reading an agent tool's transcripts never depends on its CLI; only
        // launching does. Saying so beats a PATH error the user cannot fix.
        return Err(other(format!(
            "{} 没有可启动的 CLI，NoEnding 只读取它的历史会话",
            agent.display_name()
        )));
    }
    for name in names {
        if let Some(candidate) = resolve_executable(name) {
            return Ok(AgentToolInstallation {
                agent,
                executable_path: candidate.to_string_lossy().to_string(),
                version: probe_version(&candidate),
            });
        }
    }
    Err(other(format!(
        "未找到 {} CLI，请先安装或将其加入 PATH（尝试过 {} 个候选目录）",
        agent.display_name(),
        candidate_dirs().len()
    )))
}

#[cfg(unix)]
fn is_executable_unix(p: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_unix(_p: &std::path::Path) -> bool {
    true
}

/// Resolve with a time budget per agent so a hanging `--version` probe
/// cannot stall startup (versions are optional metadata).
pub fn resolve_quiet(agent: AgentTool) -> Option<AgentToolInstallation> {
    let t = Instant::now();
    let r = resolve(agent).ok();
    if r.is_some() {
        tracing_ok(agent, t.elapsed());
    }
    r
}

fn tracing_ok(agent: AgentTool, elapsed: std::time::Duration) {
    eprintln!(
        "[exec-resolver] {} resolved in {}ms",
        agent.display_name(),
        elapsed.as_millis()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `resolve_executable` is what lets `git` be found at all from a
    /// Finder-launched app, so its own contract is pinned here
    /// without depending on what happens to be installed: an empty name and a
    /// missing explicit path resolve to nothing, and an explicit path that *is*
    /// executable is used verbatim rather than re-searched.
    #[test]
    fn explicit_paths_are_used_as_given() {
        assert!(resolve_executable("").is_none());
        assert!(resolve_executable("   ").is_none());
        let absent = std::env::temp_dir().join("noending-not-an-executable-9f3c1a");
        assert!(resolve_executable(&absent.to_string_lossy()).is_none());
        // A bare name that cannot exist anywhere: no candidate, no panic.
        assert!(resolve_executable("noending-definitely-not-installed-9f3c1a").is_none());

        let dir = std::env::temp_dir().join(format!("noending-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("noending-fake-git");
        std::fs::write(&fake, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(
                resolve_executable(&fake.to_string_lossy()).as_deref(),
                Some(fake.as_path())
            );
            // Not executable ⇒ not a candidate.
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(resolve_executable(&fake.to_string_lossy()).is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn nvm_search_and_launch_work_without_a_shell_environment() {
        use std::os::unix::fs::PermissionsExt;

        let home = std::env::temp_dir().join(format!("noending nvm's {}", uuid::Uuid::new_v4()));
        let versions = home.join(".nvm/versions/node");
        let latest = versions.join("v24.15.0/bin");
        let with_codex = versions.join("v22.16.2/bin");
        let older = versions.join("v9.9.9/bin");
        for bin in [&latest, &with_codex, &older] {
            std::fs::create_dir_all(bin).unwrap();
        }
        let make_executable = |path: &Path, body: &str| {
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        make_executable(&with_codex.join("codex"), "#!/usr/bin/env node\n");
        make_executable(
            &with_codex.join("node"),
            "#!/bin/sh\nprintf 'codex via nvm'\n",
        );
        make_executable(&older.join("codex"), "#!/bin/sh\nexit 1\n");

        let dirs = nvm_bin_dirs(&home, None);
        assert_eq!(dirs, vec![latest, with_codex.clone(), older]);
        let codex = find_executable("codex", dirs).unwrap();
        assert_eq!(codex, with_codex.join("codex"));

        let mut process = std::process::Command::new(&codex);
        process.env_clear().env("PATH", "/usr/bin:/bin");
        use_cli_node(&mut process);
        let direct = process.output().unwrap();
        assert!(direct.status.success(), "{:?}", direct.stderr);
        assert_eq!(direct.stdout, b"codex via nvm");

        let launch = crate::adapters::AgentToolCommand {
            program: codex.to_string_lossy().into_owned(),
            args: vec![],
            cwd: None,
        };
        let wrapped = crate::terminal::spawn::wrapped_command(&launch, false);
        let embedded = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&wrapped.get_argv()[3])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        assert!(embedded.status.success(), "{:?}", embedded.stderr);
        assert_eq!(embedded.stdout, b"codex via nvm");
    }

    #[test]
    fn candidate_names_cover_the_platform_suffixes() {
        let names = candidate_file_names("git");
        if cfg!(target_os = "windows") {
            // `.exe` must be spelled out: we hand the resolved path to
            // `Command::new` ourselves, and a bare `git` would not resolve.
            assert!(names.contains(&"git.exe".to_string()), "{names:?}");
            assert!(names.contains(&"git.cmd".to_string()), "{names:?}");
        } else {
            assert_eq!(names, vec!["git".to_string()]);
        }
    }
}

/// dsh executable candidates: PATH first, then the bundled CLI inside the
/// app install (macOS). Windows stays PATH-only until verified on a real
/// install.
fn dsh_cli_names() -> Vec<&'static str> {
    if cfg!(target_os = "windows") {
        vec!["dsh"]
    } else {
        vec![
            "dsh",
            "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh",
        ]
    }
}
