use crate::external_session::ExternalHost;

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
        ExternalHost::ClaudeCode => None,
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
