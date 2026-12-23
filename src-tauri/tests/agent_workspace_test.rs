//! Agent profiles share the normal project lifecycle.
mod support;
use noending::{
    agent,
    domain::{Project, WorkspacePath},
    storage::{new_id, Db},
    workspace::{home::NoEndingHome, project, wiring::WorkspaceLayer},
};
use noending_lib as noending;

use std::path::PathBuf;

struct Fixture {
    root: PathBuf,
    db: Option<Db>,
    home: NoEndingHome,
    layer: WorkspaceLayer,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("agent-workspace-{}", new_id()));
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        Self {
            root,
            db: Some(db),
            home,
            layer,
        }
    }
    fn db(&self) -> &Db {
        self.db.as_ref().unwrap()
    }

    fn project_detail(&self, id: &str) -> Option<project::ProjectDetail> {
        project::project_detail(self.db(), id, self.layer.projection().policy(), &self.home)
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.db.take());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn profile_roots(f: &Fixture) -> noending::skills::Roots {
    let home = f.root.join("native-home");
    std::fs::create_dir_all(&home).unwrap();
    noending::skills::Roots {
        codex: home.join(".codex"),
        claude: home.join(".claude"),
        pi: home.join(".pi/agent"),
        dsh: home.join(".dsh"),
        home,
    }
}
struct Profile {
    id: uuid::Uuid,
    project: Project,
    workspace_path: WorkspacePath,
    files: agent::ProjectAgent,
}

fn create_profile(f: &Fixture, name: &str) -> Profile {
    let project = agent::create_profile(
        f.db(),
        &f.home,
        &f.layer,
        noending::agent::AgentCreate {
            name: name.into(),
            template: None,
        },
    )
    .unwrap();
    let detail = f.project_detail(&project.id).unwrap();
    let agent = detail.agent.unwrap();
    let workspace_path = detail
        .workspace_paths
        .into_iter()
        .find(|path| path.id == agent.workspace_path_id)
        .unwrap();
    Profile {
        id: agent.id,
        project,
        workspace_path,
        files: agent.files,
    }
}

fn profile_session(f: &Fixture, profile: &Profile, native: &str) -> String {
    f.db()
        .upsert_logical_session_unchecked(
            noending::domain::AgentTool::Codex,
            native,
            Some("Manager"),
            Some(&profile.workspace_path.canonical_path),
            Some(&profile.workspace_path.id),
            None,
            None,
            None,
        )
        .unwrap()
        .0
}

#[test]
fn agent_template_copies_archive_documents_to_new_identity_and_preserves_independent_files() {
    let f = Fixture::new();
    let name = "验收模板";
    let input = agent::AgentTemplateInput {
        name: name.into(),
        documents: agent::AgentTemplateDocuments {
            agents: Some("# 运行指南\n\n只执行已确认的验收工作。\n".into()),
        },
    };
    let template = agent::save_agent_template(&f.home, input.clone(), None).unwrap();
    let listed = agent::list_agent_templates(&f.home).unwrap();
    let listed = &listed.templates[0];
    assert_eq!(listed.version.revision, template.version.revision);
    assert_eq!(listed.input.documents.agents, input.documents.agents);
    let create = |version| {
        agent::create_profile(
            f.db(),
            &f.home,
            &f.layer,
            agent::AgentCreate {
                name: "验收员".into(),
                template: Some(version),
            },
        )
    };
    let project = create(listed.version.clone()).unwrap();
    let detail = f.project_detail(&project.id).unwrap();
    let profile = detail.agent.unwrap();
    assert_ne!(profile.id, template.version.id);
    let root = std::path::Path::new(&detail.workspace_paths[0].canonical_path);
    let guide = input.documents.agents.unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("AGENTS.md")).unwrap(),
        guide
    );
    assert_guide_only(root);
    let mut edited = listed.input.clone();
    edited.documents.agents = Some("新版指南".into());
    let updated =
        agent::save_agent_template(&f.home, edited, Some(listed.version.clone())).unwrap();
    assert!(create(listed.version.clone()).is_err());
    assert_eq!(f.db().list_projects().unwrap().len(), 1);
    let current = f.project_detail(&project.id).unwrap().agent.unwrap().files;
    assert_eq!(current.agents.content, guide);
    assert!(agent::delete_agent_template(&f.home, listed.version.clone()).is_err());
    agent::delete_agent_template(&f.home, updated.version).unwrap();
    assert!(agent::list_agent_templates(&f.home)
        .unwrap()
        .templates
        .is_empty());
    assert_eq!(
        std::fs::read_to_string(root.join("AGENTS.md")).unwrap(),
        guide
    );
}

