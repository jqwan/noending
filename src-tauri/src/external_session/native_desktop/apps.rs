use super::config_conflict;
use crate::{
    cli::{CliError, CliResult},
    domain::AgentTool,
    external_session::{trusted_launch, ExternalHost},
    platform::paths,
    workspace::home::NoEndingHome,
};
use serde_json::{json, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct ProcessSpec {
    pub executable: &'static str,
    pub identifier: &'static str,
}

pub(super) struct AppSpec {
    pub bundle: &'static str,
    pub gui: ProcessSpec,
    pub team: &'static str,
    /// From the immediate MCP parent out toward the GUI.
    pub workers: &'static [ProcessSpec],
    pub uses_pipes: bool,
    pub resource_paths: &'static [&'static str],
    pub reviewed_builds: &'static [&'static [&'static str]],
}

impl AppSpec {
    pub fn is_reviewed(&self, digests: &[String]) -> bool {
        self.reviewed_builds.iter().any(|build| *build == digests)
    }

    pub fn requirement(&self, process: &ProcessSpec) -> String {
        format!(
            "anchor apple generic and identifier \"{}\" and certificate leaf[subject.OU] = \"{}\"",
            process.identifier, self.team
        )
    }
}

pub(super) fn spec(host: ExternalHost) -> Option<&'static AppSpec> {
    match host {
        ExternalHost::ZCode => Some(&ZCODE),
        ExternalHost::QoderCn => Some(&QODER_CN),
        ExternalHost::Antigravity => Some(&ANTIGRAVITY),
        ExternalHost::WorkBuddy => Some(&WORKBUDDY),
        _ => None,
    }
}

const ZCODE_HELPER: ProcessSpec = ProcessSpec {
    executable: "Contents/Frameworks/ZCode Helper.app/Contents/MacOS/ZCode Helper",
    identifier: "dev.zcode.app.helper",
};
const ZCODE: AppSpec = AppSpec {
    bundle: "/Applications/ZCode.app",
    gui: ProcessSpec {
        executable: "Contents/MacOS/ZCode",
        identifier: "dev.zcode.app",
    },
    team: "8A5X4JJ39T",
    workers: &[ZCODE_HELPER, ZCODE_HELPER],
    uses_pipes: false,
    resource_paths: &[
        "Contents/Resources/app.asar",
        "Contents/Resources/glm/zcode.cjs",
    ],
    reviewed_builds: &[
        &[
            "12a2fc939df2fcb4188699772590f5151f1f2b90556bd34ecb6d44cf0d793cc6",
            "d9afd58d694f98a5279bf548cdc7646413c125762e86730605a6071f9e0346d6",
        ],
        &[
            "0768f37ce7b01365d59f2d63e74f849611dffaa1cd050997d438d75dd56bdd1b",
            "cef22d5b7c8fd5dcc068a6638fe1c588b07c65a1e84b75565d5b221569357c9b",
        ],
    ],
};
const QODER_PROCESS: ProcessSpec = ProcessSpec {
    executable: "Contents/MacOS/Qoder CN",
    identifier: "com.qodercn.app",
};
const QODER_CN: AppSpec = AppSpec {
    bundle: "/Applications/Qoder CN.app",
    gui: QODER_PROCESS,
    team: "9DFNGU9AK5",
    workers: &[QODER_PROCESS],
    uses_pipes: false,
    resource_paths: &["Contents/Resources/app.asar"],
    reviewed_builds: &[&["74f39d5ff856b11fe6ffe8a12c5298828b8c5f606f0f45c411b1a4e4f997f0e0"]],
};
const ANTIGRAVITY: AppSpec = AppSpec {
    bundle: "/Applications/Antigravity.app",
    gui: ProcessSpec {
        executable: "Contents/MacOS/Antigravity",
        identifier: "com.google.antigravity",
    },
    team: "EQHXZ8M8AV",
    workers: &[ProcessSpec {
        executable: "Contents/Resources/bin/language_server",
        identifier: "language_server",
    }],
    uses_pipes: true,
    resource_paths: &[
        "Contents/Resources/app.asar",
        "Contents/Resources/bin/language_server",
    ],
    reviewed_builds: &[&[
        "5648860bfb7c4ed5fca02c94a1f5bc3b373efd906c9b91f11eeab5b605610677",
        "7476206a145f1b9f18c5430a629ecec433f56b0f1bf31aee08ceba041bdb7397",
    ]],
};

const WORKBUDDY_PROCESS: ProcessSpec = ProcessSpec {
    executable: "Contents/MacOS/Electron",
    identifier: "com.tencent.workbuddy.mac",
};
const WORKBUDDY: AppSpec = AppSpec {
    bundle: "/Applications/WorkBuddy.app",
    gui: WORKBUDDY_PROCESS,
    team: "FN2V63AD2J",
    workers: &[WORKBUDDY_PROCESS],
    uses_pipes: false,
    resource_paths: &[
        "Contents/Resources/app.asar",
        "Contents/Resources/app.asar.unpacked/cli/dist/codebuddy-lite-wb.mjs",
    ],
    reviewed_builds: &[&[
        "62ba59abc9eb4a88b4fdd278fc01aadbd261c9f1ddcdb8fca5412dedd8181f14",
        "c915193829c31c5ffeb55b5f6784d3e74398c7ae66c8733ba0ab8883631c0c04",
    ]],
};

fn config_path(host: ExternalHost) -> Option<PathBuf> {
    let home = paths::resolve_home()?;
    match host {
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
    if host == ExternalHost::ZCode {
        let profile = paths::resolve_agent_data_dir(AgentTool::ZCode)
            .ok_or_else(|| CliError::new("missing_zcode_profile", "找不到 ZCode 用户配置目录"))?;
        return super::configure(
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

fn update_servers(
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
        return if *existing == expected {
            Ok(())
        } else {
            Err(config_conflict())
        };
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
    fn accepted_zcode_resource_hashes_must_come_from_the_same_release() {
        let [old, new] = ZCODE.reviewed_builds else {
            panic!("expected two reviewed builds")
        };
        for pair in [*old, *new] {
            assert!(ZCODE.is_reviewed(
                &pair
                    .iter()
                    .map(|digest| digest.to_string())
                    .collect::<Vec<_>>()
            ));
        }
        assert!(!ZCODE.is_reviewed(&[old[0].into(), new[1].into()]));
        assert!(!ZCODE.is_reviewed(&[new[0].into(), old[1].into()]));
    }

    #[test]
    fn merges_the_probe_by_its_own_key_and_refuses_to_replace_an_existing_server() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let home = NoEndingHome::new(root.path().join("home").to_str().unwrap(), None).unwrap();
        let executable = Path::new("/test/noending");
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
        assert_eq!(fs::read_to_string(path).unwrap(), after);
    }
}
