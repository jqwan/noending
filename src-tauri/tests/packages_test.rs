//! Plugin package discovery contracts, isolated from the user's real AgentTool
//! homes. Native registry files are the only install evidence; the tests fix
//! their shapes so silent upstream format changes fail here first.
use noending_lib::{
    packages::{self, Capabilities, Origin},
    skills::Roots,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Fixture {
    root: PathBuf,
    roots: Roots,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("noending-packages-{}", uuid::Uuid::new_v4()));
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        Self {
            roots: Roots {
                codex: home.join(".codex"),
                claude: home.join(".claude"),
                pi: home.join(".pi/agent"),
                dsh: home.join(".dsh"),
                home,
            },
            root,
        }
    }

    fn discover(&self) -> packages::PackageInventory {
        packages::discover(&self.roots)
    }

    fn write(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn agent_key(agent: &str) -> String {
    match agent {
        "claude_code" => "claudecode".into(),
        other => other.into(),
    }
}

fn entry<'a>(
    inventory: &'a packages::PackageInventory,
    agent: &str,
    name: &str,
) -> &'a packages::PackageEntry {
    inventory
        .packages
        .iter()
        .find(|entry| {
            entry
                .agent
                .as_ref()
                .map(|value| format!("{value:?}").to_lowercase() == agent_key(agent))
                .unwrap_or(false)
                && entry.name == name
        })
        .unwrap_or_else(|| panic!("package {agent}/{name} not found"))
}

#[test]
fn codex_reads_the_config_registry_and_resolves_single_version_roots() {
    let f = Fixture::new();
    let cache_version = f.dir("home/.codex/plugins/cache/openai-curated/review/1.0.0");
    f.write(
        "home/.codex/config.toml",
        "[plugins.\"review@openai-curated\"]\nenabled = true\n\n[plugins.\"chrome@openai-bundled\"]\nenabled = false\n\n[plugins.\"no-flag@openai-curated\"]\n",
    );
    let inventory = f.discover();
    let review = entry(&inventory, "codex", "review");
    assert_eq!(review.origin, Origin::Market);
    assert_eq!(review.marketplace.as_deref(), Some("openai-curated"));
    assert_eq!(review.scopes.len(), 1);
    assert_eq!(review.scopes[0].state, packages::ToggleState::Enabled);
    assert_eq!(
        review.install_path.as_deref().map(Path::new),
        Some(cache_version.as_path())
    );
    assert!(review.capabilities.uninstall);
    assert!(review.capabilities.toggle);

    let chrome = entry(&inventory, "codex", "chrome");
    assert_eq!(chrome.origin, Origin::Bundled);
    assert_eq!(chrome.scopes[0].state, packages::ToggleState::Disabled);
    // Bundled plugins can be toggled natively but not removed...
    assert!(!chrome.capabilities.uninstall && chrome.capabilities.toggle);
    // ...and the toggle actually works: bundled markets are ordinary
    // config.toml entries, writing `enabled` is the AgentTool's own switch.
    noending_lib::packages::set_enabled(&inventory, &chrome.id, &chrome.revision, true).unwrap();
    let raw = fs::read_to_string(f.root.join("home/.codex/config.toml")).unwrap();
    let doc = raw.parse::<toml_edit::Document>().unwrap();
    assert_eq!(
        doc["plugins"]["chrome@openai-bundled"]["enabled"].as_bool(),
        Some(true)
    );
    // Re-discovery reports the re-enabled state.
    assert_eq!(
        entry(&f.discover(), "codex", "chrome").scopes[0].state,
        packages::ToggleState::Enabled
    );

    let unset = entry(&inventory, "codex", "no-flag");
    assert_eq!(unset.scopes[0].state, packages::ToggleState::Unset);
    f.dir("home/.codex/plugins/cache/openai-curated/review/2.0.0");
    assert_eq!(entry(&f.discover(), "codex", "review").install_path, None);
}

#[test]
fn claude_registry_is_the_install_evidence_and_settings_hold_the_toggle() {
    let f = Fixture::new();
    f.dir("home/.claude/plugins/cache/claude-plugins-official/superpowers/5.1.0");
    // A cache directory without a registry entry must not count as installed.
    f.dir("home/.claude/plugins/cache/claude-plugins-official/ghost/1.0.0");
    f.write(
        "home/.claude/plugins/installed_plugins.json",
        r#"{"version": 2, "plugins": {
            "superpowers@claude-plugins-official": [
                {"scope": "user", "installPath": "CLAUDE_INSTALL", "version": "5.1.0",
                 "installedAt": "2026-05-31T14:58:21.246Z", "lastUpdated": "2026-06-01T10:00:00.000Z"},
                {"scope": "local", "projectPath": "/tmp/team-repo", "installPath": "CLAUDE_LOCAL", "version": "5.1.0"}
            ],
            "quiet@claude-plugins-official": [{"scope": "user", "installPath": "P", "version": "1.0"}]
        }}"#,
    );
    f.write(
        "home/.claude/settings.json",
        r#"{"enabledPlugins": {"superpowers@claude-plugins-official": true}}"#,
    );
    let inventory = f.discover();
    let user = inventory
        .packages
        .iter()
        .find(|entry| entry.name == "superpowers" && entry.scopes[0].scope == packages::Scope::User)
        .expect("user-scope entry");
    assert_eq!(user.marketplace.as_deref(), Some("claude-plugins-official"));
    assert_eq!(user.version, "5.1.0");
    assert_eq!(user.install_path.as_deref(), Some("CLAUDE_INSTALL"));
    assert_eq!(user.scopes[0].state, packages::ToggleState::Enabled);
    assert!(user.capabilities.toggle);
    assert_eq!(
        entry(&inventory, "claude_code", "quiet").scopes[0].state,
        packages::ToggleState::Unset
    );

    // Project/local installs stay AgentTool-managed and are not discovered.
    assert!(inventory
        .packages
        .iter()
        .all(|entry| entry.scopes[0].scope == packages::Scope::User));
    assert!(inventory.packages.iter().all(|entry| entry.name != "ghost"));
}

