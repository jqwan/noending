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
    let project = agent::create_profile_with_roots(
        f.db(),
        &f.home,
        &f.layer,
        noending::agent::AgentCreate {
            name: name.into(),
            soul_md: Some(format!("角色代号：{name}")),
            template: None,
        },
        &profile_roots(f),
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
    let roots = profile_roots(&f);
    let name = "验收模板";
    let input = agent::AgentTemplateInput {
        name: name.into(),
        documents: agent::AgentTemplateDocuments {
            agents: Some("# 运行指南\n\n只执行已确认的验收工作。\n".into()),
            soul: Some("只基于证据作判断。\n".into()),
            heartbeat: Some("复查到期的验收。\n".into()),
            user: Some("用户喜欢先看验收结果。\n".into()),
            peers: Some("和宁协作时，先核对复现条件。\n".into()),
            specialty: Some("发布验收".into()),
        },
    };
    let template = agent::save_agent_template(&f.home, input.clone(), None).unwrap();
    let listed = agent::list_agent_templates(&f.home).unwrap();
    let listed = &listed.templates[0];
    assert_eq!(listed.version.revision, template.version.revision);
    assert_eq!(listed.input.documents.user, input.documents.user);
    assert_eq!(listed.input.documents.peers, input.documents.peers);

    let create = |version| {
        agent::create_profile_with_roots(
            f.db(),
            &f.home,
            &f.layer,
            agent::AgentCreate {
                name: "验收员".into(),
                soul_md: None,
                template: Some(version),
            },
            &roots,
        )
    };
    let project = create(listed.version.clone()).unwrap();
    let detail = f.project_detail(&project.id).unwrap();
    let profile = detail.agent.unwrap();
    assert_ne!(profile.id, template.version.id);
    let root = std::path::Path::new(&detail.workspace_paths[0].canonical_path);
    for (filename, content) in [
        ("AGENTS.md", input.documents.agents),
        ("SOUL.md", input.documents.soul),
        ("HEARTBEAT.md", input.documents.heartbeat),
        ("USER.md", input.documents.user),
        ("PEERS.md", input.documents.peers),
    ] {
        assert_eq!(
            std::fs::read_to_string(root.join(filename)).unwrap(),
            content.unwrap()
        );
    }
    let identity = std::fs::read_to_string(root.join("IDENTITY.md")).unwrap();
    assert!(identity.contains(&profile.id.to_string()));
    assert!(identity.contains("验收员"));
    assert!(!identity.contains("## 简介"));
    assert!(identity.contains("- 职业专长：发布验收\n"));
    assert_eq!(profile.files.specialty, "发布验收");
    assert_eq!(
        agent::board_profiles(f.db(), &f.home).unwrap()[0].specialty,
        "发布验收"
    );
    assert!(!root.join("INTRO.md").exists());

    let mut edited = listed.input.clone();
    edited.documents.specialty = Some("新版专长".into());
    let updated =
        agent::save_agent_template(&f.home, edited, Some(listed.version.clone())).unwrap();
    assert!(create(listed.version.clone()).is_err());
    assert_eq!(f.db().list_projects().unwrap().len(), 1);
    let current = f.project_detail(&project.id).unwrap().agent.unwrap().files;
    assert_eq!(current.specialty, "发布验收");
    let replacement = "我也可以帮助复查发布手册。";
    let other = agent::save_agent_template(
        &f.home,
        agent::AgentTemplateInput {
            name: "发布手册模板".into(),
            documents: agent::AgentTemplateDocuments {
                specialty: Some(replacement.into()),
                ..Default::default()
            },
        },
        None,
    )
    .unwrap();
    let catalog = agent::list_agent_templates(&f.home).unwrap();
    let other = catalog
        .templates
        .iter()
        .find(|item| item.version.id == other.version.id)
        .unwrap();
    assert!(other.input.documents.soul.is_none());
    let version = current.card.revision.as_deref();
    assert!(agent::update_profile(
        f.db(),
        &f.home,
        &project.id,
        version,
        agent::AgentPatch::Card {
            specialty: "字".repeat(81),
        }
    )
    .is_err());
    let restored = agent::update_profile(
        f.db(),
        &f.home,
        &project.id,
        version,
        agent::AgentPatch::Card {
            specialty: other.input.documents.specialty.clone().unwrap(),
        },
    )
    .unwrap();
    assert_eq!(restored.specialty, replacement);
    assert_eq!(restored.agents.revision, current.agents.revision);
    assert_eq!(restored.heartbeat.revision, current.heartbeat.revision);
    assert_eq!(restored.soul.revision, current.soul.revision);
    assert_eq!(restored.user.revision, current.user.revision);
    assert_eq!(restored.peers.revision, current.peers.revision);
    assert!(agent::delete_agent_template(&f.home, listed.version.clone()).is_err());
    agent::delete_agent_template(&f.home, updated.version).unwrap();
    agent::delete_agent_template(&f.home, other.version.clone()).unwrap();
    assert!(agent::list_agent_templates(&f.home)
        .unwrap()
        .templates
        .is_empty());
    assert!(std::fs::read_to_string(root.join("IDENTITY.md"))
        .unwrap()
        .contains(replacement));
    assert!(!root.join("INTRO.md").exists());
}

