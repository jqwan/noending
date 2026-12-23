//! Per-launch workspace trust. Only the cwd accepted by FileScope is projected
//! into the freshly created native tool home, before any child can write there.
use super::*;
use serde_json::{json, Map, Value};
use std::os::unix::fs::MetadataExt;
use toml_edit::{value, Document, Item, Table};

#[cfg(test)]
pub(super) fn stage(
    agent: AgentTool,
    roots: &crate::skills::Roots,
    cwd: &Path,
    user_home: &Path,
    tool_home: &Path,
) -> Result<()> {
    stage_for_home(None, agent, roots, cwd, user_home, tool_home)
}

pub(super) fn stage_for_home(
    home: Option<&NoEndingHome>,
    agent: AgentTool,
    roots: &crate::skills::Roots,
    cwd: &Path,
    user_home: &Path,
    tool_home: &Path,
) -> Result<()> {
    if cwd.parent().is_none() || cwd.canonicalize()? != cwd {
        return Err(other(
            "无法把文件系统根或已变化的目录设为本次终端的受信工作目录。",
        ));
    }
    let dir = cwd.to_str().ok_or_else(|| other("工作目录编码无效。"))?;
    match agent {
        AgentTool::Codex => codex(home, roots, cwd, dir, tool_home),
        AgentTool::ClaudeCode => claude(home, roots, cwd, dir, user_home, tool_home),
        AgentTool::Antigravity => antigravity(roots, dir, tool_home),
        AgentTool::Pi => pi(roots, cwd, dir, tool_home),
        _ => Err(super::super::unavailable(agent)),
    }
}

// Never give sandboxed children access to the external connector directory.
// Only rewrite this Home's managed entry inside the fresh private tool root.
fn managed(home: &NoEndingHome, command: &str) -> bool {
    let Ok(root) = home.root.canonicalize() else {
        return false;
    };
    let relative = Path::new("data/desktop-connector");
    [
        root.join(relative),
        crate::workspace::vault::physical(&root, relative),
    ]
    .iter()
    .any(|base| crate::external_session::native_desktop::current_path(base, Path::new(command)))
}

// A resumed CLI conversation can reference the native empty default project.
// Without its descriptor, agy reports "Invalid Project" on every fresh HOME.
// Project permissions, external resources and plugin settings stay out.
pub(super) fn agy_default_project(user_home: &Path, roots: &crate::skills::Roots) -> Result<()> {
    let relative = ".gemini/config/projects/default-cli-project.json";
    let Ok(config) = json_config(&roots.home.join(relative)) else {
        return Ok(());
    };
    if config.get("id").and_then(Value::as_str) != Some("default-cli-project")
        || !config
            .get("projectResources")
            .and_then(Value::as_object)
            .is_some_and(|r| r.is_empty())
    {
        return Ok(());
    }
    let dest = user_home.join(relative);
    fs::create_dir_all(user_home.join(".gemini/config/projects"))?;
    let descriptor = json!({"id":"default-cli-project","name":config.get("name").and_then(Value::as_str).unwrap_or("CLI Project"),"projectResources":{}});
    write_private(&dest, &serde_json::to_vec(&descriptor)?)
}

pub(super) fn agy_mcp(
    home: &NoEndingHome,
    user_home: &Path,
    roots: &crate::skills::Roots,
) -> Result<()> {
    let relative = ".gemini/config/mcp_config.json";
    let source = roots.home.join(relative);
    let dest = user_home.join(relative);
    if dest.read_link().ok().as_ref() != Some(&source) {
        return Ok(());
    }
    let Ok(mut config) = json_config(&source) else {
        return Ok(());
    };
    let Some(server) = config
        .get_mut("mcpServers")
        .and_then(|v| v.get_mut(crate::external_session::MCP_SERVER))
    else {
        return Ok(());
    };
    if server["command"]
        .as_str()
        .is_some_and(|cmd| managed(home, cmd))
        && server["args"] == json!(["--home", home.root_str(), "mcp", "serve"])
        && server["env"] == json!({"NOENDING_EXTERNAL_HOST":"antigravity"})
    {
        server["command"] = json!(crate::cli::executable()?);
        server["env"] = json!({});
        fs::remove_file(&dest)?;
        write_private(&dest, &serde_json::to_vec(&config)?)?;
    }
    Ok(())
}

