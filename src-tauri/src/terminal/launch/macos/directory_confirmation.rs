use super::workspace_trust::{covers_cwd, json_config, read_config, same_dir};
use super::*;
use crate::{skills::Roots, terminal::directory_confirmation::Decision};
use serde_json::Value;

// Only an explicit decision for the same directory may be shared. A parent's
// positive entry is never grounds for approving a different tool.
pub(in crate::terminal) fn native(agent: AgentTool, roots: &Roots, cwd: &Path) -> Result<Decision> {
    use Decision::*;
    let mut exact = false;
    // A positive entry older than the directory may refer to its previous
    // occupant. Never transfer it, even when the path text still matches.
    let created = cwd.metadata()?.created()?;
    let current = |file: &Path| {
        file.symlink_metadata().is_ok_and(|meta| {
            meta.is_file() && meta.modified().is_ok_and(|modified| modified >= created)
        })
    };
    match agent {
        AgentTool::Codex => {
            let doc = read_config(&roots.codex.join("config.toml"))?
                .parse::<toml_edit::Document>()
                .map_err(|_| other("Codex 目录配置无法解析。"))?;
            if let Some(entries) = doc.get("projects") {
                for (path, item) in entries
                    .as_table_like()
                    .ok_or_else(|| other("Codex 项目信任配置无效。"))?
                    .iter()
                {
                    if !covers_cwd(Path::new(path), cwd) {
                        continue;
                    }
                    match item.get("trust_level").and_then(toml_edit::Item::as_str) {
                        Some("untrusted") => return Ok(Refused),
                        Some("trusted") => {
                            exact |=
                                Path::new(path) == cwd && current(&roots.codex.join("config.toml"))
                        }
                        None if item.get("trust_level").is_none() => (),
                        _ => return Err(other("Codex 项目信任配置无效。")),
                    }
                }
            }
        }
        AgentTool::ClaudeCode => {
            let primary = if roots.claude == roots.home.join(".claude") {
                roots.home.join(".claude.json")
            } else {
                roots.claude.join(".claude.json")
            };
            for source in [
                roots.claude.join(".claude.json"),
                roots.home.join(".claude.json"),
            ] {
                let config = json_config(&source)?;
                if let Some(entries) = config.get("projects") {
                    let entries = entries
                        .as_object()
                        .ok_or_else(|| other("Claude 目录配置无效。"))?;
                    // Claude records dialog state per project. A false entry
                    // for $HOME is not a recursive denial of every project.
                    for (raw, v) in entries {
                        let path = Path::new(raw);
                        if !path.is_absolute() || !same_dir(cwd, path) {
                            continue;
                        }
                        match v.get("hasTrustDialogAccepted") {
                            Some(Value::Bool(false)) => return Ok(Refused),
                            Some(Value::Bool(true)) => {
                                exact |= source == primary && path == cwd && current(&source)
                            }
                            None => (),
                            _ => return Err(other("Claude 目录信任配置无效。")),
                        }
                    }
                }
            }
        }
        AgentTool::Antigravity => {
            let config = json_config(&roots.home.join(".gemini/antigravity-cli/settings.json"))?;
            if let Some(values) = config.get("trustedWorkspaces").filter(|v| !v.is_null()) {
                for path in values
                    .as_array()
                    .ok_or_else(|| other("Antigravity 目录配置无效。"))?
                {
                    let path = path
                        .as_str()
                        .ok_or_else(|| other("Antigravity 目录配置无效。"))?;
                    exact |= Path::new(path) == cwd
                        && current(&roots.home.join(".gemini/antigravity-cli/settings.json"));
                }
            }
        }
        AgentTool::Pi => {
            for (path, value) in json_config(&roots.pi.join("trust.json"))? {
                let path = Path::new(&path);
                if value.is_null() || !covers_cwd(path, cwd) {
                    continue;
                }
                if !value
                    .as_bool()
                    .ok_or_else(|| other("Pi 目录信任配置无效。"))?
                {
                    return Ok(Refused);
                }
                exact |= path == cwd && current(&roots.pi.join("trust.json"));
            }
            if !exact
                && json_config(&roots.pi.join("settings.json"))?
                    .get("defaultProjectTrust")
                    .and_then(Value::as_str)
                    == Some("never")
            {
                return Ok(Refused);
            }
        }
        _ => return Err(other("此运行工具不支持内嵌终端。")),
    }
    Ok(if exact { Approved } else { Ask })
}