#[test]
fn mora_template_is_seeded_once_from_shipped_archive_without_private_impressions() {
    let f = Fixture::new();
    let prepare = || agent::prepare_preset_agent_templates(&f.home).unwrap();
    prepare();
    let catalog = agent::list_agent_templates(&f.home).unwrap();
    assert_eq!(
        catalog
            .templates
            .iter()
            .map(|t| t.input.name.as_str())
            .collect::<Vec<_>>(),
        ["Mora"]
    );
    for template in &catalog.templates {
        let docs = &template.input.documents;
        assert!(docs.specialty.as_deref().is_some_and(|s| !s.is_empty()));
        assert!(docs.soul.is_none());
        assert!(docs.user.is_none());
        assert!(docs.peers.is_none());
    }
    let mora = || {
        agent::list_agent_templates(&f.home)
            .unwrap()
            .templates
            .into_iter()
            .find(|t| t.input.name == "Mora")
            .unwrap()
    };
    let template = mora();
    let default_guide = include_str!("../src/agent/templates/AGENTS.md");
    assert_eq!(
        template.input.documents.agents.as_deref(),
        Some(default_guide)
    );
    let heartbeat = template.input.documents.heartbeat.as_deref().unwrap();
    assert!(heartbeat.starts_with(include_str!("../src/agent/templates/HEARTBEAT.md")));
    assert!(heartbeat.contains("交接处"));
    let distinct = catalog
        .templates
        .iter()
        .map(|t| t.input.documents.heartbeat.as_deref().unwrap())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(distinct.len(), 1);
    assert!(template.input.documents.user.is_none());

    let mut input = template.input;
    input.documents.soul = Some("用户修改过的模板。".into());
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
    assert_eq!(current.input.documents.soul, edited.input.documents.soul);
    let mut input = current.input;
    input.documents.agents = None;
    input.documents.specialty = None;
    let cleared = agent::save_agent_template(&f.home, input, Some(current.version)).unwrap();
    prepare();
    let current = mora();
    assert_eq!(current.version.revision, cleared.version.revision);
    assert!(current.input.documents.agents.is_none());
    assert!(current.input.documents.specialty.is_none());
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
    let roots = profile_roots(&f);
    let prepare = || agent::prepare_preset_profiles(f.db(), &f.home, &f.layer, &roots).unwrap();
    std::thread::scope(|threads| {
        threads.spawn(&prepare);
        prepare();
    });
    let projects = f.db().list_projects().unwrap();
    assert_eq!(projects.len(), 1);
    let p = &projects[0];
    assert_eq!(p.name, "Mora");
    let profile = f.project_detail(&p.id).unwrap().agent.unwrap();
    assert_eq!(profile.files.soul.state, "missing");
    assert_eq!(profile.files.user.state, "missing");
    assert_eq!(profile.files.peers.state, "missing");
    assert!(!profile.files.identity.contains("职位"));
    assert!(!profile.files.agents.content.contains("任命"));
    assert!(profile.files.heartbeat.content.contains("未结任务"));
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
    agent::prepare_preset_profiles(&reopened, &f.home, &f.layer, &roots).unwrap();
    assert!(reopened.list_projects().unwrap().is_empty());
}

