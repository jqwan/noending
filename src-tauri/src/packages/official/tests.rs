use super::*;
use std::fs;

fn fixture() -> (tempfile::TempDir, NoEndingHome, Db, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let exe = std::env::current_exe().unwrap();
    (dir, home, db, exe)
}

#[test]
fn startup_and_enable_restore_bundled_files_and_keep_custom_content() {
    let (_dir, home, db, exe) = fixture();
    prepare(&db, &home, &exe).unwrap();
    let mut inventory = PackageInventory::default();
    append(&db, &home, &mut inventory).unwrap();
    append(&db, &home, &mut inventory).unwrap();
    assert_eq!(inventory.packages.len(), AgentTool::all().len());
    for &agent in AgentTool::all() {
        assert!(enabled(&db, agent));
        assert_eq!(
            hook(agent).is_some(),
            crate::adapters::adapter_for(agent).has_terminal_cli()
        );
        let installed = entry(&db, &home, agent, &exe).unwrap();
        assert!(!installed.capabilities.uninstall && installed.capabilities.toggle);
        assert_eq!(tool(&installed.id), Some(agent));
        let detail = detail(&db, &home, agent, &exe).unwrap();
        assert!(detail.entry.error.is_none());
        assert_eq!(detail.contents.skills, ["ne-idea", "ne-recall", "ne-task"]);
        let dir = bundle::Bundle::new(&home, agent, &exe).root();
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("noending.json")).unwrap()).unwrap();
        let paths = manifest["skills"].as_array().unwrap();
        assert_eq!(paths.len(), guides::SKILLS.len());
        for (path, skill) in paths.iter().zip(guides::SKILLS) {
            let name = skill.name;
            let entry = dir.join(path.as_str().unwrap());
            let body = fs::read_to_string(&entry).unwrap();
            assert!(body.lines().any(|s| s == format!("name: {name}")));
            let page = guide(skill.entry).unwrap();
            assert_eq!(page["name"], name);
            assert_ne!(page["body"], body);
            assert!(body.contains(&format!(r#""guide":"{}""#, skill.entry)));
            assert!(body.contains("disable-model-invocation: true"));
            let interface =
                fs::read_to_string(entry.parent().unwrap().join("agents/openai.yaml")).unwrap();
            assert!(interface.contains(&format!("$noending:{name}")));
            assert!(interface.contains("allow_implicit_invocation: false"));
        }
        let transport =
            fs::read_to_string(dir.join(bundle::Bundle::new(&home, agent, &exe).mcp_file()))
                .unwrap();
        assert!(!transport.contains("token") && !transport.contains("SESSION_ACCESS"));
        let config: serde_json::Value = serde_json::from_str(&transport).unwrap();
        let servers = config["mcpServers"].as_object().unwrap();
        assert_eq!(servers.len(), 1);
        assert!(servers["noending"]["args"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(home.root_str())));
    }
    let agent = AgentTool::Codex;
    let dir = bundle::Bundle::new(&home, agent, &exe).root();
    let first = entry(&db, &home, agent, &exe).unwrap();
    set_enabled(&db, &home, agent, &first.revision, false, &exe).unwrap();
    assert!(set_enabled(&db, &home, agent, &first.revision, true, &exe).is_err());
    fs::write(dir.join("notes.md"), "personal").unwrap();
    fs::remove_file(dir.join("skills/ne-task/agents/openai.yaml")).unwrap();
    assert!(detail(&db, &home, agent, &exe)
        .unwrap()
        .entry
        .error
        .unwrap()
        .contains("技能"));
    fs::write(dir.join("skills/ne-task/SKILL.md"), "outdated").unwrap();
    let old = dir.join("skills/noending");
    fs::create_dir_all(old.join("references")).unwrap();
    fs::write(old.join("SKILL.md"), "user copy").unwrap();
    fs::write(old.join("references/note.md"), "custom").unwrap();
    fs::remove_file(dir.join("mcp.json")).unwrap();

    let disabled = entry(&db, &home, agent, &exe).unwrap();
    prepare(&db, &home, &exe).unwrap();
    assert!(detail(&db, &home, agent, &exe)
        .unwrap()
        .entry
        .error
        .is_none());
    assert_eq!(
        fs::read_to_string(old.join("SKILL.md")).unwrap(),
        "user copy"
    );
    assert_eq!(
        fs::read_to_string(old.join("references/note.md")).unwrap(),
        "custom"
    );
    assert!(!enabled(&db, agent) && enabled(&db, AgentTool::ClaudeCode));
    let moved = home.root.join("another executable");
    fs::write(&moved, "fixture").unwrap();
    drop(db);
    let db = Db::open(&home.db_path).unwrap();
    assert!(detail(&db, &home, agent, &moved)
        .unwrap()
        .entry
        .error
        .is_some());
    prepare(&db, &home, &moved).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("notes.md")).unwrap(),
        "personal"
    );
    assert!(detail(&db, &home, agent, &moved)
        .unwrap()
        .entry
        .error
        .is_none());
    assert!(!enabled(&db, agent));
    fs::remove_file(dir.join("mcp.json")).unwrap();
    assert!(detail(&db, &home, agent, &moved)
        .unwrap()
        .entry
        .error
        .unwrap()
        .contains("MCP"));
    assert!(set_enabled(&db, &home, agent, &disabled.revision, true, &moved).is_err());
    set_enabled(
        &db,
        &home,
        agent,
        &entry(&db, &home, agent, &moved).unwrap().revision,
        true,
        &moved,
    )
    .unwrap();
    assert!(enabled(&db, agent));
    assert!(detail(&db, &home, agent, &moved)
        .unwrap()
        .entry
        .error
        .is_none());
}