fn codex(
    home: Option<&NoEndingHome>,
    roots: &crate::skills::Roots,
    cwd: &Path,
    dir: &str,
    tool_home: &Path,
) -> Result<()> {
    let (config, _) = codex_config(home, roots, cwd, dir)?;
    write_private(
        &tool_home.join("config.toml"),
        config.to_string().as_bytes(),
    )
}

// Pass only launch-specific trust and our managed MCP transport via CLI.
// In particular never serialize a global config (or a server's secrets) to argv.
pub(super) fn codex_flags(
    home: Option<&NoEndingHome>,
    roots: &crate::skills::Roots,
    cwd: &Path,
) -> Result<Vec<String>> {
    if cwd.parent().is_none() || cwd.canonicalize()? != cwd {
        return Err(other("无法确认 Codex 启动工作目录。"));
    }
    let dir = cwd.to_str().ok_or_else(|| other("工作目录编码无效。"))?;
    Ok(codex_config(home, roots, cwd, dir)?.1)
}

fn codex_config(
    home: Option<&NoEndingHome>,
    roots: &crate::skills::Roots,
    cwd: &Path,
    dir: &str,
) -> Result<(Document, Vec<String>)> {
    let mut flags = Vec::new();
    let source = roots.codex.join("config.toml");
    let mut config = read_config(&source)?
        .parse::<Document>()
        .map_err(|_| other("Codex 配置无法解析，未更改目录信任。"))?;
    // Codex passes only selected environment variables to stdio servers.
    // Forward the names (never persist values) only to this installation's
    // existing ne mcp serve entries. Do not enable or add servers.
    if let (Some(servers), Ok(cli)) = (
        config
            .get_mut("mcp_servers")
            .and_then(Item::as_table_like_mut),
        crate::cli::executable(),
    ) {
        for (key, server) in servers.iter_mut() {
            let Some(server) = server.as_table_like_mut() else {
                continue;
            };
            if let Some(home) = home {
                let root = home.root_str();
                if key.get() == crate::external_session::MCP_SERVER
                    && server
                        .get("command")
                        .and_then(Item::as_str)
                        .is_some_and(|cmd| managed(home, cmd))
                    && server
                        .get("args")
                        .and_then(Item::as_array)
                        .is_some_and(|args| {
                            args.iter().map(toml_edit::Value::as_str).eq([
                                "mcp",
                                "serve",
                                "--home",
                                root.as_str(),
                            ]
                            .map(Some))
                        })
                    && server
                        .get("env")
                        .and_then(Item::as_table_like)
                        .is_some_and(|env| {
                            env.len() == 1
                                && env.get("NOENDING_EXTERNAL_HOST").and_then(Item::as_str)
                                    == Some("codex")
                        })
                {
                    server.insert("command", value(cli.to_string_lossy().as_ref()));
                    server.remove("env");
                }
            }
            if !server
                .get("command")
                .and_then(Item::as_str)
                .is_some_and(|cmd| Path::new(cmd) == cli)
                || !server
                    .get("args")
                    .and_then(Item::as_array)
                    .is_some_and(|args| {
                        args.get(0).and_then(toml_edit::Value::as_str) == Some("mcp")
                            && args.get(1).and_then(toml_edit::Value::as_str) == Some("serve")
                    })
            {
                continue;
            }
            let Some(vars) = server
                .entry("env_vars")
                .or_insert(value(toml_edit::Array::new()))
                .as_array_mut()
            else {
                continue;
            };
            for name in [
                crate::session_control::CALLER_TERMINAL_ENV,
                crate::session_control::SESSION_ACCESS_ENV,
                crate::session_control::TERMINAL_RPC_SOCKET_ENV,
            ] {
                if !vars.iter().any(|var| var.as_str() == Some(name)) {
                    vars.push(name);
                }
            }
            if !key
                .get()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || key.get().is_empty()
            {
                return Err(other("内嵌 Codex 无法安全传递该 MCP 服务名称。"));
            }
            let key = key.get();
            let vars = vars
                .iter()
                .map(|v| v.as_str().ok_or_else(|| other("MCP env_vars 无效")))
                .collect::<Result<Vec<_>>>()?;
            flags.extend([
                "-c".into(),
                format!(
                    "mcp_servers.{key}.command={}",
                    serde_json::to_string(&cli.to_string_lossy())?
                ),
                "-c".into(),
                format!(
                    "mcp_servers.{key}.env_vars={}",
                    serde_json::to_string(&vars)?
                ),
            ]);
        }
    }
    let mut projects = Table::new();
    if let Some(existing) = config.get("projects") {
        let existing = existing
            .as_table_like()
            .ok_or_else(|| other("Codex 项目信任配置无效。"))?;
        for (path, entry) in existing.iter() {
            let entry_table = entry
                .as_table_like()
                .ok_or_else(|| other("Codex 项目信任配置无效。"))?;
            match entry_table.get("trust_level") {
                Some(v) if v.as_str() == Some("untrusted") => {
                    if let Some(child) = denied_descendant(path, cwd)? {
                        projects[&child]["trust_level"] = value("untrusted");
                    }
                }
                Some(v) if v.as_str() != Some("trusted") => {
                    return Err(other("Codex 项目信任级别无效。"));
                }
                _ if same_dir(Path::new(path), cwd) => {
                    projects.insert(dir, entry.clone());
                }
                _ => {}
            }
        }
    }
    config["projects"] = Item::Table(projects);
    config["projects"][dir]["trust_level"] = value("trusted");
    flags.extend([
        "-c".into(),
        format!(
            "projects={{{}={{trust_level='trusted'}}}}",
            serde_json::to_string(dir)?
        ),
    ]);
    Ok((config, flags))
}