#[test]
fn pi_packages_split_remote_and_local_sources_without_toggles() {
    let f = Fixture::new();
    // Relative sources resolve against the settings directory.
    let local = f.dir("home/.pi/agent/local-toolkit");
    f.write(
        "home/.pi/agent/settings.json",
        r#"{"packages": ["npm:team-tools", "./local-toolkit"]}"#,
    );
    let inventory = f.discover();
    let npm = entry(&inventory, "pi", "npm:team-tools");
    assert_eq!(npm.origin, Origin::Market);
    assert!(!npm.capabilities.toggle, "Pi has no native package toggle");
    assert_eq!(npm.scopes[0].state, packages::ToggleState::Enabled);
    let relative = entry(&inventory, "pi", "./local-toolkit");
    assert_eq!(relative.origin, Origin::Local);
    assert_eq!(
        relative.install_path.as_deref().map(Path::new),
        Some(local.as_path())
    );
}

#[test]
fn antigravity_installed_from_records_the_marketplace_origin() {
    let f = Fixture::new();
    f.dir("home/.gemini/antigravity-cli/plugins/review");
    f.write(
        "home/.gemini/antigravity-cli/plugins/review/plugin.json",
        r#"{"name": "review"}"#,
    );
    f.write(
        "home/.gemini/config/config.json",
        r#"{"plugins": {"review": {"enabled": true, "installedFrom": {"id": "antigravity-plugins-official/plugin/review", "marketplace": "antigravity-plugins-official", "version": "1.0.6"}}}}"#,
    );
    let inventory = f.discover();
    let review = entry(&inventory, "antigravity", "review");
    assert_eq!(review.origin, Origin::Market);
    assert_eq!(
        review.marketplace.as_deref(),
        Some("antigravity-plugins-official")
    );
    // The manifest carries no version; the registry fallback supplies it.
    assert_eq!(review.version, "1.0.6");

    // Without installedFrom the install stays a local-directory origin.
    f.dir("home/.gemini/antigravity-cli/plugins/local-tool");
    f.write(
        "home/.gemini/antigravity-cli/plugins/local-tool/plugin.json",
        r#"{"name": "local-tool"}"#,
    );
    let inventory = f.discover();
    assert_eq!(
        entry(&inventory, "antigravity", "local-tool").origin,
        Origin::Local
    );
}

#[test]
fn antigravity_reads_plugin_dirs_and_marks_noending_managed_readonly() {
    let f = Fixture::new();
    f.dir("home/.gemini/antigravity-cli/plugins/review-plugin");
    f.write(
        "home/.gemini/antigravity-cli/plugins/review-plugin/plugin.json",
        r#"{"name": "review-plugin", "version": "0.3.0", "description": "Review helpers"}"#,
    );
    f.dir("home/.gemini/antigravity-cli/plugins/noending-terminal-identity");
    f.write(
        "home/.gemini/antigravity-cli/plugins/noending-terminal-identity/plugin.json",
        r#"{"name": "noending-terminal-identity"}"#,
    );
    f.write(
        "home/.gemini/config/config.json",
        r#"{"plugins": {"review-plugin": {"enabled": true}}}"#,
    );
    let inventory = f.discover();
    let review = entry(&inventory, "antigravity", "review-plugin");
    assert_eq!(review.version, "0.3.0");
    assert_eq!(review.description, "Review helpers");
    assert_eq!(review.scopes[0].state, packages::ToggleState::Enabled);
    assert!(review.capabilities.uninstall);
    let managed = entry(&inventory, "antigravity", "noending-terminal-identity");
    assert_eq!(managed.origin, Origin::NoEndingManaged);
    assert!(
        noending_lib::packages::set_enabled(&inventory, &managed.id, &managed.revision, true)
            .is_err()
    );
    assert_eq!(
        managed.capabilities,
        Capabilities {
            uninstall: false,
            toggle: false
        }
    );
    // The built-in ships enabled and never writes the switch: an absent key
    // IS the default-on state. Only an explicit false reads as disabled.
    assert_eq!(managed.scopes[0].state, packages::ToggleState::Enabled);
    f.dir("home/.gemini/antigravity-cli/plugins/noending-disabled-experiment");
    f.write(
        "home/.gemini/antigravity-cli/plugins/noending-disabled-experiment/plugin.json",
        r#"{"name": "noending-disabled-experiment"}"#,
    );
    f.write(
        "home/.gemini/config/config.json",
        r#"{"plugins": {"noending-disabled-experiment": {"enabled": false}}}"#,
    );
    let inventory = f.discover();
    assert_eq!(
        entry(&inventory, "antigravity", "noending-disabled-experiment").scopes[0].state,
        packages::ToggleState::Disabled
    );
}

#[test]
fn workbuddy_discovery_is_readonly_and_marks_builtin_market() {
    let f = Fixture::new();
    f.write(
        "home/.workbuddy/plugins/installed_plugins.json",
        r#"{"version": 2, "plugins": {
            "find-skills@codebuddy-plugins-official": [{"scope": "user", "installPath": "WB1", "version": "1.0.0"}],
            "welcomemode-code@workbuddy-builtin": [{"scope": "user", "installPath": "WB2", "version": "2.0.0"}]}}"#,
    );
    f.write(
        "home/.workbuddy/plugins/configured-plugins.json",
        r#"{"version": 1, "builtInMarketPlugins": [{"name": "welcomemode-code", "marketplaceName": "workbuddy-builtin", "scope": "user"}]}"#,
    );
    let inventory = f.discover();
    let find_skills = entry(&inventory, "workbuddy", "find-skills");
    assert_eq!(find_skills.origin, Origin::Market);
    // No enablement evidence in this registry: the AgentTool owns the state.
    assert_eq!(find_skills.scopes[0].state, packages::ToggleState::Unknown);
    assert_eq!(
        find_skills.capabilities,
        Capabilities {
            uninstall: false,
            toggle: false
        }
    );
    let builtin = entry(&inventory, "workbuddy", "welcomemode-code");
    assert_eq!(builtin.origin, Origin::Bundled);
}