fn assert_guide_only(root: &std::path::Path) {
    assert!(root.join("AGENTS.md").is_file());
    assert_eq!(
        std::fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
        "@AGENTS.md\n"
    );
    for path in [
        "IDENTITY.md",
        "USER.md",
        "SOUL.md",
        "PEERS.md",
        "HEARTBEAT.md",
        "personal",
        ".personal-space-initialized",
    ] {
        assert!(!root.join(path).exists(), "unexpected {path}");
    }
}

#[test]
fn mora_template_seeds_only_the_guide_and_respects_edits_and_deletion() {
    let f = Fixture::new();
    let prepare = || agent::prepare_preset_agent_templates(&f.home).unwrap();
    prepare();
    let catalog = agent::list_agent_templates(&f.home).unwrap();
    assert_eq!(catalog.templates.len(), 1);
    assert_eq!(
        serde_json::to_value(&catalog.templates[0].input.documents)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        1
    );
    let template_id = catalog.templates[0].version.id;
    let mora = || {
        agent::list_agent_templates(&f.home)
            .unwrap()
            .templates
            .into_iter()
            .find(|t| t.version.id == template_id)
            .unwrap()
    };
    let template = mora();
    let default_guide = include_str!("../src/agent/templates/AGENTS.md");
    assert_eq!(
        template.input.documents.agents.as_deref(),
        Some(default_guide)
    );

    let mut input = template.input;
    input.name = "我的模板".into();
    input.documents.agents = None;
    let edited = agent::save_agent_template(&f.home, input, Some(template.version)).unwrap();
    let marker = f.home.data_dir.join("agent-templates/.mora-initialized");
    std::fs::write(&marker, "1\n").unwrap();
    prepare();
    let current = mora();
    assert_eq!(
        current.input.documents.agents.as_deref(),
        Some(default_guide)
    );
    assert_eq!(current.input.name, edited.input.name);
    let mut input = current.input;
    input.documents.agents = None;
    let cleared = agent::save_agent_template(&f.home, input, Some(current.version)).unwrap();
    prepare();
    let current = mora();
    assert_eq!(current.version.revision, cleared.version.revision);
    assert!(current.input.documents.agents.is_none());
    agent::delete_agent_template(&f.home, current.version).unwrap();
    std::fs::write(&marker, "1\n").unwrap();
    prepare();
    let survivors = agent::list_agent_templates(&f.home).unwrap().templates;
    assert!(survivors.is_empty());
    assert!(survivors.iter().all(|t| t.input.name != "Mora"));
}

#[test]
fn initial_mora_is_once_only_even_after_rename_archival_and_last_deletion() {
    let f = Fixture::new();
    let prepare = || agent::prepare_preset_profiles(f.db(), &f.home, &f.layer).unwrap();
    std::thread::scope(|threads| {
        threads.spawn(&prepare);
        prepare();
    });
    let projects = f.db().list_projects().unwrap();
    assert_eq!(projects.len(), 1);
    let p = &projects[0];
    assert_eq!(p.name, "Mora");
    let profile = f.project_detail(&p.id).unwrap().agent.unwrap();
    assert_guide_only(&agent::directory(&f.home).join(profile.id.to_string()));
    assert_eq!(
        serde_json::to_value(&profile.files)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["agents"]
    );
    assert!(!profile.files.agents.content.contains("任命"));
    project::rename_project(f.db(), &f.home, &p.id, "用户命名").unwrap();
    project::set_project_archived(f.db(), &p.id, true).unwrap();
    prepare();
    let retained = f.db().get_project(&p.id).unwrap().unwrap();
    assert_eq!(retained.name, "用户命名");
    assert_eq!(retained.visibility, "archived");
    assert_eq!(
        f.project_detail(&p.id).unwrap().agent.unwrap().id,
        profile.id
    );
    project::delete_project_permanently(
        f.db(),
        &p.id,
        f.layer.projection().policy(),
        Some(&f.home),
    )
    .unwrap();
    let reopened = Db::open(&f.home.db_path).unwrap();
    agent::prepare_preset_profiles(&reopened, &f.home, &f.layer).unwrap();
    assert!(reopened.list_projects().unwrap().is_empty());
}