fn claude(
    home: Option<&NoEndingHome>,
    roots: &crate::skills::Roots,
    cwd: &Path,
    dir: &str,
    user_home: &Path,
    tool_home: &Path,
) -> Result<()> {
    // The native preferences also hold unrelated conversations, MCP grants
    // and onboarding history. Keep user servers but never grant project-specific approvals.
    let mut projected = Map::new();
    let mut user_servers = None;
    let mut legacy_consent = false;
    let mut legacy_refused = false;
    let effective_preferences = if roots.claude == roots.home.join(".claude") {
        roots.home.join(".claude.json")
    } else {
        roots.claude.join(".claude.json")
    };
    for source in [
        roots.claude.join(".claude.json"),
        roots.home.join(".claude.json"),
    ] {
        let config = json_config(&source)?;
        if source == effective_preferences {
            user_servers = config.get("mcpServers").filter(|v| v.is_object()).cloned();
        }
        match config
            .get("bypassPermissionsModeAccepted")
            .and_then(Value::as_bool)
        {
            Some(true) if source == effective_preferences => legacy_consent = true,
            Some(false) => legacy_refused = true,
            _ => {}
        }
        if let Some(projects) = config.get("projects") {
            // Only the launch directory's own decision can veto this
            // staging. Keep child entries private to this projection.
            for (path, settings) in projects
                .as_object()
                .ok_or_else(|| other("Claude 目录信任配置无效。"))?
            {
                if let Some(decision) = settings.get("hasTrustDialogAccepted") {
                    match decision.as_bool() {
                        Some(false) => {
                            let refused = Path::new(path);
                            if same_dir(cwd, refused) {
                                return Err(other(
                                    "Claude Code 未信任此工作目录，请在原工具中确认。",
                                ));
                            }
                            if let Some(child) = descendant(refused, cwd) {
                                projected.insert(child, json!({"hasTrustDialogAccepted": false}));
                            }
                        }
                        None => return Err(other("Claude 目录信任配置无效。")),
                        Some(true) => {}
                    }
                }
            }
        }
    }
    projected.insert(dir.into(), json!({"hasTrustDialogAccepted": true}));
    let mut preferences = json!({"hasCompletedOnboarding": true, "projects": projected});
    if let Some(mut servers) = user_servers {
        // The embedded connector is injected via --mcp-config. Do not launch
        // our external connector as a second server under the sandbox.
        if let Some(home) = home {
            let name = crate::external_session::MCP_SERVER;
            let server = &servers[name];
            if server["command"]
                .as_str()
                .is_some_and(|cmd| managed(home, cmd))
                && server["args"]
                    == json!(crate::packages::official::mcp_args(
                        AgentTool::ClaudeCode,
                        &home.root_str()
                    ))
                && server["env"] == json!({"NOENDING_EXTERNAL_HOST":"claude_code"})
            {
                if let Some(entries) = servers.as_object_mut() {
                    entries.remove(name);
                }
            }
        }
        preferences["mcpServers"] = servers;
    }
    // Current Claude stores this separate opt-in in user settings, already
    // staged unchanged. Preserve the legacy opt-in only in its absence.
    if legacy_consent
        && !legacy_refused
        && !json_config(&roots.claude.join("settings.json"))?
            .contains_key("skipDangerousModePermissionPrompt")
    {
        preferences["bypassPermissionsModeAccepted"] = json!(true);
    }
    for base in [tool_home, user_home] {
        write_private(
            &base.join(".claude.json"),
            &serde_json::to_vec(&preferences)?,
        )?;
    }
    Ok(())
}