#[test]
fn detail_scans_only_recognized_resources_and_handles_a_missing_install_directory() {
    let f = Fixture::new();
    let base = "home/.claude/plugins/cache/m/示例 插件/1.0.0";
    let root = f.dir(base);
    f.write(
        &format!("{base}/.claude-plugin/plugin.json"),
        r#"{"name":"review","skills":["skills/pr-check","extras/notes","../outside","missing"]}"#,
    );
    for file in [
        "skills/pr-check/SKILL.md",
        "skills/scan-only/SKILL.md",
        "skills/nested/child/SKILL.md",
        "extras/notes/SKILL.md",
        ".mcp.json",
        "mcp.json",
        "mcp_config.json",
        "extras/.mcp.json",
    ] {
        f.write(&format!("{base}/{file}"), "{}");
    }
    f.write(
        "home/.claude/plugins/cache/m/示例 插件/outside/SKILL.md",
        "outside",
    );
    f.write(
        "home/.claude/plugins/installed_plugins.json",
        &serde_json::json!({
            "version": 2,
            "plugins": {"review@m": [{"scope":"user","installPath":root,"version":"1.0.0"}]}
        })
        .to_string(),
    );
    let read = || {
        let inventory = f.discover();
        let package = entry(&inventory, "claude_code", "review");
        packages::detail(&inventory, &package.id).unwrap().unwrap()
    };
    let detail = read();
    assert_eq!(detail.root.as_deref().map(Path::new), Some(root.as_path()));
    assert_eq!(detail.contents.skills, ["notes", "pr-check", "scan-only"]);
    assert_eq!(
        detail.contents.mcp_files,
        [".mcp.json", "mcp.json", "mcp_config.json"]
    );

    fs::rename(&root, root.with_file_name("moved")).unwrap();
    let missing = read();
    assert!(missing.root.is_none());
    assert!(missing.contents.skills.is_empty());
    assert!(missing.contents.mcp_files.is_empty());
}

#[test]
fn cli_args_pin_the_native_commands_per_agent() {
    use noending_lib::domain::AgentTool;
    use noending_lib::packages::{cli_args, PackageAction};
    let install = |agent, target| cli_args(agent, PackageAction::Install, target);
    let uninstall = |agent, target| cli_args(agent, PackageAction::Uninstall, target);
    // Install args exist only for local-directory agents; NoEnding never
    // triggers a marketplace download through Codex/Claude selectors.
    assert!(install(AgentTool::Codex, "review@openai-curated").is_err());
    assert!(install(AgentTool::ClaudeCode, "review@claude-plugins-official").is_err());
    assert_eq!(
        install(AgentTool::Pi, "./local-toolkit").unwrap(),
        ["install", "./local-toolkit"]
    );
    assert_eq!(
        install(AgentTool::Antigravity, "./toolkit").unwrap(),
        ["plugin", "install", "./toolkit"]
    );
    assert_eq!(
        uninstall(AgentTool::Codex, "review@openai-curated").unwrap(),
        ["plugin", "remove", "review@openai-curated", "--json"]
    );
    assert_eq!(
        uninstall(AgentTool::ClaudeCode, "review@claude-plugins-official").unwrap(),
        [
            "plugin",
            "uninstall",
            "review@claude-plugins-official",
            "--scope",
            "user"
        ]
    );
    assert!(cli_args(AgentTool::WorkBuddy, PackageAction::Install, "x").is_err());
    assert!(install(AgentTool::Pi, "-rm-rf").is_err());
    assert!(install(AgentTool::Pi, "").is_err());
    assert!(install(AgentTool::Pi, "a\nb").is_err());
}

#[test]
fn toggle_writes_the_native_flag_and_preserves_unrelated_config() {
    let f = Fixture::new();
    f.write(
        "home/.codex/config.toml",
        "# user comment\nmodel = \"gpt-5\"\n[plugins.\"review@openai-curated\"]\nenabled = true\n\n[mcp_servers.x]\ncommand = \"run\"\n",
    );
    let inventory = f.discover();
    let review = entry(&inventory, "codex", "review");
    noending_lib::packages::set_enabled(&inventory, &review.id, &review.revision, false).unwrap();
    let raw = fs::read_to_string(f.root.join("home/.codex/config.toml")).unwrap();
    assert!(raw.contains("# user comment"));
    assert!(raw.contains("model = \"gpt-5\""));
    assert!(raw.contains("[mcp_servers.x]"));
    let doc = raw.parse::<toml_edit::Document>().unwrap();
    assert_eq!(
        doc["plugins"]["review@openai-curated"]["enabled"].as_bool(),
        Some(false)
    );

    // Stale revision is rejected instead of overwriting external edits.
    assert!(noending_lib::packages::set_enabled(&inventory, &review.id, "stale", true).is_err());

    // Re-discovery reports the disabled state.
    let inventory = f.discover();
    assert_eq!(
        entry(&inventory, "codex", "review").scopes[0].state,
        packages::ToggleState::Disabled
    );
}

#[test]
fn claude_and_antigravity_toggles_map_to_native_cli_commands() {
    use noending_lib::domain::AgentTool;
    use noending_lib::packages::{cli_args, PackageAction};
    // Claude and Antigravity enable/disable ride the Agents' own CLI
    // commands; NoEnding never hand-writes their settings files. Args are
    // pinned here as a pure contract — running set_enabled in a test would
    // launch the real binary (see the "mixed" pollution incident).
    assert_eq!(
        cli_args(AgentTool::ClaudeCode, PackageAction::Enable, "review@m").unwrap(),
        ["plugin", "enable", "review@m", "--json"]
    );
    assert_eq!(
        cli_args(AgentTool::ClaudeCode, PackageAction::Disable, "review@m").unwrap(),
        ["plugin", "disable", "review@m", "--json"]
    );
    // agy keys enable/disable on the bare plugin name (its own list output).
    assert_eq!(
        cli_args(AgentTool::Antigravity, PackageAction::Enable, "review").unwrap(),
        ["plugin", "enable", "review"]
    );
    assert_eq!(
        cli_args(AgentTool::Antigravity, PackageAction::Disable, "review").unwrap(),
        ["plugin", "disable", "review"]
    );
    // Codex has no native toggle subcommand; the mapping refuses instead of
    // silently writing files behind a fake command.
    assert!(cli_args(AgentTool::Codex, PackageAction::Enable, "x@m").is_err());
    assert!(cli_args(AgentTool::Pi, PackageAction::Enable, "x").is_err());
}

