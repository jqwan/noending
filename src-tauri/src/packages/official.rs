//! A single NoEnding integration per Home and host. Never register a second
//! MCP transport, write project files or serialize per-terminal credentials.
mod bundle;
mod guides;
pub(crate) mod shortcuts;
use super::{
    Capabilities, Origin, PackageEntry, PackageInventory, PackageOperationResult, Scope,
    ScopeState, ToggleState,
};
use crate::{
    cli::{CliError, CliResult},
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
    workspace::home::NoEndingHome,
};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use std::{path::Path, sync::Mutex};

#[cfg(target_os = "macos")]
pub(crate) fn terminal_files(
    db: &Db,
    home: &NoEndingHome,
    tool: AgentTool,
) -> Result<Vec<std::path::PathBuf>> {
    if !enabled(db, tool) {
        return Ok(Vec::new());
    }
    bundle::Bundle::new(home, tool, &crate::cli::executable()?).terminal_files()
}

// Preserve the different argument orders used by existing managed configurations.
pub(crate) fn mcp_args(tool: AgentTool, home: &str) -> [&str; 4] {
    if tool == AgentTool::Codex {
        ["mcp", "serve", "--home", home]
    } else {
        ["--home", home, "mcp", "serve"]
    }
}

const PREFIX: &str = "noending.official/";
const VERSION: &str = env!("CARGO_PKG_VERSION");
static MUTATION: Mutex<()> = Mutex::new(());