#[test]
fn official_rejects_unmanaged_directories_and_preserves_unrelated_tools() {
    let (_dir, home, db, exe) = fixture();
    let dir = bundle::Bundle::new(&home, AgentTool::Pi, &exe).root();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("package.json"), "my package").unwrap();
    assert!(prepare(&db, &home, &exe).is_err());
    assert_eq!(
        fs::read_to_string(dir.join("package.json")).unwrap(),
        "my package"
    );
    assert!(!dir.join("noending.json").exists());
    assert!(detail(&db, &home, AgentTool::Codex, &exe)
        .unwrap()
        .entry
        .error
        .is_none());
    assert!(tool("noending.official/../../noending").is_none());
    assert!(tool("noending.official/claude").is_none());
    assert!(guide("../../secret").is_err() && guide("access").is_err());
    assert!(guide("workflow").is_err() && guide("task").is_err());
}

#[test]
fn official_skips_duplicate_installations() {
    let (_dir, home, db, exe) = fixture();
    let bundle = bundle::Bundle::new(&home, AgentTool::ClaudeCode, &exe);
    prepare(&db, &home, &exe).unwrap();
    let file = bundle.root().join("noending.json");
    let stamp = fs::metadata(&file).unwrap().modified().unwrap();
    prepare(&db, &home, &exe).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), stamp);
}

#[test]
#[cfg_attr(all(windows, feature = "embedded-tests"), ignore = "junctions")]
fn official_rejects_redirected_content() {
    let (dir, home, db, exe) = fixture();
    let bundle = bundle::Bundle::new(&home, AgentTool::ClaudeCode, &exe);
    prepare(&db, &home, &exe).unwrap();
    let outside = dir.path().join("another");
    fs::create_dir(&outside).unwrap();
    let path = bundle.root().join("skills");
    fs::remove_dir_all(&path).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    #[cfg(windows)]
    junction::create(&outside, &path).unwrap();
    assert!(bundle.install().is_err());
    assert!(!outside.join("ne-task").exists());
}

#[test]
fn official_pause_blocks_existing_session_calls_and_dispatch_without_removing_mail() {
    let (_dir, db, args) = crate::workspace::dispatch::tests::fixture();
    db.mailbox_send("x", None, "existing").unwrap();
    let send = || db.tx(|c| crate::workspace::dispatch::change(c, "s", "dispatch_create", &args));
    db.set_setting(&key(AgentTool::Codex), "disabled").unwrap();
    assert_eq!(
        require_session(&db, "x").unwrap_err().code,
        "plugin_disabled"
    );
    assert!(send().is_err());
    assert_eq!(db.mailbox_unread("x").unwrap(), 1);
    db.set_setting(&key(AgentTool::Codex), "enabled").unwrap();
    require_session(&db, "x").unwrap();
    send().unwrap();
    let order = crate::workspace::dispatch::next(&db).unwrap().unwrap();
    db.set_setting(&key(AgentTool::Codex), "disabled").unwrap();
    assert!(crate::workspace::dispatch::claim(&db, &order, false).is_err());
}

