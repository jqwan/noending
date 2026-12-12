use super::{trusted_launch, ExternalHost};
use crate::{
    cli::{CliError, CliResult},
    workspace::home::NoEndingHome,
};
use serde_json::{json, Value};
use std::{fs, io, path::Path};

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
    let name = "noending_session_mailbox";
    let mut expected = json!({
        "command": executable,
        "args": ["--home", home.root_str(), "mcp", "serve"],
        "env": {"NOENDING_EXTERNAL_HOST": host.connector_name()},
    });
    if host == ExternalHost::WorkBuddy {
        expected["type"] = json!("stdio");
    }
    if let Some(existing) = servers.get(name) {
        if *existing == expected {
            return Ok(());
        }
        if !managed_server_matches(existing, &expected)
            && !relocated_server_matches(existing, &expected)
        {
            return Err(config_conflict());
        }
    }
    servers.insert(name.into(), expected);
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
            settings["mcpServers"]["noending_session_mailbox"]["env"],
            json!({"NOENDING_EXTERNAL_HOST": "qoder_cn"}),
        );
        update_servers(&path, ExternalHost::QoderCn, &home, executable).unwrap();
        assert!(update_servers(&path, ExternalHost::Antigravity, &home, executable).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), after);

        let replacement = root
            .path()
            .join(format!("ne{}", std::env::consts::EXE_SUFFIX));
        update_servers(&path, ExternalHost::QoderCn, &home, &replacement).unwrap();
        let migrated: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            migrated["mcpServers"]["noending_session_mailbox"]["command"],
            json!(replacement)
        );
        assert_eq!(
            migrated["mcpServers"]["user_tool"],
            previous["mcpServers"]["user_tool"]
        );
    }
}