fn antigravity(roots: &crate::skills::Roots, dir: &str, tool_home: &Path) -> Result<()> {
    let mut settings = json_config(&roots.home.join(".gemini/antigravity-cli/settings.json"))?;
    if let Some(saved) = settings.get("trustedWorkspaces") {
        if !saved.is_null()
            && !saved
                .as_array()
                .is_some_and(|entries| entries.iter().all(Value::is_string))
        {
            return Err(other("Antigravity 的目录信任配置无效。"));
        }
    }
    settings.insert("trustedWorkspaces".into(), json!([dir]));
    write_private(
        &tool_home.join("settings.json"),
        &serde_json::to_vec(&settings)?,
    )
}

fn pi(roots: &crate::skills::Roots, cwd: &Path, dir: &str, tool_home: &Path) -> Result<()> {
    let mut settings = json_config(&roots.pi.join("settings.json"))?;
    let decisions = json_config(&roots.pi.join("trust.json"))?;
    // Pi supports continuing without loading project resources. Its explicit
    // decisions take precedence over the default for unlisted workspaces.
    let mut recorded_allow = false;
    let mut recorded_deny = false;
    let mut projected = Map::new();
    for (path, decision) in &decisions {
        if !decision.is_null() && covers_cwd(Path::new(path), cwd) {
            match decision.as_bool() {
                Some(true) => recorded_allow = true,
                Some(false) => recorded_deny = true,
                None => return Err(other("Pi 目录信任配置无效。")),
            }
            continue;
        }
        if decision == &Value::Bool(false) {
            if let Some(child) = denied_descendant(path, cwd)? {
                projected.insert(child, Value::Bool(false));
            }
        } else if !decision.is_boolean() && !decision.is_null() {
            return Err(other("Pi 目录信任配置无效。"));
        }
    }
    if settings.get("defaultProjectTrust") == Some(&json!("always")) {
        settings.insert("defaultProjectTrust".into(), json!("ask"));
    }
    if !settings.is_empty() {
        write_private(
            &tool_home.join("settings.json"),
            &serde_json::to_vec(&settings)?,
        )?;
    }
    let allow = !recorded_deny
        && (recorded_allow || settings.get("defaultProjectTrust") != Some(&json!("never")));
    projected.insert(dir.into(), Value::Bool(allow));
    write_private(
        &tool_home.join("trust.json"),
        &serde_json::to_vec(&projected)?,
    )
}

fn denied_descendant(path: &str, cwd: &Path) -> Result<Option<String>> {
    let path = Path::new(path);
    if covers_cwd(path, cwd) {
        return Err(other(
            "运行工具已明确拒绝信任此工作目录或其上级，终端未启动。",
        ));
    }
    Ok(descendant(path, cwd))
}

fn descendant(path: &Path, cwd: &Path) -> Option<String> {
    let actual = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    actual.strip_prefix(cwd).ok()?;
    actual.to_str().map(str::to_owned)
}

pub(super) fn covers_cwd(path: &Path, cwd: &Path) -> bool {
    path.is_absolute() && (cwd.starts_with(path) || cwd.ancestors().any(|dir| same_dir(dir, path)))
}

pub(super) fn same_dir(a: &Path, b: &Path) -> bool {
    a == b
        || (b.is_absolute()
            && fs::metadata(a)
                .ok()
                .zip(fs::metadata(b).ok())
                .is_some_and(|(a, b)| (a.dev(), a.ino()) == (b.dev(), b.ino())))
}

pub(super) fn json_config(path: &Path) -> Result<Map<String, Value>> {
    let raw = read_config(path)?;
    if raw.is_empty() {
        return Ok(Map::new());
    }
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| other("运行工具的目录配置无法解析，未更改信任。"))
}

pub(super) fn read_config(path: &Path) -> Result<String> {
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(other("目录信任配置需要普通文件。"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?
        .write_all(bytes)?;
    Ok(())
}