#[test]
fn existing_profile_is_never_adopted_or_supplemented() {
    for name in ["Mora", "个人助手"] {
        let f = Fixture::new();
        let existing = create_profile(&f, name);
        agent::prepare_preset_profiles(f.db(), &f.home, &f.layer).unwrap();
        assert_eq!(f.db().list_projects().unwrap().len(), 1);
        assert_eq!(
            f.db()
                .get_setting("agent.preset.mora.id")
                .unwrap()
                .as_deref(),
            Some("")
        );
        let retained = f
            .project_detail(&existing.project.id)
            .unwrap()
            .agent
            .unwrap();
        assert_eq!(retained.id, existing.id);
        assert_eq!(retained.files.agents.content, existing.files.agents.content);
    }
}

#[test]
fn agent_profiles_keep_independent_projects_and_survive_rename_reopen_and_reconcile() {
    let mut f = Fixture::new();
    let first = create_profile(&f, "Atlas");
    let private = f.root.join("atlas-only");
    std::fs::create_dir(&private).unwrap();
    std::fs::write(
        private.join("SKILL.md"),
        "---\nname: atlas-only\ndescription: Atlas private capability\n---\nUse only in Atlas.\n",
    )
    .unwrap();
    let source = std::fs::canonicalize(private.join("SKILL.md"))
        .unwrap()
        .to_string_lossy()
        .to_string();
    noending::skills::enable_skill_project(
        &profile_roots(&f),
        &[PathBuf::from(&first.workspace_path.canonical_path)],
        &noending::skills::source_id(&source),
        Some(&source),
    )
    .unwrap();
    let second = create_profile(&f, "Muse");
    let first_skills = noending::skills::list(
        &profile_roots(&f),
        Some(std::path::Path::new(&first.workspace_path.canonical_path)),
    );
    let second_skills = noending::skills::list(
        &profile_roots(&f),
        Some(std::path::Path::new(&second.workspace_path.canonical_path)),
    );
    assert!(first_skills
        .resources
        .iter()
        .any(|s| s.name == "atlas-only" && s.error.is_none()));
    assert!(!second_skills
        .resources
        .iter()
        .any(|s| s.name == "atlas-only"));
    assert_ne!(first.project.id, second.project.id);
    let conflict =
        project::merge_projects(f.db(), &first.project.id, &second.project.id).unwrap_err();
    assert!(conflict.to_string().contains("不能自动合并"));
    assert!(f
        .project_detail(&second.project.id)
        .unwrap()
        .agent
        .is_some());
    let root = PathBuf::from(&first.workspace_path.canonical_path);
    assert_guide_only(&root);
    std::fs::write(root.join("notes.txt"), "保留用户资料").unwrap();
    let renamed =
        project::rename_project(f.db(), &f.home, &first.project.id, "Atlas 改名").unwrap();
    assert_eq!(renamed.id, first.project.id);
    drop(f.db.take());
    f.db = Some(Db::open(&f.home.db_path).unwrap());
    let reopened = f.project_detail(&first.project.id).unwrap();
    assert_eq!(reopened.project.name, "Atlas 改名");
    let agent = reopened.agent.unwrap();
    assert_eq!(agent.id, first.id);
    assert_guide_only(&root);
    assert_eq!(agent.workspace_path_id, first.workspace_path.id);
    assert_eq!(
        std::fs::read_to_string(root.join("notes.txt")).unwrap(),
        "保留用户资料"
    );
    project::reconcile_workspace_paths(f.db(), &f.layer.projection(), usize::MAX).unwrap();
    let reconciled = f.project_detail(&first.project.id).unwrap();
    assert_eq!(
        reconciled.agent.unwrap().workspace_path_id,
        first.workspace_path.id
    );
    let sibling = PathBuf::from(&first.workspace_path.canonical_path).join("resources");
    std::fs::create_dir(&sibling).unwrap();
    project::ensure_workspace_path(
        f.db(),
        &f.layer
            .projection()
            .observer()
            .observe(sibling.to_str().unwrap()),
        f.layer.projection().policy(),
    )
    .unwrap();
    assert_eq!(
        noending::commands::project::project_cards(f.db(), f.layer.projection().policy(), &f.home)
            .unwrap()
            .iter()
            .filter(|card| card.is_agent)
            .count(),
        2
    );
}
#[test]
fn archive_repair_fills_missing_files_and_preserves_existing_content() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Curator");
    let peer = create_profile(&f, "Reviewer");
    let root = PathBuf::from(&profile.workspace_path.canonical_path);
    let guide = root.join("AGENTS.md");
    let claude_entry = root.join("CLAUDE.md");
    let guide_template = std::fs::read_to_string(&guide).unwrap();
    assert_eq!(
        guide_template,
        std::fs::read_to_string(
            PathBuf::from(&peer.workspace_path.canonical_path).join("AGENTS.md")
        )
        .unwrap()
    );
    assert_guide_only(&root);
    assert!(!root.join("ROLE.toml").exists());
    assert_eq!(
        std::fs::read_to_string(&claude_entry).unwrap(),
        "@AGENTS.md\n"
    );

    let custom_guide = "已有的自定义运行指南。\n";
    let saved = agent::update_profile(
        f.db(),
        &f.home,
        &profile.project.id,
        profile.files.agents.revision.as_deref(),
        serde_json::from_value(serde_json::json!({
            "file": "agents",
            "content": custom_guide,
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved.agents.content, custom_guide);
    assert!(agent::update_profile(
        f.db(),
        &f.home,
        &profile.project.id,
        profile.files.agents.revision.as_deref(),
        agent::AgentPatch::Agents {
            content: "过期指南".into()
        },
    )
    .is_err());
    for file in ["identity", "claude", "user", "soul", "peers", "heartbeat"] {
        assert!(
            serde_json::from_value::<agent::AgentPatch>(serde_json::json!({
                "file": file,
                "content": "不允许编辑的文件",
            }))
            .is_err()
        );
    }
    std::fs::remove_file(&claude_entry).unwrap();
    let prepared = agent::prepare_profile_files(f.db(), &f.home, &profile.project.id).unwrap();
    assert_guide_only(&root);
    assert_eq!(std::fs::read_to_string(&guide).unwrap(), custom_guide);
    assert_eq!(prepared.agents.revision, saved.agents.revision);
    std::fs::remove_file(&guide).unwrap();
    agent::prepare_profile_files(f.db(), &f.home, &profile.project.id).unwrap();
    assert_eq!(std::fs::read_to_string(&guide).unwrap(), guide_template);
    assert!(!root.join("ROLE.toml").exists());
    assert_guide_only(&root);
}

#[test]
fn retired_identity_cannot_affect_rename_or_repair() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Initial");
    let root = PathBuf::from(&profile.workspace_path.canonical_path);
    let path = root.join("IDENTITY.md");
    std::fs::create_dir(&path).unwrap();
    std::fs::write(root.join("USER.md"), "自留资料").unwrap();
    let renamed = project::rename_project(f.db(), &f.home, &profile.project.id, "Renamed").unwrap();
    assert_eq!(renamed.name, "Renamed");
    let detail = f
        .project_detail(&profile.project.id)
        .unwrap()
        .agent
        .unwrap();
    assert_eq!(detail.id, profile.id);
    let repaired = agent::prepare_profile_files(f.db(), &f.home, &profile.project.id).unwrap();
    assert_eq!(repaired.agents.revision, profile.files.agents.revision);
    assert!(path.is_dir());
    assert_eq!(
        std::fs::read_to_string(root.join("USER.md")).unwrap(),
        "自留资料"
    );
    assert!(agent::board_profiles(f.db(), &f.home).unwrap()[0]
        .warning
        .is_none());
}

#[test]
fn agent_project_uses_one_identity_for_all_registered_directories() {
    use noending::domain::AgentTool;

    let f = Fixture::new();
    let profile = create_profile(&f, "Coordinator");
    let sid = profile_session(&f, &profile, "project-session");
    let alternate_session = f
        .db()
        .upsert_logical_session_unchecked(
            AgentTool::Pi,
            "second-archive-session",
            None,
            Some(&profile.workspace_path.canonical_path),
            Some(&profile.workspace_path.id),
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    assert_ne!(sid, alternate_session);
    let ordinary = tempfile::tempdir().unwrap();
    let additional_dir = ordinary.path().join("additional-workspace");
    std::fs::create_dir(&additional_dir).unwrap();
    let projection = f.layer.projection();
    let additional_path = project::ensure_workspace_path(
        f.db(),
        &projection
            .observer()
            .observe(additional_dir.to_str().unwrap()),
        projection.policy(),
    )
    .unwrap();
    let merged =
        project::merge_projects(f.db(), &profile.project.id, &additional_path.project_id).unwrap();
    assert_eq!(merged.survivor, profile.project.id);
    let archive = f
        .project_detail(&profile.project.id)
        .unwrap()
        .agent
        .unwrap();
    let other_session = f
        .db()
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "additional-directory-session",
            None,
            Some(&additional_path.canonical_path),
            Some(&additional_path.id),
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let _desktop = support::session_desktop(&f.home, &[&sid, &other_session]);
    let mut client =
        support::mcp::Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, &sid);
    let mut resolve = |path: &str| {
        let result = client.ok("project_resolve", serde_json::json!({"path":path}));
        assert_eq!(result["project"]["id"], profile.project.id);
        result
    };
    let resolved = resolve(&profile.workspace_path.canonical_path);
    assert_eq!(resolved["agent"]["id"], archive.id.to_string());
    assert_ne!(resolved["agent"]["id"], profile.project.id);
    assert_eq!(
        resolved["agent"]["archive_directory"],
        profile.workspace_path.canonical_path
    );
    assert_eq!(
        resolve(&additional_path.canonical_path)["agent"],
        resolved["agent"]
    );

    let mut member =
        support::mcp::Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, &other_session);
    let perms = member.ok("session_permissions", serde_json::json!({}));
    assert_eq!(perms["agent_id"], archive.id.to_string(), "{perms:?}");
    let who = member.ok("agent_get", serde_json::json!({}));
    assert_eq!(who["id"], archive.id.to_string());
    assert_eq!(perms["agent_id"], who["id"]);
    assert_eq!(perms["agent_session_start"], true);
    assert_eq!(perms["own_session_resume"], true);
    assert_eq!(perms["supports_instruction"], true);
    assert_eq!(perms["supports_auto_assign"], false);
    let card = client.ok("agent_get", serde_json::json!({"id":who["id"]}));
    assert!(card["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["session_id"] == other_session));

    let no_cwd = f
        .db()
        .upsert_logical_session_unchecked(
            AgentTool::Codex,
            "native-no-cwd",
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let unassigned = f.db().get_session(&no_cwd).unwrap().unwrap();
    assert!(unassigned.project_id.is_none());
    assert_eq!(
        f.project_detail(&profile.project.id)
            .unwrap()
            .sessions
            .into_iter()
            .map(|s| s.id)
            .collect::<std::collections::BTreeSet<_>>(),
        [
            sid.clone(),
            alternate_session.clone(),
            other_session.clone()
        ]
        .into_iter()
        .collect()
    );
}

#[test]
fn agent_project_with_an_archived_session_cannot_be_deleted() {
    let f = Fixture::new();
    let first = create_profile(&f, "Alpha");
    let session = profile_session(&f, &first, "role-session");
    noending::lifecycle::archive_session(f.db(), &session).unwrap();
    project::set_project_archived(f.db(), &first.project.id, true).unwrap();
    let projection = f.layer.projection();
    let error = project::delete_project_permanently(
        f.db(),
        &first.project.id,
        projection.policy(),
        Some(&f.home),
    )
    .unwrap_err();
    assert!(error.to_string().contains("仍有关联会话"));
    assert!(PathBuf::from(&first.workspace_path.canonical_path)
        .join("AGENTS.md")
        .is_file());
}

#[test]
fn creating_a_profile_never_installs_or_links_plugin_skills() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Native skills");
    let root = PathBuf::from(&profile.workspace_path.canonical_path);
    assert!(root.join("AGENTS.md").is_file());
    for dir in [".agents", ".claude", ".workbuddy"] {
        assert!(!root.join(dir).join("skills").exists());
    }
    assert!(noending::skills::load_skill_registry(f.db())
        .unwrap()
        .sources
        .is_empty());
}

#[test]
fn missing_generated_working_directory_can_be_recovered_while_the_profile_exists() {
    let f = Fixture::new();
    let p = create_profile(&f, "Retained role");
    std::fs::remove_dir_all(&p.workspace_path.canonical_path).unwrap();
    project::reconcile_workspace_paths(f.db(), &f.layer.projection(), usize::MAX).unwrap();
    let before = project::project_detail(
        f.db(),
        &p.project.id,
        f.layer.projection().policy(),
        &f.home,
    )
    .unwrap()
    .unwrap();
    assert!(!before.workspace_paths[0].exists);
    assert!(before.cleanable_missing_path_ids.is_empty());
    assert_eq!(
        project::clean_missing_project_paths(f.db(), &p.project.id).unwrap(),
        0
    );
    assert!(f
        .db()
        .get_workspace_path(&p.workspace_path.id)
        .unwrap()
        .is_some());
    agent::prepare_profile_files(f.db(), &f.home, &p.project.id).unwrap();
    assert!(
        f.db()
            .get_workspace_path(&p.workspace_path.id)
            .unwrap()
            .unwrap()
            .exists
    );
    assert!(std::path::Path::new(&p.workspace_path.canonical_path)
        .join("AGENTS.md")
        .is_file());
}

#[test]
fn agent_project_archive_is_shared_and_deleting_it_removes_only_the_owned_directory() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Curator");
    let peer = create_profile(&f, "Reviewer");
    let project_id = &profile.project.id;
    let projection = f.layer.projection();
    let policy = projection.policy();
    let directory = PathBuf::from(&profile.workspace_path.canonical_path);
    let notes = directory.join("notes.md");
    std::fs::write(&notes, "role notes").unwrap();
    let ordinary_dir = f.root.join("project");
    std::fs::create_dir(&ordinary_dir).unwrap();
    std::fs::write(ordinary_dir.join("keep.txt"), "ordinary data").unwrap();
    let ordinary_path = project::ensure_workspace_path(
        f.db(),
        &projection
            .observer()
            .observe(ordinary_dir.to_str().unwrap()),
        policy,
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&ordinary_dir, directory.join("linked-project")).unwrap();
    #[cfg(windows)]
    junction::create(&ordinary_dir, directory.join("linked-project")).unwrap();

    let cards = noending::commands::project::project_cards(f.db(), policy, &f.home).unwrap();
    assert!(cards
        .iter()
        .any(|card| card.id == *project_id && card.is_agent));
    assert!(cards
        .iter()
        .any(|card| card.id == ordinary_path.project_id && !card.is_agent));
    let detail = project::project_detail(f.db(), project_id, policy, &f.home)
        .unwrap()
        .unwrap();
    assert_eq!(
        detail.agent.unwrap().workspace_path_id,
        profile.workspace_path.id
    );
    assert!(detail.purpose.is_none());
    project::set_project_archived(f.db(), project_id, true).unwrap();
    assert_eq!(
        f.project_detail(project_id).unwrap().project.visibility,
        "archived"
    );
    assert!(notes.is_file());
    project::set_project_archived(f.db(), project_id, false).unwrap();
    assert_eq!(
        f.project_detail(project_id).unwrap().project.visibility,
        "normal"
    );
    project::set_project_archived(f.db(), project_id, true).unwrap();
    f.db()
        .write()
        .execute_batch(
            "CREATE TEMP TRIGGER refuse_project_removal BEFORE DELETE ON projects
         BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        )
        .unwrap();
    assert!(
        project::delete_project_permanently(f.db(), project_id, policy, Some(&f.home)).is_err()
    );
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "role notes");
    assert!(f
        .project_detail(&profile.project.id)
        .unwrap()
        .agent
        .is_some());
    f.db()
        .write()
        .execute_batch("DROP TRIGGER refuse_project_removal")
        .unwrap();
    let removed =
        project::delete_project_permanently(f.db(), project_id, policy, Some(&f.home)).unwrap();
    assert!(removed.warnings.is_empty());
    assert!(!directory.exists());

    assert!(f.db().get_project(project_id).unwrap().is_none());
    assert!(PathBuf::from(&peer.workspace_path.canonical_path).is_dir());
    assert_eq!(
        std::fs::read_to_string(ordinary_dir.join("keep.txt")).unwrap(),
        "ordinary data"
    );
}