#[test]
fn import_preview_lists_one_option_per_installable_manifest() {
    let f = Fixture::new();
    let source = f.dir("external/toolkit");
    f.write(
        "external/toolkit/plugin.json",
        r#"{"name": "toolkit", "description": "Preview me"}"#,
    );
    let preview = packages::preview_import(source.to_str().unwrap()).unwrap();
    assert_eq!(preview.options.len(), 1);
    let option = &preview.options[0];
    assert_eq!(option.name, "toolkit");
    assert_eq!(option.description, "Preview me");
    assert_eq!(option.manifest, "plugin.json");
    assert_eq!(option.agent, noending_lib::domain::AgentTool::Antigravity);

    // package.json at the root is a Pi package.
    let pi_dir = f.dir("external/pi-tool");
    f.write("external/pi-tool/package.json", r#"{"name": "pi-tool"}"#);
    f.dir("external/pi-tool/skills/greet");
    assert_eq!(
        packages::preview_import(pi_dir.to_str().unwrap())
            .unwrap()
            .options[0]
            .agent,
        noending_lib::domain::AgentTool::Pi
    );

    // Recognized formats NoEnding cannot install from a directory are named
    // in the rejection instead of a generic miss.
    let claude = f.dir("external/claude-tool");
    f.write(
        "external/claude-tool/.claude-plugin/plugin.json",
        r#"{"name": "claude-tool"}"#,
    );
    let message = format!(
        "{}",
        packages::preview_import(claude.to_str().unwrap()).unwrap_err()
    );
    assert!(message.contains("Claude"), "{message}");
    let codex = f.dir("external/codex-tool");
    f.write(
        "external/codex-tool/.codex-plugin/plugin.json",
        r#"{"name": "codex-tool"}"#,
    );
    assert!(packages::preview_import(codex.to_str().unwrap()).is_err());

    // A dual-format directory lists BOTH targets; the dialog offers them as
    // multi-select and each manifest carries its own metadata.
    let mixed = f.dir("external/mixed-tool");
    f.write("external/mixed-tool/plugin.json", r#"{"name": "a-plugin"}"#);
    f.write(
        "external/mixed-tool/package.json",
        r#"{"name": "a-package"}"#,
    );
    f.dir("external/mixed-tool/extensions");
    let preview = packages::preview_import(mixed.to_str().unwrap()).unwrap();
    let by_manifest: std::collections::BTreeMap<&str, &packages::ImportOption> = preview
        .options
        .iter()
        .map(|option| (option.manifest.as_str(), option))
        .collect();
    assert_eq!(by_manifest.len(), 2);
    assert_eq!(
        by_manifest["plugin.json"].agent,
        noending_lib::domain::AgentTool::Antigravity
    );
    assert_eq!(by_manifest["plugin.json"].name, "a-plugin");
    assert_eq!(
        by_manifest["package.json"].agent,
        noending_lib::domain::AgentTool::Pi
    );
    assert_eq!(by_manifest["package.json"].name, "a-package");

    // An unsupported manifest next to an installable one is inert: only the
    // installable format is offered, with its own metadata.
    let npm_of_claude = f.dir("external/npm-of-claude");
    f.write(
        "external/npm-of-claude/.claude-plugin/plugin.json",
        r#"{"name": "claude-side"}"#,
    );
    f.write(
        "external/npm-of-claude/package.json",
        r#"{"name": "pi-side"}"#,
    );
    f.dir("external/npm-of-claude/skills");
    let preview = packages::preview_import(npm_of_claude.to_str().unwrap()).unwrap();
    assert_eq!(preview.options.len(), 1);
    assert_eq!(
        preview.options[0].agent,
        noending_lib::domain::AgentTool::Pi
    );
    assert_eq!(preview.options[0].manifest, "package.json");
    assert_eq!(preview.options[0].name, "pi-side");

    // A manifest nested deeper than the known formats is not a package.
    let nested = f.dir("external/nested");
    f.write("external/nested/inner/plugin.json", r#"{"name": "nested"}"#);
    assert!(packages::preview_import(nested.to_str().unwrap()).is_err());

    assert!(packages::preview_import("/nonexistent/path").is_err());
    let empty = f.dir("external/not-a-package");
    assert!(packages::preview_import(empty.to_str().unwrap()).is_err());
}

#[test]
fn package_json_options_require_real_pi_or_dsh_evidence() {
    let f = Fixture::new();
    // Pi evidence = the `pi` key or a conventional resource directory.
    let plain = f.dir("external/pi-only");
    f.write("external/pi-only/package.json", r#"{"name": "pi-only"}"#);
    f.dir("external/pi-only/skills/greet");
    let preview = packages::preview_import(plain.to_str().unwrap()).unwrap();
    assert_eq!(preview.options.len(), 1);
    assert_eq!(
        preview.options[0].agent,
        noending_lib::domain::AgentTool::Pi
    );

    // The official DSH marker (dsh-app-boot: dsh.bundle) WITHOUT Pi
    // resources yields the DSH option alone — installing a bundle into Pi
    // would only create an empty entry.
    let bundle = f.dir("external/dsh-bundle");
    f.write(
        "external/dsh-bundle/package.json",
        r#"{"name": "dsh-bundle", "dsh": {"bundle": {"patch": "./cordis.patch.yml"}}}"#,
    );
    let preview = packages::preview_import(bundle.to_str().unwrap()).unwrap();
    assert_eq!(preview.options.len(), 1);
    assert_eq!(
        preview.options[0].agent,
        noending_lib::domain::AgentTool::Dsh
    );

    // A genuinely dual-purpose package offers both.
    f.dir("external/dsh-bundle/skills");
    let preview = packages::preview_import(bundle.to_str().unwrap()).unwrap();
    let agents: Vec<noending_lib::domain::AgentTool> =
        preview.options.iter().map(|o| o.agent).collect();
    assert!(agents.contains(&noending_lib::domain::AgentTool::Pi));
    assert!(agents.contains(&noending_lib::domain::AgentTool::Dsh));

    // A dsh key that is NOT a bundle marker (profile tooling) does not
    // count; a package.json with neither evidence is not installable.
    let fake = f.dir("external/fake-dsh");
    f.write(
        "external/fake-dsh/package.json",
        r#"{"name": "fake", "dsh": {"profile": {}}}"#,
    );
    f.dir("external/fake-dsh/skills");
    let preview = packages::preview_import(fake.to_str().unwrap()).unwrap();
    assert!(preview
        .options
        .iter()
        .all(|o| o.agent != noending_lib::domain::AgentTool::Dsh));
    let bare = f.dir("external/bare-npm");
    f.write("external/bare-npm/package.json", r#"{"name": "bare"}"#);
    let message = format!(
        "{}",
        packages::preview_import(bare.to_str().unwrap()).unwrap_err()
    );
    assert!(message.contains("Pi 资源"), "{message}");
    assert!(message.contains("dsh.bundle"), "{message}");
}

#[test]
fn dsh_install_and_uninstall_pin_the_desktop_plugin_command() {
    use noending_lib::domain::AgentTool;
    use noending_lib::packages::{cli_args, PackageAction};

    assert_eq!(
        cli_args(AgentTool::Dsh, PackageAction::Install, "/external/bundle").unwrap(),
        [
            "plugin",
            "--profile",
            "desktop",
            "add",
            "link:/external/bundle"
        ]
    );
    assert_eq!(
        cli_args(
            AgentTool::Dsh,
            PackageAction::Uninstall,
            "@deepseek-ai/dsh-base"
        )
        .unwrap(),
        [
            "plugin",
            "--profile",
            "desktop",
            "remove",
            "@deepseek-ai/dsh-base"
        ]
    );
    // Reject a Pi-only source before running any command. The isolated
    // CLI test below covers the full DSH lifecycle.
    let f = Fixture::new();
    let plain = f.dir("external/pi-only");
    f.write("external/pi-only/package.json", r#"{"name": "pi-only"}"#);
    assert!(packages::install_local(plain.to_str().unwrap(), &[AgentTool::Dsh]).is_err());
}

#[test]
fn import_preview_enumerates_local_marketplace_plugins() {
    let f = Fixture::new();
    let market = f.dir("external/my-claude-market");
    f.write(
        "external/my-claude-market/.claude-plugin/marketplace.json",
        r#"{"name": "my-claude-market", "description": "Local collection",
            "plugins": [
                {"name": "review", "description": "Review helpers"},
                {"name": "docs", "description": "Doc tools"}
            ]}"#,
    );
    let preview = packages::preview_import(market.to_str().unwrap()).unwrap();
    assert!(matches!(preview.kind, packages::ImportKind::Marketplace));
    assert_eq!(preview.options.len(), 1);
    let option = &preview.options[0];
    assert_eq!(option.agent, noending_lib::domain::AgentTool::ClaudeCode);
    assert_eq!(option.name, "my-claude-market");
    assert_eq!(
        Path::new(&option.manifest),
        Path::new(".claude-plugin/marketplace.json")
    );
    let names: Vec<&str> = option.plugins.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["review", "docs"]);
    assert_eq!(option.plugins[0].description, "Review helpers");

    // A codex marketplace lives at .agents/plugins/marketplace.json; a
    // directory carrying both formats offers both Agents.
    let dual = f.dir("external/dual-market");
    f.write(
        "external/dual-market/.claude-plugin/marketplace.json",
        r#"{"name": "dual-market", "plugins": [{"name": "a"}]}"#,
    );
    f.write(
        "external/dual-market/.agents/plugins/marketplace.json",
        r#"{"name": "dual-market", "plugins": [{"name": "b"}]}"#,
    );
    let preview = packages::preview_import(dual.to_str().unwrap()).unwrap();
    assert_eq!(preview.options.len(), 2);

    // A marketplace root wins over stray single-package manifests.
    let market_with_stray = f.dir("external/market-with-stray");
    f.write(
        "external/market-with-stray/.claude-plugin/marketplace.json",
        r#"{"name": "m", "plugins": [{"name": "x"}]}"#,
    );
    f.write(
        "external/market-with-stray/plugin.json",
        r#"{"name": "stray"}"#,
    );
    let preview = packages::preview_import(market_with_stray.to_str().unwrap()).unwrap();
    assert!(matches!(preview.kind, packages::ImportKind::Marketplace));
    assert!(preview
        .options
        .iter()
        .all(|option| option.agent != noending_lib::domain::AgentTool::Antigravity));
}

#[test]
fn marketplace_commands_and_selection_validation_are_pure() {
    use noending_lib::packages::{marketplace_add_args, marketplace_install_args};

    // Args pinned without launching anything.
    assert_eq!(
        marketplace_add_args("/external/my-market"),
        ["plugin", "marketplace", "add", "/external/my-market"]
    );
    assert_eq!(
        marketplace_install_args(
            noending_lib::domain::AgentTool::ClaudeCode,
            "review",
            "/external/my-market",
            "my-market"
        )
        .unwrap(),
        [
            "plugin",
            "install",
            "review",
            "--marketplace",
            "/external/my-market",
            "--json"
        ]
    );
    assert_eq!(
        marketplace_install_args(
            noending_lib::domain::AgentTool::Codex,
            "review",
            "/external/my-market",
            "my-market"
        )
        .unwrap(),
        ["plugin", "add", "review@my-market"]
    );
    assert!(marketplace_install_args(noending_lib::domain::AgentTool::Pi, "x", "/p", "m").is_err());
    assert!(
        marketplace_install_args(noending_lib::domain::AgentTool::Codex, "-x", "/p", "m").is_err()
    );

    // Selection validation refuses unknown plugins, empty selections and
    // agents whose marketplace format is absent — all before any CLI runs.
    let f = Fixture::new();
    let market = f.dir("external/my-claude-market");
    f.write(
        "external/my-claude-market/.claude-plugin/marketplace.json",
        r#"{"name": "my-claude-market", "plugins": [{"name": "review"}]}"#,
    );
    let unknown = packages::install_local_marketplace(
        market.to_str().unwrap(),
        &[(
            noending_lib::domain::AgentTool::ClaudeCode,
            vec!["ghost".into()],
        )],
    );
    assert!(unknown.is_err());
    assert!(format!("{}", unknown.unwrap_err()).contains("ghost"));
    assert!(packages::install_local_marketplace(market.to_str().unwrap(), &[]).is_err());
    assert!(packages::install_local_marketplace(
        market.to_str().unwrap(),
        &[(noending_lib::domain::AgentTool::ClaudeCode, vec![])]
    )
    .is_err());
    assert!(packages::install_local_marketplace(
        market.to_str().unwrap(),
        &[(
            noending_lib::domain::AgentTool::Codex,
            vec!["review".into()]
        )]
    )
    .is_err());
    // A manifest without a name cannot be registered.
    let anon = f.dir("external/anon-market");
    f.write(
        "external/anon-market/.claude-plugin/marketplace.json",
        r#"{"plugins": [{"name": "x"}]}"#,
    );
    assert!(packages::install_local_marketplace(
        anon.to_str().unwrap(),
        &[(
            noending_lib::domain::AgentTool::ClaudeCode,
            vec!["x".into()]
        )]
    )
    .is_err());
}

#[test]
fn qoder_registry_discovery_is_readonly_and_marks_the_bundler_market_bundled() {
    let f = Fixture::new();
    f.write(
        "home/.qoder-cn/plugins/installed_plugins_v2.json",
        r#"{"version": 2, "plugins": {
            "qoder-context@qoderapp-bundler": [{"scope": "user", "installPath": "Q1", "version": "1.0.84",
                "displayName": "Qoder Context", "userVisible": false}]}}"#,
    );
    let inventory = f.discover();
    let context = entry(&inventory, "qoder", "qoder-context");
    assert_eq!(context.origin, Origin::Bundled);
    assert_eq!(context.description, "Qoder Context");
    assert_eq!(context.version, "1.0.84");
    assert_eq!(
        context.capabilities,
        Capabilities {
            uninstall: false,
            toggle: false
        }
    );
}

#[test]
fn zcode_runtime_data_dirs_are_the_install_evidence() {
    let f = Fixture::new();
    f.dir("home/.zcode/cli/plugins/data/documents@zcode-plugins-official");
    f.dir("home/.zcode/cli/plugins/cache/zcode-plugins-official/documents/0.5.1");
    // Cache without a data dir is not an install.
    f.dir("home/.zcode/cli/plugins/cache/zcode-plugins-official/ghost/0.1.0");
    let inventory = f.discover();
    let documents = entry(&inventory, "zcode", "documents");
    assert_eq!(documents.origin, Origin::Market);
    assert_eq!(
        documents.marketplace.as_deref(),
        Some("zcode-plugins-official")
    );
    assert!(documents
        .install_path
        .as_deref()
        .unwrap()
        .ends_with("0.5.1"));
    assert_eq!(
        documents.capabilities,
        Capabilities {
            uninstall: false,
            toggle: false
        }
    );
    assert!(inventory.packages.iter().all(|entry| entry.name != "ghost"));
    // No client config yet: every plugin ships default-enabled, and the
    // config file is reported as not yet created.
    assert_eq!(documents.scopes[0].state, packages::ToggleState::Enabled);
    assert!(!documents.scopes[0].config_exists);
}

#[test]
fn zcode_enablement_follows_the_client_config_plugins_section() {
    let f = Fixture::new();
    f.dir("home/.zcode/cli/plugins/data/documents@zcode-plugins-official");
    f.dir("home/.zcode/cli/plugins/data/browser@zcode-plugins-official");
    f.dir("home/.zcode/cli/plugins/data/pdf@zcode-plugins-official");
    // Explicit entries win; absent entries stay default-enabled; the master
    // switch (when false) disables everything; suppressedBuiltins hides a
    // built-in from discovery entirely. Schema per the client's own reader.
    f.write(
        "home/.zcode/cli/config.json",
        r#"{"plugins": {
            "enabledPlugins": {
                "documents@zcode-plugins-official": false,
                "browser@zcode-plugins-official": true
            },
            "suppressedBuiltins": ["pdf@zcode-plugins-official"]
        }}"#,
    );
    let inventory = f.discover();
    assert_eq!(
        entry(&inventory, "zcode", "documents").scopes[0].state,
        packages::ToggleState::Disabled
    );
    assert_eq!(
        entry(&inventory, "zcode", "browser").scopes[0].state,
        packages::ToggleState::Enabled
    );
    // Suppressed = the client's uninstalled marker: not listed at all.
    assert!(inventory.packages.iter().all(|entry| entry.name != "pdf"));

    // Master switch off: every remaining plugin reports disabled.
    f.write(
        "home/.zcode/cli/config.json",
        r#"{"plugins": {"enabled": false}}"#,
    );
    let inventory = f.discover();
    assert!(inventory
        .packages
        .iter()
        .all(|entry| entry.scopes[0].state == packages::ToggleState::Disabled));
}