#[test]
fn shortcuts_request_embedded_guides_without_copying_them_into_the_library() {
    let (_dir, home, db, exe) = fixture();
    prepare(&db, &home, &exe).unwrap();
    let bundle = bundle::Bundle::new(&home, AgentTool::Codex, &exe);
    let tasks = bundle.root().join("skills/ne-task");
    let entry = tasks.join("SKILL.md");
    assert!(!home.root.join("skills/noending").exists());
    assert!(!home.root.join("skills/ne-task").exists());
    assert!(crate::skills::load_skill_registry(&db)
        .unwrap()
        .sources
        .is_empty());
    assert!(!bundle.root().join("skills/noending").exists());
    assert!(!tasks.join("references").exists());
    assert!(guide("noending").is_err());
    assert!(guide("extraction").is_err());
    let memory = guide("memory").unwrap();
    let body = memory["body"].as_str().unwrap();
    assert!(body.contains("freshness"));
    assert!(!body.contains("summary_"));
    assert!(guide("index").unwrap()["body"]
        .as_str()
        .unwrap()
        .contains("inbox_receive"));
    let index = guide("tasks").unwrap();
    assert_eq!(index["name"], "ne-task");
    for (name, intent, page, operations) in [
        (
            "ne-idea",
            "留待以后",
            "ideas",
            &["idea_list", "idea_get", "idea_create", "idea_update"][..],
        ),
        (
            "ne-task",
            "其他会话",
            "tasks",
            &["task_list", "task_create", "task_assign"][..],
        ),
        (
            "ne-recall",
            "依据",
            "memory",
            &["session_search", "session_messages"][..],
        ),
    ] {
        let dir = bundle.root().join("skills").join(name);
        let skill = fs::read_to_string(dir.join("SKILL.md")).unwrap();
        let prompt = fs::read_to_string(dir.join("agents/openai.yaml")).unwrap();
        let default = prompt
            .lines()
            .find(|l| l.trim_start().starts_with("default_prompt:"))
            .unwrap();
        let guide = guide(page).unwrap();
        let flow = guide["body"].as_str().unwrap();
        assert!(
            skill.contains(intent)
                && skill.contains(&format!(r#"workspace_tools {{"guide":"{page}"}}"#))
        );
        assert!(default.contains(&format!("$noending:{name}")));
        for op in operations {
            assert!(flow.contains(op), "{page} must explain {op}");
            assert!(
                !skill.contains(op) && !default.contains(op),
                "{name} duplicates {op}"
            );
        }
        assert!(!flow.contains(name), "{page} must work without a shortcut");
        if name == "ne-task" {
            assert!(default.contains("其他会话") && skill.contains("任务看板"));
            assert!(!default.contains("先不派工") && !flow.contains("不自动建任务或派工"));
        }
    }
    for page in ["dispatch", "planning", "execution", "review", "handoff"] {
        assert!(!guide(page).unwrap()["body"]
            .as_str()
            .unwrap()
            .trim()
            .is_empty());
        assert!(index["body"].as_str().unwrap().contains(page));
        assert!(guide("index").unwrap()["pages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == page));
    }
    let execution = guide("execution").unwrap();
    let sample = execution["body"]
        .as_str()
        .unwrap()
        .split_once("```json")
        .unwrap()
        .1
        .split("```")
        .next()
        .unwrap();
    let reply: serde_json::Value = serde_json::from_str(sample).unwrap();
    assert!(index.get("pages").is_none());
    assert_eq!(reply["name"], "task_report");
    assert!(reply["arguments"]["dispatch_id"].is_string() && reply["request_id"].is_string());
    assert_eq!(reply["arguments"]["action"], "submit");
    #[cfg(target_os = "macos")]
    {
        let files = terminal_files(&db, &home, AgentTool::Codex).unwrap();
        assert!(files.contains(&entry.canonicalize().unwrap()));
        assert!(files.iter().any(|p| p.ends_with("bin/ne")));
        db.set_setting(&key(AgentTool::Codex), "disabled").unwrap();
        assert!(terminal_files(&db, &home, AgentTool::Codex)
            .unwrap()
            .is_empty());
    }
}

#[test]
fn same_named_user_skill_is_untouched_by_plugin_install_and_enable() {
    let (_dir, home, db, exe) = fixture();
    let dir = home.root.join("skills/ne-task");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("SKILL.md");
    fs::write(&file, "custom skill").unwrap();
    prepare(&db, &home, &exe).unwrap();
    let host = AgentTool::Codex;
    let rev = entry(&db, &home, host, &exe).unwrap().revision;
    set_enabled(&db, &home, host, &rev, true, &exe).unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), "custom skill");
    assert!(!home.root.join("skills/noending").exists());
    assert!(detail(&db, &home, AgentTool::Codex, &exe)
        .unwrap()
        .entry
        .error
        .is_none());
}