pub(crate) fn tool(id: &str) -> Option<AgentTool> {
    let name = id.strip_prefix(PREFIX)?;
    AgentTool::parse(name).filter(|a| a.as_str() == name)
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Hook {
    Codex,
    Claude,
    Pi,
    Antigravity,
}
pub(crate) fn hook(agent: AgentTool) -> Option<Hook> {
    match agent {
        AgentTool::Codex => Some(Hook::Codex),
        AgentTool::ClaudeCode => Some(Hook::Claude),
        AgentTool::Pi => Some(Hook::Pi),
        AgentTool::Antigravity => Some(Hook::Antigravity),
        _ => None,
    }
}
fn key(agent: AgentTool) -> String {
    format!("plugins.noending.{}", agent.as_str())
}

// Missing preference preserves the integrated behavior of earlier releases.
// Updates and repairs never grant desktop authorization or reset this setting.
pub(crate) fn enabled_conn(conn: &Connection, agent: AgentTool) -> Result<bool> {
    let pref: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key=?",
            [key(agent)],
            |r| r.get(0),
        )
        .optional()?;
    Ok(matches!(pref.as_deref(), None | Some("enabled")))
}
pub(crate) fn enabled(db: &Db, agent: AgentTool) -> bool {
    enabled_conn(&db.read(), agent).unwrap_or(false)
}
pub(crate) fn session_enabled(db: &Db, session: &str) -> Result<bool> {
    let c = db.read();
    let name: Option<String> = c
        .query_row(
            "SELECT agent_tool FROM sessions WHERE id=?",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    match name.as_deref().and_then(AgentTool::parse) {
        Some(agent) => enabled_conn(&c, agent),
        None => Ok(true), // Let the existing identity verifier report missing sessions.
    }
}
pub(crate) fn require_session(db: &Db, session: &str) -> CliResult<()> {
    if session_enabled(db, session)? {
        Ok(())
    } else {
        Err(disabled())
    }
}
pub(crate) fn disabled() -> CliError {
    CliError::new(
        "plugin_disabled",
        "此运行工具的 NoEnding 官方插件已停用，请在「插件包」中启用。",
    )
}

pub(crate) fn prepare(db: &Db, home: &NoEndingHome, exe: &Path) -> Result<()> {
    let _guard = MUTATION.lock().map_err(|_| other("插件操作锁不可用"))?;
    let _access = home.acquire_access()?;
    let mut warnings = Vec::new();
    for &agent in AgentTool::all() {
        if let Err(e) = bundle::Bundle::new(home, agent, exe).install() {
            warnings.push(format!("{}: {e}", agent.display_name()));
        }
    }
    // A damaged bundle for one tool must not leave global native skill links active.
    if let Err(error) = crate::skills::retire_builtin_sources(db, home) {
        warnings.push(error.to_string());
    }
    if warnings.is_empty() {
        Ok(())
    } else {
        Err(other(warnings.join("\n")))
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct Status {
    pub enabled: bool,
    pub current: bool,
    pub skill: bool,
    pub cli: bool,
    pub mcp: bool,
    pub hook: Option<String>,
    pub desktop: bool,
    pub connected: bool,
    pub version: String,
    pub fingerprint: String,
}

pub(crate) fn inspect(
    db: &Db,
    home: &NoEndingHome,
    agent: AgentTool,
    exe: &Path,
) -> Result<Status> {
    let bundle = bundle::Bundle::new(home, agent, exe);
    let state = bundle.check()?;
    Ok(Status {
        enabled: enabled_conn(&db.read(), agent)?,
        current: state.current,
        skill: state.skill,
        cli: state.cli,
        mcp: state.mcp,
        hook: hook(agent).map(|hook| {
            match hook {
                Hook::Claude => "Claude Code 会话插件",
                Hook::Pi => "Pi 会话扩展",
                Hook::Antigravity => "Antigravity 事件钩子",
                Hook::Codex => "Codex 生命周期钩子",
            }
            .to_owned()
        }),
        desktop: false,
        connected: false,
        version: VERSION.to_owned(),
        fingerprint: bundle.fingerprint(),
    })
}
pub(crate) fn entry(
    db: &Db,
    home: &NoEndingHome,
    agent: AgentTool,
    exe: &Path,
) -> Result<PackageEntry> {
    let bundle = bundle::Bundle::new(home, agent, exe);
    let path = bundle.root();
    let active = enabled_conn(&db.read(), agent)?;
    let id = format!("{PREFIX}{}", agent.as_str());
    let revision = super::files::key(format!(
        "{}:{id}:{active}:{}",
        home.root_str(),
        bundle.fingerprint()
    ));
    let manifest = path.join("noending.json");
    let warning = match bundle.manifest_current() {
        Ok(true) => None,
        Ok(false) => Some("内置插件需要更新或修复".into()),
        Err(e) => Some(e.to_string()),
    };
    Ok(PackageEntry {
        id,
        agent: Some(agent),
        name: "NoEnding 官方插件".into(),
        version: VERSION.to_string(),
        description: "统一提供协作指南、会话工具和事件通知。随 NoEnding 更新，沿用当前工作区授权。"
            .into(),
        origin: Origin::NoEndingManaged,
        marketplace: None,
        install_path: Some(path.to_string_lossy().into_owned()),
        scopes: vec![ScopeState {
            scope: Scope::User,
            state: if active {
                ToggleState::Enabled
            } else {
                ToggleState::Disabled
            },
            config_path: manifest.to_string_lossy().into_owned(),
            config_exists: manifest.is_file(),
        }],
        capabilities: Capabilities {
            uninstall: false,
            toggle: true,
        },
        revision,
        error: warning,
    })
}
pub(crate) fn append(db: &Db, home: &NoEndingHome, inventory: &mut PackageInventory) -> Result<()> {
    let exe = crate::cli::executable()?;
    // Hide only our own native hook implementation, not similarly named user plugins.
    inventory.packages.retain(|p| {
        tool(&p.id).is_none()
            && !(p.agent == Some(AgentTool::Antigravity)
                && p.name == "noending-terminal-identity"
                && p.origin == Origin::NoEndingManaged
                && p.install_path.as_ref().is_some_and(|root| {
                    std::fs::read(Path::new(root).join(".noending-managed"))
                        .is_ok_and(|v| v == b"noending-terminal-identity-v1\n")
                }))
    });
    for &agent in AgentTool::all().iter().rev() {
        inventory.packages.insert(0, entry(db, home, agent, &exe)?);
    }
    Ok(())
}

pub(crate) fn change(
    db: &Db,
    home: &NoEndingHome,
    agent: AgentTool,
    expected: &str,
    action: Option<bool>,
    exe: &Path,
) -> Result<PackageOperationResult> {
    let _guard = MUTATION.lock().map_err(|_| other("插件操作锁不可用"))?;
    let _access = home.acquire_access()?;
    let current = entry(db, home, agent, exe)?;
    super::files::check_revision(&current.revision, expected)?;
    if action != Some(false) {
        bundle::Bundle::new(home, agent, exe).install()?;
    }
    if let Some(active) = action {
        db.set_setting(&key(agent), if active { "enabled" } else { "disabled" })?;
    }
    Ok(PackageOperationResult {
        message: match action {
            Some(true) => "已启用官方插件。重新加载运行工具可读取最新配置。",
            Some(false) => "已停用该工具的协作接入，原授权和独立 CLI 已保留。",
            None => "已校验并修复内置组件，原启停设置不变。",
        }
        .into(),
    })
}

#[cfg(test)]
mod tests;

// Verified hosts without a native Skill loader use this same embedded copy.
// Never read an arbitrary path or reveal the private launcher configuration.
pub(crate) fn guide(page: &str) -> CliResult<serde_json::Value> {
    let mut pages = Vec::new();
    let mut selected = None;
    for skill in guides::SKILLS {
        for &(path, body) in skill.files {
            let page_name = if path == "SKILL.md" {
                skill.entry
            } else if let Some(name) = path
                .strip_prefix("references/")
                .and_then(|s| s.strip_suffix(".md"))
            {
                name
            } else {
                continue;
            };
            pages.push(page_name);
            if page_name == page {
                selected = Some((skill.name, body));
            }
        }
    }
    let (name, body) = selected
        .ok_or_else(|| CliError::new("invalid_arguments", "请先用 guide=index 查看内置技能目录"))?;
    Ok(serde_json::json!({"name":name,"version":VERSION,"page":page,"body":body,"pages":pages}))
}