#[test]
fn existing_profile_is_never_adopted_or_supplemented() {
    for name in ["Mora", "个人助手"] {
        let f = Fixture::new();
        let existing = create_profile(&f, name);
        agent::prepare_preset_profiles(f.db(), &f.home, &f.layer, &profile_roots(&f)).unwrap();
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
        assert_eq!(retained.files.soul.content, existing.files.soul.content);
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
    let identity_path = root.join("IDENTITY.md");
    let identity_id = f
        .project_detail(&first.project.id)
        .unwrap()
        .agent
        .unwrap()
        .id;
    assert_eq!(
        std::fs::read_to_string(&identity_path).unwrap(),
        format!("# Atlas\n\n- 智能体 ID：`{identity_id}`\n")
    );
    std::fs::write(root.join("notes.txt"), "保留用户资料").unwrap();
    let renamed =
        project::rename_project(f.db(), &f.home, &first.project.id, "Atlas 改名").unwrap();
    assert_eq!(renamed.id, first.project.id);
    drop(f.db.take());
    f.db = Some(Db::open(&f.home.db_path).unwrap());
    let reopened = f.project_detail(&first.project.id).unwrap();
    assert_eq!(reopened.project.name, "Atlas 改名");
    let agent = reopened.agent.unwrap();
    assert_eq!(agent.id, identity_id);
    assert_eq!(
        std::fs::read_to_string(&identity_path).unwrap(),
        format!("# Atlas 改名\n\n- 智能体 ID：`{identity_id}`\n")
    );
    assert_eq!(agent.files.soul.content, "角色代号：Atlas");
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
fn card_migration_and_contact_lifecycle_preserve_text_and_reject_invalid_replacements() {
    let f = Fixture::new();
    let owner = create_profile(&f, "A");
    let two = profile_session(&f, &owner, "two");
    let root = PathBuf::from(&owner.workspace_path.canonical_path);
    let path = root.join("IDENTITY.md");
    let id = f
        .project_detail(&owner.project.id)
        .unwrap()
        .agent
        .unwrap()
        .id;
    let text = "## 个人简介\r\n\r\n让我来。\r\n";
    std::fs::write(&path, format!("# 身份\n\n- 名称：A\n- 智能体 ID：`{id}`\n")).unwrap();
    std::fs::write(root.join("INTRO.md"), text).unwrap();
    let repair = || agent::prepare_profile_files(f.db(), &f.home, &owner.project.id).unwrap();
    let old = repair();
    assert!(!old.identity.contains(text));
    assert!(old.specialty.is_empty());
    assert!(!old.identity.contains("联系会话"));
    assert_eq!(
        std::fs::read_to_string(root.join("INTRO.md")).unwrap(),
        text
    );
    assert_eq!(old.card.revision, repair().card.revision);
    let update = || {
        agent::update_profile(
            f.db(),
            &f.home,
            &owner.project.id,
            old.card.revision.as_deref(),
            agent::AgentPatch::Card {
                specialty: "  跨平台测试  ".into(),
            },
        )
    };
    let ready = update().unwrap();
    assert_eq!(ready.specialty, "跨平台测试");
    assert!(update().is_err());
    assert!(
        serde_json::from_value::<agent::AgentPatch>(serde_json::json!({
            "file":"card","specialty":"改写","contacts":[]
        }))
        .is_err()
    );
    project::rename_project(f.db(), &f.home, &owner.project.id, "新名字").unwrap();
    let next = repair();
    assert!(next.identity.starts_with("# 新名字"));
    assert_eq!(next.specialty, "跨平台测试");
    assert!(!next.identity.contains("## 简介"));
    assert!(!next.identity.contains("联系会话"));
    // Simulate a pre-card desktop opening this profile and overwriting its file.
    std::fs::write(
        &path,
        format!("# 身份\n\n- 名称：新名字\n- 智能体 ID：`{id}`\n"),
    )
    .unwrap();
    let recovered = repair();
    assert_eq!(recovered.identity, next.identity);
    noending::lifecycle::archive_session(f.db(), &two).unwrap();
    assert_eq!(repair().card.revision, recovered.card.revision);
    noending::lifecycle::restore_session(f.db(), &two).unwrap();
    assert_eq!(repair().card.revision, recovered.card.revision);
    std::fs::write(root.join("INTRO.md"), "不能覆盖名片").unwrap();
    assert!(!repair().identity.contains("不能覆盖名片"));
    assert_eq!(
        std::fs::read_to_string(root.join("INTRO.md")).unwrap(),
        "不能覆盖名片"
    );
    std::fs::write(&path, "已损坏的手写文件").unwrap();
    assert!(agent::prepare_profile_files(f.db(), &f.home, &owner.project.id).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "已损坏的手写文件");
}

#[test]
fn archive_repair_fills_missing_files_and_preserves_existing_content() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Curator");
    let peer = create_profile(&f, "Reviewer");
    let root = PathBuf::from(&profile.workspace_path.canonical_path);
    let guide = root.join("AGENTS.md");
    let identity = root.join("IDENTITY.md");
    let heartbeat = root.join("HEARTBEAT.md");
    let expected_identity = std::fs::read_to_string(&identity).unwrap();
    let expected_heartbeat = std::fs::read_to_string(&heartbeat).unwrap();
    let claude_entry = root.join("CLAUDE.md");
    let guide_template = std::fs::read_to_string(&guide).unwrap();
    assert_eq!(
        guide_template,
        std::fs::read_to_string(
            PathBuf::from(&peer.workspace_path.canonical_path).join("AGENTS.md")
        )
        .unwrap()
    );
    assert_eq!(profile.files.soul.content, "角色代号：Curator");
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
    for file in ["identity", "claude"] {
        assert!(
            serde_json::from_value::<agent::AgentPatch>(serde_json::json!({
                "file": file,
                "content": "不允许编辑的文件",
            }))
            .is_err()
        );
    }
    std::fs::remove_file(&claude_entry).unwrap();
    std::fs::remove_file(&identity).unwrap();
    std::fs::remove_file(&heartbeat).unwrap();
    let prepared = agent::prepare_profile_files(f.db(), &f.home, &profile.project.id).unwrap();
    assert_eq!(
        std::fs::read_to_string(&identity).unwrap(),
        expected_identity
    );
    assert_eq!(
        std::fs::read_to_string(&heartbeat).unwrap(),
        expected_heartbeat
    );
    assert_eq!(
        std::fs::read_to_string(&claude_entry).unwrap(),
        "@AGENTS.md\n"
    );
    assert_eq!(std::fs::read_to_string(&guide).unwrap(), custom_guide);
    assert_eq!(prepared.agents.revision, saved.agents.revision);
    std::fs::remove_file(&guide).unwrap();
    agent::prepare_profile_files(f.db(), &f.home, &profile.project.id).unwrap();
    assert_eq!(std::fs::read_to_string(&guide).unwrap(), guide_template);
    assert!(!root.join("ROLE.toml").exists());
    assert_eq!(prepared.soul.revision, profile.files.soul.revision);

    std::fs::write(root.join("SOUL.md"), "外部更新自我定义").unwrap();
    assert!(agent::update_profile(
        f.db(),
        &f.home,
        &profile.project.id,
        prepared.soul.revision.as_deref(),
        agent::AgentPatch::Soul {
            content: "过期草稿".into()
        },
    )
    .is_err());
    let repaired = agent::prepare_profile_files(f.db(), &f.home, &profile.project.id).unwrap();
    assert_eq!(repaired.soul.content, "外部更新自我定义");
}

#[test]
fn an_identity_write_failure_rolls_back_the_rename() {
    let f = Fixture::new();
    let profile = create_profile(&f, "原名称");
    let identity = PathBuf::from(&profile.workspace_path.canonical_path).join("IDENTITY.md");
    std::fs::remove_file(&identity).unwrap();
    std::fs::create_dir(&identity).unwrap();

    let error =
        project::rename_project(f.db(), &f.home, &profile.project.id, "新名称").unwrap_err();
    assert!(error.to_string().contains("IDENTITY.md"));
    assert_eq!(
        f.db()
            .get_project(&profile.project.id)
            .unwrap()
            .unwrap()
            .name,
        "原名称"
    );
    assert!(identity.is_dir());
}

#[test]
fn archive_edits_preserve_agent_written_documents_and_check_revisions() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Curator");
    let project_id = &profile.project.id;
    let root = PathBuf::from(&profile.workspace_path.canonical_path);
    let user_path = root.join("USER.md");
    let intro_path = root.join("INTRO.md");
    let heartbeat_path = root.join("HEARTBEAT.md");
    let personal_index = root.join("personal/README.md");
    assert_eq!(
        std::fs::read_to_string(&personal_index).unwrap(),
        include_str!("../src/agent/templates/personal/README.md")
    );
    let experience = root.join("personal/EXPERIENCE.md");
    assert!(experience.is_file());
    std::fs::remove_file(&experience).unwrap();
    std::fs::write(&personal_index, "- 随手记.md\n").unwrap();
    assert_eq!(profile.files.user.state, "missing");
    assert_eq!(profile.files.card.state, "current");
    let prepared = agent::prepare_profile_files(f.db(), &f.home, project_id).unwrap();
    assert!(!experience.exists());
    assert_eq!(prepared.user.state, "missing");
    assert_eq!(prepared.card.state, "current");
    assert!(!user_path.exists());
    assert!(!intro_path.exists());
    assert_eq!(
        std::fs::read_to_string(&personal_index).unwrap(),
        "- 随手记.md\n"
    );

    let impressions = "用户多次先问交付结论，再追问风险。\n";
    let heartbeat = "# 心跳\n\n- 复查待验收的发布任务。\n";
    let created = agent::update_profile(
        f.db(),
        &f.home,
        project_id,
        None,
        serde_json::from_value(serde_json::json!({ "file": "user", "content": impressions }))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(created.user.content, impressions);
    assert_eq!(std::fs::read_to_string(&user_path).unwrap(), impressions);

    let external_impressions = "用户希望先看到验收结论。\n";
    std::fs::write(&user_path, external_impressions).unwrap();
    for revision in [None, created.user.revision.as_deref()] {
        let error = agent::update_profile(
            f.db(),
            &f.home,
            project_id,
            revision,
            agent::AgentPatch::User {
                content: "过期草稿".into(),
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("USER.md 已变化"));
    }
    assert_eq!(
        std::fs::read_to_string(&user_path).unwrap(),
        external_impressions
    );
    let saved = agent::update_profile(
        f.db(),
        &f.home,
        project_id,
        prepared.heartbeat.revision.as_deref(),
        serde_json::from_value(serde_json::json!({ "file": "heartbeat", "content": heartbeat }))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved.heartbeat.content, heartbeat);
    assert_eq!(std::fs::read_to_string(&heartbeat_path).unwrap(), heartbeat);
    let external_heartbeat = "# 心跳\n\n- 检查用户已确认的上线窗口。\n";
    std::fs::write(&heartbeat_path, external_heartbeat).unwrap();
    assert!(agent::update_profile(
        f.db(),
        &f.home,
        project_id,
        saved.heartbeat.revision.as_deref(),
        agent::AgentPatch::Heartbeat {
            content: heartbeat.into(),
        },
    )
    .is_err());
    let files = f.project_detail(project_id).unwrap().agent.unwrap().files;
    assert_eq!(files.user.state, "current");
    assert_eq!(files.user.content, external_impressions);
    assert_eq!(files.card.state, "current");
    assert_eq!(files.heartbeat.content, external_heartbeat);
    let prepared = agent::prepare_profile_files(f.db(), &f.home, project_id).unwrap();
    assert_eq!(prepared.user.revision, files.user.revision);
    assert_eq!(prepared.card.revision, files.card.revision);
    assert_eq!(prepared.heartbeat.revision, files.heartbeat.revision);
    assert_eq!(prepared.user.content, external_impressions);
    assert!(!intro_path.exists());
    assert!(!files.identity.contains("## 简介"));
    assert_eq!(
        std::fs::read_to_string(&heartbeat_path).unwrap(),
        external_heartbeat
    );
}

#[test]
fn peer_impressions_are_private_and_revisioned_independently_from_user_impressions() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Curator");
    let project = &profile.project.id;
    let root = PathBuf::from(&profile.workspace_path.canonical_path);
    let user = root.join("USER.md");
    let peers = root.join("PEERS.md");
    let user_text = "# 用户印象\r\n\r\n请先给出验收结论。\r\n";
    std::fs::write(&user, user_text).unwrap();
    let repair = || agent::prepare_profile_files(f.db(), &f.home, project).unwrap();
    let initial = repair();
    assert_eq!(initial.peers.state, "missing");
    assert!(!peers.exists());
    let write = |revision: Option<&str>, content: &str| {
        agent::update_profile(
            f.db(),
            &f.home,
            project,
            revision,
            serde_json::from_value(serde_json::json!({"file": "peers", "content": content}))
                .unwrap(),
        )
    };
    let first = write(None, "待核对的观察").unwrap();
    assert_eq!(first.peers.state, "current");
    assert_eq!(first.user.revision, initial.user.revision);
    let revision = first.peers.revision.as_deref().unwrap();
    let edited = write(Some(revision), "协作时请先准备复现步骤。").unwrap();
    assert_ne!(edited.peers.revision, first.peers.revision);
    for stale in [None, Some(revision), initial.user.revision.as_deref()] {
        let error = write(stale, "过期草稿").unwrap_err();
        assert!(error.to_string().contains("PEERS.md 已变化"));
    }
    let current = repair();
    assert_eq!(current.peers.revision, edited.peers.revision);
    assert_eq!(current.peers.content, "协作时请先准备复现步骤。");
    assert_eq!(
        std::fs::read_to_string(&peers).unwrap(),
        current.peers.content
    );
    assert_eq!(std::fs::read_to_string(&user).unwrap(), user_text);
    assert_eq!(current.user.revision, initial.user.revision);
    assert_eq!(current.card.revision, initial.card.revision);
    assert!(!current.identity.contains(&current.peers.content));
    let board = serde_json::to_string(&agent::board_profiles(f.db(), &f.home).unwrap()).unwrap();
    assert!(!board.contains(&current.peers.content));

    #[cfg(unix)]
    {
        std::fs::remove_file(&peers).unwrap();
        std::os::unix::fs::symlink(&user, &peers).unwrap();
        assert_eq!(repair().peers.state, "unavailable");
        assert!(write(initial.user.revision.as_deref(), "链接目标").is_err());
        assert!(peers.is_symlink());
        assert_eq!(std::fs::read_to_string(&user).unwrap(), user_text);
    }
}

#[test]
fn agent_project_lists_its_sessions_without_granting_identity_to_attached_paths() {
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
    let _desktop = support::session_desktop(&f.home, &[&sid]);
    let resolve = |path: &str| {
        let output = support::command_as(env!("CARGO_BIN_EXE_ne"), &sid)
            .env("NOENDING_HOME", &f.home.root)
            .args(["project", "resolve", "--path", path])
            .output()
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{value}");
        assert_eq!(value["data"]["project"]["id"], profile.project.id);
        value["data"].clone()
    };
    let resolved = resolve(&profile.workspace_path.canonical_path);
    assert_eq!(resolved["agent"]["id"], archive.id.to_string());
    assert_ne!(resolved["agent"]["id"], profile.project.id);
    assert_eq!(
        resolved["agent"]["archive_directory"],
        profile.workspace_path.canonical_path
    );
    assert!(resolve(&additional_path.canonical_path)
        .get("agent")
        .is_none());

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
fn agent_creation_prepares_native_skills_despite_a_single_agent_user_entry() {
    let f = Fixture::new();
    let roots = profile_roots(&f);
    noending::skills::prepare_noending_skill(f.db(), &f.home, &std::env::current_exe().unwrap())
        .unwrap();
    let registry = noending::skills::load_skill_registry(f.db()).unwrap();
    let source = registry
        .sources
        .iter()
        .find(|s| s.name == "noending")
        .unwrap();
    let inventory = noending::skills::list(&roots, None);
    let claude = inventory
        .locations
        .iter()
        .find(|location| {
            location.scope == "user"
                && location.agent == Some(noending::domain::AgentTool::ClaudeCode)
        })
        .unwrap();
    noending::skills::enable_skill(&roots, None, &source.id, Some(&source.path), &claude.id)
        .unwrap();
    let user_skill = roots.claude.join("skills/noending/SKILL.md");
    assert!(user_skill.is_file());
    assert!(!roots.home.join(".agents/skills/noending/SKILL.md").exists());

    let profile = create_profile(&f, "Native skills");
    let cwd = PathBuf::from(&profile.workspace_path.canonical_path);
    let shared_skill = cwd.join(".agents/skills/noending/SKILL.md");
    // This native project entry is read by both Codex and Pi.
    assert_eq!(
        std::fs::canonicalize(&shared_skill).unwrap(),
        std::fs::canonicalize(&source.path).unwrap()
    );
    assert!(cwd.join(".claude/skills/noending/SKILL.md").is_file());
    assert!(cwd.join(".workbuddy/skills/noending/SKILL.md").is_file());
    assert!(user_skill.is_file());

    noending::skills::disable_skill_project(&roots, &[cwd.clone()], &source.id).unwrap();
    agent::prepare_profile_files(f.db(), &f.home, &profile.project.id).unwrap();
    assert!(!shared_skill.exists());
    assert!(!cwd.join(".claude/skills/noending/SKILL.md").exists());
    assert!(user_skill.is_file());
    assert!(std::path::Path::new(&source.path).is_file());
}

#[test]
fn agent_failed_skill_preparation_leaves_no_published_role_or_directory() {
    let f = Fixture::new();
    let first = create_profile(&f, "Existing");
    // Simulate an explicit user uninstall of this fixture's managed Skill.
    std::fs::remove_dir_all(f.home.root.join("skills/noending")).unwrap();
    let failure = agent::create_profile_with_roots(
        f.db(),
        &f.home,
        &f.layer,
        agent::AgentCreate {
            name: "Unpublished".into(),
            soul_md: None,
            template: None,
        },
        &profile_roots(&f),
    );
    assert!(failure.is_err());
    let projects = f.db().list_projects().unwrap();
    assert_eq!(
        projects
            .iter()
            .map(|project| project.id.as_str())
            .collect::<Vec<_>>(),
        [first.project.id.as_str()]
    );
    let published = std::fs::read_dir(agent::directory(&f.home))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(
        published,
        [PathBuf::from(&first.workspace_path.canonical_path)
            .file_name()
            .unwrap()
            .to_os_string()]
    );
    assert!(!std::fs::read_dir(&f.home.runtime_dir)
        .unwrap()
        .any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("agent-create-")));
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