#[test]
fn dsh_discovery_reads_only_the_desktop_profile_with_uninstall_capability() {
    let f = Fixture::new();
    // The desktop profile is the only one NoEnding manages; other profiles
    // (web) and the shared node_modules folder are not discovery inputs.
    f.write(
        "home/.dsh/profiles/desktop/package.json",
        r#"{"name": "dsh-profile-desktop", "dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"]}}}"#,
    );
    f.write(
        "home/.dsh/profiles/web/package.json",
        r#"{"name": "dsh-profile-web", "dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-web-only"]}}}"#,
    );
    f.write(
        "home/.dsh/profiles/node_modules/@deepseek-ai/dsh-base/package.json",
        r#"{"name": "@deepseek-ai/dsh-base", "version": "1.2.0", "description": "Base bundle"}"#,
    );

    let inventory = f.discover();
    let base = entry(&inventory, "dsh", "@deepseek-ai/dsh-base");
    assert_eq!(base.version, "1.2.0");
    assert_eq!(base.description, "Base bundle");
    assert_eq!(base.origin, packages::Origin::Profile);
    assert_eq!(base.marketplace.as_deref(), Some("desktop"));
    assert!(base.install_path.is_some());
    // Whole-bundle uninstall; no native toggle.
    assert!(base.capabilities.uninstall && !base.capabilities.toggle);
    assert_eq!(base.scopes[0].state, packages::ToggleState::Unknown);
    // web-only bundles and unresolved declarations are simply absent.
    assert!(inventory
        .packages
        .iter()
        .all(|entry| entry.name != "@deepseek-ai/dsh-web-only"));
    assert!(inventory
        .packages
        .iter()
        .all(|entry| entry.name != "@deepseek-ai/dsh-web-app" || entry.install_path.is_none()));
}