#[test]
fn agent_deletion_rejects_a_replaced_working_directory_without_touching_its_target() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Coordinator");
    let directory = PathBuf::from(&profile.workspace_path.canonical_path);
    let moved = directory.with_extension("moved");
    std::fs::rename(&directory, &moved).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&moved, &directory).unwrap();
    #[cfg(windows)]
    junction::create(&moved, &directory).unwrap();
    project::set_project_archived(f.db(), &profile.project.id, true).unwrap();
    let error = project::delete_project_permanently(
        f.db(),
        &profile.project.id,
        f.layer.projection().policy(),
        Some(&f.home),
    )
    .unwrap_err();
    assert!(error.to_string().contains("已被替换"));
    assert!(moved.join("AGENTS.md").is_file());
    assert!(f
        .project_detail(&profile.project.id)
        .unwrap()
        .agent
        .is_some());
}

#[test]
fn mcp_worktree_session_uses_the_archive_identity_and_loses_access_when_detached() {
    use serde_json::json;
    let f = Fixture::new();
    let profile = create_profile(&f, "Maintainer");
    let root = &profile.workspace_path.canonical_path;
    let temp = tempfile::tempdir().unwrap();
    let external = temp.path().join("checkout");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", temp.path().join("empty-config"))
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["commit", "--allow-empty", "-qm", "fixture"]);
    git(&["worktree", "add", "--detach", external.to_str().unwrap()]);
    f.layer
        .projection()
        .reconcile_workspace_path(f.db(), &profile.workspace_path.id)
        .unwrap();
    let detail = f.project_detail(&profile.project.id).unwrap();
    let checkout = detail
        .workspace_paths
        .iter()
        .find(|p| p.git_kind.as_deref() == Some("linked"))
        .unwrap();
    assert_eq!(checkout.project_id, profile.project.id);
    let caller = f
        .db()
        .upsert_logical_session_unchecked(
            noending::domain::AgentTool::Codex,
            "from-worktree",
            None,
            Some(&checkout.canonical_path),
            Some(&checkout.id),
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let _desktop = support::session_desktop(&f.home, &[&caller]);
    let mut client =
        support::mcp::Client::for_session(env!("CARGO_BIN_EXE_ne"), &f.home.root, &caller);
    assert_eq!(
        client.ok("session_identity", json!({}))["session_id"],
        caller
    );
    assert_eq!(
        client.ok("agent_get", json!({}))["id"],
        profile.id.to_string()
    );
    let access = client.ok("session_permissions", json!({}));
    assert_eq!(access["agent_session_start"], true);
    assert_eq!(access["supports_instruction"], true);
    let resolved = client.ok("project_resolve", json!({"path":checkout.canonical_path}));
    assert_eq!(resolved["agent"]["archive_directory"], *root);
    git(&["worktree", "remove", external.to_str().unwrap()]);
    std::fs::create_dir(&external).unwrap();
    assert_eq!(
        client.call("agent_get", json!({}))["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        client.ok("session_permissions", json!({}))["agent_session_start"],
        false
    );
}
