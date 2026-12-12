use crate::external_session::mcp_config::update_servers;
use crate::{
    cli::{CliError, CliResult},
    domain::AgentTool,
    external_session::ExternalHost,
    platform::paths,
    workspace::home::NoEndingHome,
};
use std::path::{Path, PathBuf};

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
    /// Identity-bearing code that must be covered by the vendor's resource seal.
    pub identity_resources: &'static [&'static str],
}

impl AppSpec {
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
        ExternalHost::Codex => Some(&CODEX),
        ExternalHost::Dsh => Some(&DSH),
    }
}

pub(super) const CODEX_HELPER: ProcessSpec = ProcessSpec {
    executable:"Contents/Frameworks/Codex Framework.framework/Versions/Current/Helpers/Codex (Aperitif).app/Contents/MacOS/Codex (Aperitif)",
    identifier:"com.openai.codex.helper",
};
const CODEX: AppSpec = AppSpec {
    bundle: "/Applications/ChatGPT.app",
    gui: ProcessSpec {
        executable: "Contents/MacOS/ChatGPT",
        identifier: "com.openai.codex",
    },
    team: "2DC432GLL2",
    workers: &[ProcessSpec {
        executable: "Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
        identifier: "codex",
    }],
    uses_pipes: true,
    identity_resources: &["Resources/app.asar"],
};
const DSH_PROCESS: ProcessSpec = ProcessSpec {
    executable: "Contents/MacOS/DeepSeek Harness",
    identifier: "com.deepseek.dsh",
};
const DSH: AppSpec = AppSpec {
    bundle: "/Applications/DeepSeek Harness.app",
    gui: DSH_PROCESS,
    team: "NAN929V4UM",
    workers: &[DSH_PROCESS],
    uses_pipes: false,
    identity_resources: &["Resources/app.asar"],
};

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
    identity_resources: &["Resources/app.asar", "Resources/glm/zcode.cjs"],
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
    identity_resources: &["Resources/app.asar"],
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
    identity_resources: &["Resources/app.asar", "Resources/bin/language_server"],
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
    identity_resources: &[
        "Resources/app.asar",
        "Resources/app.asar.unpacked/cli/dist/codebuddy-lite-wb.mjs",
    ],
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
    if host == ExternalHost::Codex {
        return super::trusted_launch::prepare_codex_config(home, executable);
    }
    if host == ExternalHost::Dsh {
        return crate::external_session::dsh_desktop::prepare_config(home, executable);
    }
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

pub(in crate::external_session) fn managed_profile(
    home: &NoEndingHome,
    host: ExternalHost,
) -> bool {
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
            text.contains(if host == ExternalHost::Codex {
                "noending_mailbox"
            } else {
                "noending_session_mailbox"
            })
        })
}