#[test]
fn dsh_bundle_declarations_edit_the_desktop_profile_safely() {
    let f = Fixture::new();
    f.write(
        "home/.dsh/profiles/desktop/package.json",
        r#"{"name": "dsh-profile-desktop", "dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-base"]}}}"#,
    );
    let roots = f.roots.clone();
    // Declare is idempotent and appends; undeclare removes and tolerates a
    // missing entry.
    noending_lib::packages::dsh::declare_bundle(&roots, "@deepseek-ai/dsh-pi-agent").unwrap();
    noending_lib::packages::dsh::declare_bundle(&roots, "@deepseek-ai/dsh-pi-agent").unwrap();
    let value: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(f.root.join("home/.dsh/profiles/desktop/package.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        value["dsh"]["profile"]["bundles"],
        serde_json::json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-pi-agent"])
    );
    noending_lib::packages::dsh::undeclare_bundle(&roots, "@deepseek-ai/dsh-pi-agent").unwrap();
    noending_lib::packages::dsh::undeclare_bundle(&roots, "@deepseek-ai/dsh-ghost").unwrap();
    let value: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(f.root.join("home/.dsh/profiles/desktop/package.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        value["dsh"]["profile"]["bundles"],
        serde_json::json!(["@deepseek-ai/dsh-base"])
    );
    // A profile without the bundles block refuses declare (never invents
    // structure) and undeclare is a no-op.
    f.write(
        "home/.dsh/profiles/desktop/package.json",
        r#"{"name": "x"}"#,
    );
    assert!(noending_lib::packages::dsh::declare_bundle(&roots, "y").is_err());
    noending_lib::packages::dsh::undeclare_bundle(&roots, "y").unwrap();
}

// Resolve each management command to a disposable shim in a separate
// process. Assert the resolution before testing even the refusal paths.
fn run_with_package_clis(f: &Fixture, test: &str, tools: &[&str], script: &str) -> bool {
    const CHILD: &str = "NOENDING_TEST_PACKAGE_COMMAND";
    if std::env::var(CHILD).as_deref() == Ok(test) {
        let bin = std::env::current_dir().unwrap().join("bin");
        for name in tools {
            let path = noending_lib::platform::exec_resolver::resolve_executable(name).unwrap();
            assert_eq!(
                path.parent().unwrap().canonicalize().unwrap(),
                bin.canonicalize().unwrap()
            );
        }
        return true;
    }
    for tool in tools {
        #[cfg(windows)]
        f.write(&format!("bin/{tool}.cmd"), &script.replace('\n', "\r\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let shim = f.write(&format!("bin/{tool}"), script);
            fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .current_dir(&f.root)
        .env(CHILD, test)
        .env("HOME", &f.roots.home)
        .env("USERPROFILE", &f.roots.home)
        .env("CODEX_HOME", &f.roots.codex)
        .env("CLAUDE_CONFIG_DIR", &f.roots.claude)
        .env("DSH_HOME", "custom dsh home")
        .env(
            "TEST_SOURCE",
            f.dir("local package").canonicalize().unwrap(),
        )
        .env("PATH", f.root.join("bin"))
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[test]
fn marketplace_validates_before_invoking_only_selected_tools_and_protects_builtins() {
    use noending_lib::domain::AgentTool::{ClaudeCode, Codex};
    let f = Fixture::new();
    #[cfg(windows)]
    let script = r#"@echo off
if "%~1"=="--version" exit /b 0
echo %~n0 %~1 %~2 %~3>>calls
"#;
    #[cfg(unix)]
    let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then exit 0; fi
echo "${0##*/} $1 $2 $3" >>calls
"#;
    if !run_with_package_clis(
        &f,
        "marketplace_validates_before_invoking_only_selected_tools_and_protects_builtins",
        &["codex", "claude", "agy"],
        script,
    ) {
        return;
    }
    let market = f.dir("dual market");
    f.write(
        "dual market/.claude-plugin/marketplace.json",
        r#"{"name":"team","plugins":[{"name":"review"}]}"#,
    );
    f.write(
        "dual market/.agents/plugins/marketplace.json",
        r#"{"name":"team","plugins":[{"name":"docs"},{"name":"-bad"}]}"#,
    );
    let install = |claude: &[&str], codex: &[&str]| {
        packages::install_local_marketplace(
            market.to_str().unwrap(),
            &[
                (ClaudeCode, claude.iter().map(|s| s.to_string()).collect()),
                (Codex, codex.iter().map(|s| s.to_string()).collect()),
            ],
        )
    };
    for invalid in ["ghost", "-bad"] {
        assert!(install(&["review"], &["docs", invalid]).is_err());
    }
    assert!(install(&[], &[]).is_err());

    let config = f.write(
        "home/.codex/config.toml",
        r#"
[plugins."chrome@openai-bundled"]
enabled = true
[plugins."app@openai-primary-runtime"]
enabled = false
[plugins."docs@team"]
enabled = true
"#,
    );
    let before = fs::read(&config).unwrap();
    f.write(
        "home/.gemini/config/plugins/identity/plugin.json",
        r#"{"name":"noending-identity"}"#,
    );
    let inventory = f.discover();
    for (agent, name) in [
        ("codex", "chrome"),
        ("codex", "app"),
        ("antigravity", "noending-identity"),
    ] {
        let builtin = entry(&inventory, agent, name);
        let error = packages::uninstall(&f.roots, &inventory, &builtin.id).unwrap_err();
        assert!(error.to_string().contains(if agent == "codex" {
            "不支持卸载"
        } else {
            "内置"
        }));
    }
    assert_eq!(fs::read(&config).unwrap(), before);
    assert!(!Path::new("calls").exists());

    assert!(install(&["review"], &[])
        .unwrap()
        .message
        .contains("已安装 1 个插件"));
    assert_eq!(
        fs::read_to_string("calls").unwrap().trim(),
        "claude plugin install review"
    );
    fs::write("calls", "").unwrap();
    assert!(install(&[], &["docs"])
        .unwrap()
        .message
        .contains("已安装 1 个插件"));
    let docs = entry(&inventory, "codex", "docs");
    packages::uninstall(&f.roots, &inventory, &docs.id).unwrap();
    assert_eq!(
        fs::read_to_string("calls")
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "codex plugin marketplace add",
            "codex plugin add docs@team",
            "codex plugin remove docs@team",
        ]
    );
}

#[test]
fn dsh_uses_the_configured_home_and_preserves_declarations_on_failed_uninstall() {
    const BUNDLE: &str = "@example/dsh-extra";
    const AFTER_NATIVE_REMOVAL: &str = r#"{
        "dependencies": {},
        "dsh": {"profile": {"bundles": ["@example/dsh-extra", "@example/keep"]}},
        "nativeChange": true
    }"#;

    let mut f = Fixture::new();
    // The disposable cmd.exe process is the CLI. Propagate its status
    // directly, with no compound IF blocks or fall-through after a failure.
    #[cfg(windows)]
    let script = r#"@echo off
if "%~1"=="--version" exit 0
if not exist "%DSH_HOME%\profiles\desktop\package.json" exit 3
if "%~4"=="remove" goto remove
if not "%~1 %~2 %~3 %~4"=="plugin --profile desktop add" exit 2
if not "%~5"=="link:%TEST_SOURCE%" exit 2
echo add>>calls
if not exist "%DSH_HOME%\fail" goto install
echo simulated DSH install failure 1>&2
exit 7
:install
copy /y "%DSH_HOME%\installed.json" "%DSH_HOME%\profiles\desktop\package.json" >nul
exit %errorlevel%
:remove
if not "%~1 %~2 %~3 %~4 %~5"=="plugin --profile desktop remove @example/dsh-extra" exit 2
if not exist "%DSH_HOME%\fail" goto uninstall
echo simulated DSH uninstall failure 1>&2
exit 7
:uninstall
copy /y "%DSH_HOME%\after.json" "%DSH_HOME%\profiles\desktop\package.json" >nul
exit %errorlevel%
"#;
    #[cfg(unix)]
    let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then exit 0; fi
if [ "$1 $2 $3 $4" = "plugin --profile desktop add" ]; then
    [ "$5" = "link:$TEST_SOURCE" ] || exit 2
    echo add >>calls
    if [ -f "$DSH_HOME/fail" ]; then echo "simulated DSH install failure" >&2; exit 7; fi
    exec /bin/cp "$DSH_HOME/installed.json" "$DSH_HOME/profiles/desktop/package.json"
fi
if [ "$*" != "plugin --profile desktop remove @example/dsh-extra" ]; then exit 2; fi
if [ -f "$DSH_HOME/fail" ]; then echo "simulated DSH uninstall failure" >&2; exit 7; fi
exec /bin/cp "$DSH_HOME/after.json" "$DSH_HOME/profiles/desktop/package.json"
"#;
    if !run_with_package_clis(
        &f,
        "dsh_uses_the_configured_home_and_preserves_declarations_on_failed_uninstall",
        &["dsh"],
        script,
    ) {
        return;
    }
    let cwd = std::env::current_dir().unwrap();
    f.roots.dsh = Roots::current().unwrap().dsh;
    assert_eq!(f.roots.dsh, cwd.join("custom dsh home"));
    assert_eq!(
        noending_lib::platform::paths::resolve_agent_data_dir(noending_lib::domain::AgentTool::Dsh),
        Some(f.roots.dsh.clone())
    );
    let default_manifest = f.write(
        "home/.dsh/profiles/desktop/package.json",
        r#"{"dsh":{"profile":{"bundles":["@example/default-home"]}}}"#,
    );
    let manifest = f.roots.dsh.join("profiles/desktop/package.json");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    let source = cwd.join("local package");
    let package = source.join("package.json");
    let install = || {
        packages::install_local(
            source.to_str().unwrap(),
            &[noending_lib::domain::AgentTool::Dsh],
        )
    };
    let clean = r#"{"dsh":{"profile":{"bundles":["@example/keep"]}}}"#;
    fs::write(&manifest, clean).unwrap();
    fs::write(&package, r#"{"dsh":{"bundle":{}}}"#).unwrap();
    assert!(install().unwrap_err().to_string().contains("缺少 name"));
    assert!(!cwd.join("calls").exists());

    let source_json = r#"{"name":"@example/dsh-extra","dsh":{"bundle":{"patch":"example.yml"}}}"#;
    fs::write(&package, source_json).unwrap();
    let preview = packages::preview_import(source.to_str().unwrap()).unwrap();
    assert_eq!(preview.options[0].name, BUNDLE);
    let fail = f.roots.dsh.join("fail");
    fs::write(&fail, "").unwrap();
    let error = install().unwrap_err().to_string();
    assert!(error.contains("simulated DSH install failure"), "{error}");
    assert_eq!(fs::read_to_string(&manifest).unwrap(), clean);

    fs::remove_file(&fail).unwrap();
    let installed = serde_json::json!({
        "dependencies": {"@example/dsh-extra": "link:local"},
        "dsh": {"profile": {"bundles": ["@example/keep"]}}
    });
    fs::write(f.roots.dsh.join("installed.json"), installed.to_string()).unwrap();
    install().unwrap();
    let initial = fs::read_to_string(&manifest).unwrap();
    let profile: serde_json::Value = serde_json::from_str(&initial).unwrap();
    assert_eq!(
        profile["dsh"]["profile"]["bundles"],
        serde_json::json!(["@example/keep", BUNDLE])
    );
    assert_eq!(profile["dependencies"], installed["dependencies"]);
    fs::write(f.roots.dsh.join("after.json"), AFTER_NATIVE_REMOVAL).unwrap();
    fs::write(&fail, "").unwrap();
    let inventory = f.discover();
    assert!(inventory
        .packages
        .iter()
        .all(|p| p.name != "@example/default-home"));
    let bundle = entry(&inventory, "dsh", BUNDLE);
    assert_eq!(PathBuf::from(&bundle.scopes[0].config_path), manifest);
    let error = packages::uninstall(&f.roots, &inventory, &bundle.id).unwrap_err();
    assert!(error
        .to_string()
        .contains("simulated DSH uninstall failure"));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), initial);
    assert_eq!(entry(&f.discover(), "dsh", BUNDLE).id, bundle.id);

    fs::remove_file(&fail).unwrap();
    packages::uninstall(&f.roots, &f.discover(), &bundle.id).unwrap();
    let result: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
    assert_eq!(result["nativeChange"], true);
    assert!(result["dependencies"].get(BUNDLE).is_none());
    assert_eq!(
        result["dsh"]["profile"]["bundles"],
        serde_json::json!(["@example/keep"])
    );
    assert!(f.discover().packages.iter().all(|p| p.name != BUNDLE));

    // If only the declaration remains, the native command would reject a
    // second removal of the same dependency. Finish by editing the profile.
    fs::write(&manifest, AFTER_NATIVE_REMOVAL).unwrap();
    fs::write(&fail, "").unwrap();
    packages::uninstall(&f.roots, &f.discover(), &bundle.id).unwrap();
    assert_eq!(
        fs::read_to_string(&manifest).unwrap(),
        format!("{}\n", serde_json::to_string_pretty(&result).unwrap())
    );
    assert_eq!(fs::read_to_string(package).unwrap(), source_json);
    assert!(fs::read_to_string(default_manifest)
        .unwrap()
        .contains("@example/default-home"));
}

#[test]
fn serialized_origin_uses_the_snake_case_contract_the_frontend_labels_on() {
    let f = Fixture::new();
    f.dir("home/.gemini/antigravity-cli/plugins/noending-terminal-identity");
    f.write(
        "home/.gemini/antigravity-cli/plugins/noending-terminal-identity/plugin.json",
        r#"{"name": "noending-terminal-identity"}"#,
    );
    let inventory = f.discover();
    let entry = entry(&inventory, "antigravity", "noending-terminal-identity");
    let json = serde_json::to_value(entry).unwrap();
    // The serialization contract the frontend labels key on — snake_case
    // hump-splitting would otherwise yield `no_ending_managed`.
    assert_eq!(json["origin"], "noending_managed");
    // The built-in's absent switch serializes as its default-on state.
    assert_eq!(json["scopes"][0]["state"], "enabled");
}
