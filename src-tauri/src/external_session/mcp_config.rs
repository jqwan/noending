use super::{trusted_launch, ExternalHost, MCP_SERVER};
use crate::{
    cli::{CliError, CliResult},
    domain::AgentTool,
    platform::paths,
    workspace::home::NoEndingHome,
};
use serde_json::{json, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn config_path(host: ExternalHost) -> Option<PathBuf> {
    let home = paths::resolve_home()?;
    match host {
        #[cfg(target_os = "macos")]
        ExternalHost::ClaudeCode => {
            // An old ~/.claude/.claude.json does not override ~/.claude.json.
            // Only an explicit CLAUDE_CONFIG_DIR moves user preferences.
            let dir = std::env::var_os(paths::agent_env_override(AgentTool::ClaudeCode))
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or(home);
            Some(dir.join(".claude.json"))
        }
        ExternalHost::QoderCn => Some(home.join(".qoder-cn/settings.json")),
        ExternalHost::Antigravity => Some(home.join(".gemini/config/mcp_config.json")),
        ExternalHost::WorkBuddy => Some(home.join(".workbuddy/mcp.json")),
        _ => None,
    }
}

pub(super) fn prepare_config(
    host: ExternalHost,
    home: &NoEndingHome,
    executable: &Path,
) -> CliResult<()> {
    if host == ExternalHost::Codex {
        return super::trusted_launch::prepare_codex_config(home, executable);
    }
    #[cfg(windows)]
    if host == ExternalHost::QoderWindows {
        return crate::platform::windows_desktop::qoder::prepare_config(home, executable);
    }
    if host == ExternalHost::Dsh {
        return crate::external_session::dsh_desktop::prepare_config(home, executable);
    }
    if host == ExternalHost::ZCode {
        let profile = paths::resolve_agent_data_dir(AgentTool::ZCode)
            .ok_or_else(|| CliError::new("missing_zcode_profile", "找不到 ZCode 用户配置目录"))?;
        return configure_zcode(
            &profile.join("cli/config.json"),
            &home.data_dir.join("zcode-mailbox-plugin"),
            executable,
            &home.root_str(),
        );
    }
    let path = config_path(host)
        .ok_or_else(|| CliError::new("missing_mcp_profile", "找不到桌面应用的 MCP 配置目录"))?;
    update_servers(&path, host, home, executable)
}

pub(super) fn managed_profile(home: &NoEndingHome, host: ExternalHost) -> bool {
    let path = match host {
        ExternalHost::Codex => {
            paths::resolve_agent_data_dir(AgentTool::Codex).map(|root| root.join("config.toml"))
        }
        ExternalHost::Dsh => {
            return crate::external_session::dsh_desktop::runtime_home().is_ok_and(|path| {
                path.join("profiles/desktop/noending-connector.json")
                    .is_file()
            })
        }
        ExternalHost::ZCode => return home.data_dir.join("zcode-mailbox-plugin").is_dir(),
        _ => config_path(host),
    };
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .is_some_and(|text| {
            if host == ExternalHost::Codex {
                text.parse::<toml_edit::Document>().is_ok_and(|config| {
                    config.get("mcp_servers").is_some_and(|servers| {
                        servers.get(MCP_SERVER).is_some()
                            || servers.get(trusted_launch::OLD_CODEX_SERVER).is_some()
                    })
                })
            } else {
                serde_json::from_str::<Value>(&text).is_ok_and(|config| {
                    let servers = &config["mcpServers"];
                    servers.get(MCP_SERVER).is_some() || servers.get(LEGACY_SERVER).is_some()
                })
            }
        })
}

pub(super) fn config_conflict() -> CliError {
    CliError::new(
        "native_desktop_config_conflict",
        "桌面 MCP 配置无法安全合并，请检查 NoEnding 同名连接器或应用用户配置",
    )
}

pub(super) fn managed_server_matches(existing: &Value, expected: &Value) -> bool {
    let mut candidate = existing.clone();
    let Some(command) = candidate.get_mut("command") else {
        return false;
    };
    if !command
        .as_str()
        .is_some_and(trusted_launch::managed_connector_path)
    {
        return false;
    }
    *command = expected["command"].clone();
    candidate == *expected
}

pub(super) fn relocated_server_matches(existing: &Value, expected: &Value) -> bool {
    let (Some(current), Some(cmd), Some(next)) = (
        expected["args"][1].as_str(),
        existing["command"].as_str(),
        expected["command"].as_str(),
    ) else {
        return false;
    };
    crate::workspace::home::relocation::connectors::origins(current)
        .iter()
        .any(|origin| {
            let mut prior = expected.clone();
            prior["args"][1] = json!(origin.root);
            prior["command"] = json!(cmd);
            trusted_launch::relocated_command(origin, cmd, Path::new(next)) && prior == *existing
        })
}

pub(crate) fn update_servers(
    path: &Path,
    host: ExternalHost,
    home: &NoEndingHome,
    executable: &Path,
) -> CliResult<()> {
    if path.is_symlink() {
        return Err(config_conflict());
    }
    let previous = match fs::read_to_string(path) {
        Ok(data) => Some(data),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let mut config: Value = previous
        .as_deref()
        .map_or_else(|| Ok(json!({})), serde_json::from_str)
        .map_err(|_| config_conflict())?;
    let servers = config
        .as_object_mut()
        .ok_or_else(config_conflict)?
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(config_conflict)?;
    let mut expected = json!({
        "command": executable,
        "args": crate::packages::official::mcp_args(host.tool(),&home.root_str()),
        "env": {"NOENDING_EXTERNAL_HOST": host.connector_name()},
    });
    if host == ExternalHost::WorkBuddy {
        expected["type"] = json!("stdio");
    }
    for name in [MCP_SERVER, LEGACY_SERVER] {
        if let Some(existing) = servers.get(name) {
            if existing != &expected
                && !managed_server_matches(existing, &expected)
                && !relocated_server_matches(existing, &expected)
            {
                return Err(config_conflict());
            }
        }
    }
    if servers.remove(LEGACY_SERVER).is_none() && servers.get(MCP_SERVER) == Some(&expected) {
        return Ok(());
    }
    servers.insert(MCP_SERVER.into(), expected);
    fs::create_dir_all(path.parent().ok_or_else(config_conflict)?)?;
    let current = match fs::read_to_string(path) {
        Ok(data) => Some(data),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if current != previous || path.is_symlink() {
        return Err(config_conflict());
    }
    trusted_launch::write_private_atomic(path, &serde_json::to_string_pretty(&config)?)?;
    Ok(())
}

const OLD_PLUGIN_NAME: &str = "noending-session-mailbox";
const LEGACY_SERVER: &str = "noending_session_mailbox";
pub(super) fn configure_zcode(
    path: &Path,
    plugin: &Path,
    executable: &Path,
    home: &str,
) -> CliResult<()> {
    let path = if path.is_symlink() {
        fs::canonicalize(path)?
    } else {
        path.to_owned()
    };
    let before = read_config(&path)?;
    let mut config: Value = before
        .as_deref()
        .map_or_else(|| Ok(json!({})), serde_json::from_str)
        .map_err(|_| config_conflict())?;
    let original = config.clone();
    let connector = json!({
        "type": "stdio", "command": executable,
        "args": crate::packages::official::mcp_args(AgentTool::ZCode,home),
        "env": {"NOENDING_EXTERNAL_HOST": "zcode"}, "isolation": "session",
    });
    // Remove only our exact entry left by the earlier implementation.
    if let Some(servers) = config
        .pointer_mut("/mcp/servers")
        .and_then(Value::as_object_mut)
    {
        if servers.contains_key(MCP_SERVER) {
            return Err(config_conflict());
        }
        if servers.get(LEGACY_SERVER).is_some_and(|existing| {
            managed_server_matches(existing, &connector)
                || relocated_server_matches(existing, &connector)
        }) {
            servers.remove(LEGACY_SERVER);
        }
    }
    let plugins = config
        .as_object_mut()
        .ok_or_else(config_conflict)?
        .entry("plugins")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(config_conflict)?;
    if plugins.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err(CliError::new(
            "zcode_plugins_disabled",
            "ZCode 已关闭插件，请在 ZCode 中启用插件后重试会话授权",
        ));
    }
    let dirs = plugins
        .entry("dirs")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(config_conflict)?;
    // An existing same-Home registration can still contain the old spelling.
    // Verify the generated files at the real location, never via that string.
    let plugin_dir = json!(plugin);
    let legacy = json!(Path::new(home).join("data").join("zcode-mailbox-plugin"));
    if let Some(index) = dirs.iter().position(|item| item == &legacy) {
        let server = installed_plugin(plugin)?;
        if !managed_server_matches(&server, &connector) {
            return Err(config_conflict());
        }
        if !dirs.contains(&plugin_dir) {
            dirs[index] = plugin_dir.clone();
        }
        dirs.retain(|item| item != &legacy);
    }
    for origin in crate::workspace::home::relocation::connectors::origins(home) {
        let Some(previous) = NoEndingHome::new(&origin.root, None) else {
            continue;
        };
        let old = previous.data_dir.join("zcode-mailbox-plugin");
        if !dirs.contains(&json!(old)) {
            continue;
        }
        let server = installed_plugin(&old)?;
        if server["args"][1] != origin.root || !relocated_server_matches(&server, &connector) {
            return Err(config_conflict());
        }
        dirs.retain(|item| *item != json!(old));
    }
    if !dirs.contains(&plugin_dir) {
        dirs.push(plugin_dir);
    }

    update_plugin(plugin, &connector)?;
    if original == config {
        return Ok(());
    }
    fs::create_dir_all(path.parent().ok_or_else(config_conflict)?)?;
    if read_config(&path)? != before {
        return Err(config_conflict());
    }
    trusted_launch::write_private_atomic(&path, &serde_json::to_string_pretty(&config)?)
}

fn plugin_metadata(name: &str) -> Value {
    json!({"name":name, "version":"1.0.0"})
}

fn plugin_server(doc: &Value) -> Option<&Value> {
    let servers = doc.get("mcpServers")?.as_object()?;
    if doc.as_object()?.len() != 1 || servers.len() != 1 {
        return None;
    }
    servers.get(MCP_SERVER).or_else(|| servers.get("mailbox"))
}

// Only replace a complete, generated plugin. Never load two Homes.
fn installed_plugin(plugin: &Path) -> CliResult<Value> {
    let inspect = |rel: &str| -> CliResult<Value> {
        let file = plugin.join(rel);
        if plugin.is_symlink() || file.is_symlink() || plugin.join(".zcode-plugin").is_symlink() {
            return Err(config_conflict());
        }
        serde_json::from_str(&read_config(&file)?.ok_or_else(config_conflict)?)
            .map_err(|_| config_conflict())
    };
    let metadata = inspect(".zcode-plugin/plugin.json")?;
    if ![MCP_SERVER, OLD_PLUGIN_NAME]
        .iter()
        .any(|name| metadata == plugin_metadata(name))
    {
        return Err(config_conflict());
    }
    plugin_server(&inspect(".mcp.json")?)
        .cloned()
        .ok_or_else(config_conflict)
}

// Check the entire plugin before changing either file. A retry after an
// interrupted rename can safely finish the other half.
fn update_plugin(plugin: &Path, connector: &Value) -> CliResult<()> {
    let meta = plugin.join(".zcode-plugin");
    let mut pending = Vec::new();
    for (path, expected) in [
        (
            plugin.join(".mcp.json"),
            json!({"mcpServers":{(MCP_SERVER):connector}}),
        ),
        (meta.join("plugin.json"), plugin_metadata(MCP_SERVER)),
    ] {
        if plugin.is_symlink() || meta.is_symlink() || path.is_symlink() {
            return Err(config_conflict());
        }
        let before = read_config(&path)?;
        if let Some(text) = &before {
            let current: Value = serde_json::from_str(text).map_err(|_| config_conflict())?;
            if current == expected {
                continue;
            }
            let managed = if path.ends_with(".mcp.json") {
                plugin_server(&current).is_some_and(|s| {
                    managed_server_matches(s, connector) || relocated_server_matches(s, connector)
                })
            } else {
                current == plugin_metadata(OLD_PLUGIN_NAME)
            };
            if !managed {
                return Err(config_conflict());
            }
        }
        pending.push((path, before, expected));
    }
    for (path, before, expected) in pending {
        fs::create_dir_all(path.parent().ok_or_else(config_conflict)?)?;
        if plugin.is_symlink()
            || meta.is_symlink()
            || path.is_symlink()
            || read_config(&path)? != before
        {
            return Err(config_conflict());
        }
        trusted_launch::write_private_atomic(&path, &serde_json::to_string_pretty(&expected)?)?;
    }
    Ok(())
}

fn read_config(path: &Path) -> CliResult<Option<String>> {
    match fs::read_to_string(path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merges_the_probe_by_its_own_key_and_refuses_to_replace_an_existing_server() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let home = NoEndingHome::new(root.path().join("home").to_str().unwrap(), None).unwrap();
        let executable = &root
            .path()
            .join(format!("noending{}", std::env::consts::EXE_SUFFIX));
        let previous = json!({"mcpServers": {"user_tool": {"command": "kept"}}, "theme": "dark"});
        fs::write(&path, previous.to_string()).unwrap();
        update_servers(&path, ExternalHost::QoderCn, &home, executable).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        let settings: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(settings["theme"], "dark");
        assert_eq!(
            settings["mcpServers"]["user_tool"],
            previous["mcpServers"]["user_tool"]
        );
        assert_eq!(
            settings["mcpServers"]["noending"]["env"],
            json!({"NOENDING_EXTERNAL_HOST": "qoder_cn"}),
        );
        update_servers(&path, ExternalHost::QoderCn, &home, executable).unwrap();
        assert!(update_servers(&path, ExternalHost::Antigravity, &home, executable).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), after);

        let old = after.replace("\"noending\":", "\"noending_session_mailbox\":");
        let mut collision: Value = serde_json::from_str(&old).unwrap();
        collision["mcpServers"]["noending"] = json!({"command":"user-defined"});
        fs::write(&path, collision.to_string()).unwrap();
        assert!(update_servers(&path, ExternalHost::QoderCn, &home, executable).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), collision.to_string());
        fs::write(&path, old).unwrap();
        let replacement = root
            .path()
            .join(format!("ne{}", std::env::consts::EXE_SUFFIX));
        update_servers(&path, ExternalHost::QoderCn, &home, &replacement).unwrap();
        let migrated: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(migrated["mcpServers"].get(LEGACY_SERVER).is_none());
        assert_eq!(
            migrated["mcpServers"]["noending"]["command"],
            json!(replacement)
        );
        assert_eq!(
            migrated["mcpServers"]["user_tool"],
            previous["mcpServers"]["user_tool"]
        );
    }

    #[test]
    fn zcode_replaces_only_a_verified_same_home_plugin_registration() {
        let root = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(root.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let config = root.path().join("config.json");
        let plugin = home.data_dir.join("zcode-mailbox-plugin");
        let command = format!("ne{}", std::env::consts::EXE_SUFFIX);
        let exe = home.data_dir.join("desktop-connector").join(&command);
        let old = home.root.join("data").join("zcode-mailbox-plugin");
        let legacy = json!({"plugins":{"dirs":[old,"other"]}}).to_string();
        let configure = || configure_zcode(&config, &plugin, &exe, &home.root_str());
        let previous = home
            .root
            .join("data")
            .join("desktop-connector")
            .join(command);
        configure_zcode(&config, &plugin, &previous, &home.root_str()).unwrap();
        fs::write(&config, &legacy).unwrap();
        let server = plugin.join(".mcp.json");
        let original = fs::read(&server).unwrap();
        let mut changed: Value = serde_json::from_slice(&original).unwrap();
        changed["mcpServers"][MCP_SERVER]["args"][1] = json!("another-home");
        fs::write(&server, changed.to_string()).unwrap();
        assert!(configure().is_err());
        assert_eq!(fs::read_to_string(&config).unwrap(), legacy);
        fs::write(&server, &original).unwrap();
        configure().unwrap();
        configure().unwrap();
        let updated: Value = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
        assert_eq!(updated["plugins"]["dirs"], json!([plugin, "other"]));
        let current: Value = serde_json::from_slice(&fs::read(server).unwrap()).unwrap();
        assert_eq!(current["mcpServers"][MCP_SERVER]["command"], json!(exe));
    }

    #[test]
    fn zcode_plugin_append_preserves_existing_configuration() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config.json");
        let plugin = root.path().join("plugin");
        let executable = &root.path().join(if cfg!(windows) {
            "noending.exe"
        } else {
            "noending"
        });
        let home = "/fixture/home";
        let old = json!({
            "mcp": {"servers": {"existing": {"command": "existing-tool"}}},
            "plugins": {"dirs": ["/other-plugin"]},
        });
        fs::write(&config, old.to_string()).unwrap();
        configure_zcode(&config, &plugin, executable, home).unwrap();
        let after = fs::read_to_string(&config).unwrap();
        let parsed: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(parsed["mcp"], old["mcp"]);
        assert_eq!(parsed["plugins"]["dirs"], json!(["/other-plugin", plugin]));
        let managed: Value =
            serde_json::from_slice(&fs::read(plugin.join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(
            managed["mcpServers"]["noending"]["env"],
            json!({"NOENDING_EXTERNAL_HOST": "zcode"})
        );
        configure_zcode(&config, &plugin, executable, home).unwrap();
        assert_eq!(fs::read_to_string(&config).unwrap(), after);
        let meta = plugin.join(".zcode-plugin/plugin.json");
        let server_path = plugin.join(".mcp.json");
        let legacy = json!({"mcpServers":{"mailbox":managed["mcpServers"]["noending"]}});
        fs::write(&server_path, legacy.to_string()).unwrap();
        fs::write(&meta, "{}").unwrap();
        assert!(configure_zcode(&config, &plugin, executable, home).is_err());
        assert_eq!(
            fs::read_to_string(&server_path).unwrap(),
            legacy.to_string()
        );
        fs::write(&meta, plugin_metadata(OLD_PLUGIN_NAME).to_string()).unwrap();
        let replacement = &root
            .path()
            .join(if cfg!(windows) { "ne.exe" } else { "ne" });
        configure_zcode(&config, &plugin, replacement, home).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&meta).unwrap()).unwrap(),
            plugin_metadata("noending")
        );
        let changed: Value =
            serde_json::from_slice(&fs::read(plugin.join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(
            changed["mcpServers"]["noending"]["command"],
            json!(replacement)
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), after);
    }
}
