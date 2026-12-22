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
fn official_install_repair_and_upgrade_keep_disabled_hosts_and_custom_files() {
    let (_dir, home, db, exe) = fixture();
    prepare(&db, &home, &exe).unwrap();
    let mut inventory = PackageInventory::default();
    append(&db, &home, &mut inventory).unwrap();
    append(&db, &home, &mut inventory).unwrap();
    assert_eq!(inventory.packages.len(), AgentTool::all().len());
    for &agent in AgentTool::all() {
        let stats = inspect(&db, &home, agent, &exe).unwrap();
        assert!(stats.current && stats.enabled && stats.skill && stats.cli && stats.mcp);
        assert_eq!(
            stats.hook.is_some(),
            crate::adapters::adapter_for(agent).has_terminal_cli()
        );
        let installed = entry(&db, &home, agent, &exe).unwrap();
        assert!(!installed.capabilities.uninstall && installed.capabilities.toggle);
        assert_eq!(tool(&installed.id), Some(agent));
        let dir = bundle::Bundle::new(&home, agent, &exe).root();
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
    change(&db, &home, agent, &first.revision, Some(false), &exe).unwrap();
    assert!(change(&db, &home, agent, &first.revision, Some(true), &exe).is_err());
    fs::write(dir.join("notes.md"), "personal").unwrap();
    fs::write(dir.join("skills/noending/SKILL.md"), "outdated").unwrap();
    fs::remove_file(dir.join("mcp.json")).unwrap();
    let stats = inspect(&db, &home, agent, &exe).unwrap();
    assert!(!stats.current && !stats.skill && !stats.mcp);
    let disabled = entry(&db, &home, agent, &exe).unwrap();
    change(&db, &home, agent, &disabled.revision, None, &exe).unwrap();
    assert!(inspect(&db, &home, agent, &exe).unwrap().current);
    assert!(!enabled(&db, agent) && enabled(&db, AgentTool::ClaudeCode));
    let moved = home.root.join("another executable");
    fs::write(&moved, "fixture").unwrap();
    drop(db);
    let db = Db::open(&home.db_path).unwrap();
    assert!(!inspect(&db, &home, agent, &moved).unwrap().current);
    prepare(&db, &home, &moved).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("notes.md")).unwrap(),
        "personal"
    );
    let updated = inspect(&db, &home, agent, &moved).unwrap();
    assert!(updated.current && !updated.enabled);
    assert!(change(&db, &home, agent, &disabled.revision, Some(true), &moved).is_err());
    change(
        &db,
        &home,
        agent,
        &entry(&db, &home, agent, &moved).unwrap().revision,
        Some(true),
        &moved,
    )
    .unwrap();
    assert!(enabled(&db, agent));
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
    assert!(inspect(&db, &home, AgentTool::Codex, &exe).unwrap().current);
    assert!(tool("noending.official/../../noending").is_none());
    assert!(tool("noending.official/claude").is_none());
    assert!(guide("../../secret").is_err() && guide("access").is_err());
    assert!(guide("workflow").unwrap()["body"]
        .as_str()
        .unwrap()
        .contains("task_create"));
}

#[test]
fn official_rejects_redirected_content_and_skips_duplicate_installations() {
    let (dir, home, db, exe) = fixture();
    let bundle = bundle::Bundle::new(&home, AgentTool::ClaudeCode, &exe);
    prepare(&db, &home, &exe).unwrap();
    let file = bundle.root().join("noending.json");
    let stamp = fs::metadata(&file).unwrap().modified().unwrap();
    prepare(&db, &home, &exe).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), stamp);
    let outside = dir.path().join("another");
    fs::create_dir(&outside).unwrap();
    let path = bundle.root().join("skills");
    fs::remove_dir_all(&path).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    #[cfg(windows)]
    junction::create(&outside, &path).unwrap();
    assert!(bundle.install().is_err());
    assert!(!outside.join("noending").exists());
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
