//! Agent profiles share the normal project lifecycle.
use noending::{
    agent,
    domain::{Project, WorkspacePath},
    storage::{new_id, Db},
    workspace::{home::NoEndingHome, project, wiring::WorkspaceLayer},
};
use noending_lib as noending;
use sha2::{Digest, Sha256};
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
        project::project_detail(self.db(), id, self.layer.projection().policy()).unwrap()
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

fn role_input(name: &str, prompt: &str) -> agent::RoleContent {
    agent::RoleContent {
        name: name.into(),
        description: String::new(),
        prompt: prompt.into(),
    }
}

#[test]
fn agent_template_copies_four_documents_to_new_identity_and_preserves_independent_files() {
    let f = Fixture::new();
    let roots = profile_roots(&f);
    let name = "验收模板";
    let input = agent::AgentTemplateInput {
        name: name.into(),
        documents: agent::AgentTemplateDocuments {
            soul: Some("只基于证据作判断。\n".into()),
            heartbeat: Some("复查到期的验收。\n".into()),
            user: Some("用户喜欢先看验收结果。\n".into()),
            intro: Some("我可以帮助复查交付。\n".into()),
        },
    };
    let template = agent::save_agent_template(&f.home, input.clone(), None).unwrap();
    let listed = agent::list_agent_templates(&f.home).unwrap();
    let listed = &listed.templates[0];
    assert_eq!(listed.version.revision, template.version.revision);
    assert_eq!(listed.input.documents.user, input.documents.user);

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
        ("SOUL.md", input.documents.soul),
        ("HEARTBEAT.md", input.documents.heartbeat),
        ("USER.md", input.documents.user),
        ("INTRO.md", input.documents.intro),
    ] {
        assert_eq!(
            std::fs::read_to_string(root.join(filename)).unwrap(),
            content.unwrap()
        );
    }
    let identity = std::fs::read_to_string(root.join("IDENTITY.md")).unwrap();
    assert!(identity.contains(&profile.id.to_string()));
    assert!(identity.contains("验收员"));

    let mut edited = listed.input.clone();
    edited.documents.intro = Some("这是原模板的新版自我展示。".into());
    let updated =
        agent::save_agent_template(&f.home, edited, Some(listed.version.clone())).unwrap();
    assert!(create(listed.version.clone()).is_err());
    assert_eq!(f.db().list_projects().unwrap().len(), 1);
    let current = f.project_detail(&project.id).unwrap().agent.unwrap().files;
    assert_eq!(current.intro.content, "我可以帮助复查交付。\n");
    let replacement = "我也可以帮助复查发布手册。";
    let other = agent::save_agent_template(
        &f.home,
        agent::AgentTemplateInput {
            name: "发布手册模板".into(),
            documents: agent::AgentTemplateDocuments {
                intro: Some(replacement.into()),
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
    let version = current.intro.revision.as_deref();
    assert!(agent::update_profile(
        f.db(),
        &f.home,
        &project.id,
        version,
        agent::AgentPatch::Intro {
            content: "字".repeat(201)
        }
    )
    .is_err());
    let restored = agent::update_profile(
        f.db(),
        &f.home,
        &project.id,
        version,
        agent::AgentPatch::Intro {
            content: other.input.documents.intro.clone().unwrap(),
        },
    )
    .unwrap();
    assert_eq!(restored.intro.content, replacement);
    assert_eq!(restored.heartbeat.revision, current.heartbeat.revision);
    assert_eq!(restored.soul.revision, current.soul.revision);
    assert_eq!(restored.user.revision, current.user.revision);
    assert!(agent::delete_agent_template(&f.home, listed.version.clone()).is_err());
    agent::delete_agent_template(&f.home, updated.version).unwrap();
    agent::delete_agent_template(&f.home, other.version.clone()).unwrap();
    assert!(agent::list_agent_templates(&f.home)
        .unwrap()
        .templates
        .is_empty());
    assert_eq!(
        std::fs::read_to_string(root.join("INTRO.md")).unwrap(),
        replacement
    );
}

#[test]
fn mora_template_is_seeded_once_from_shipped_archive_without_user_impressions() {
    let f = Fixture::new();
    let prepare = || agent::prepare_preset_agent_templates(&f.home).unwrap();
    prepare();
    let mut catalog = agent::list_agent_templates(&f.home).unwrap();
    let template = catalog.templates.pop().unwrap();
    assert!(catalog.templates.is_empty());
    assert_eq!(template.input.name, "Mora");
    assert_eq!(
        template.input.documents.soul.as_deref(),
        Some(include_str!("../src/agent/templates/mora/SOUL.md"))
    );
    assert_eq!(
        template.input.documents.intro.as_deref(),
        Some(include_str!("../src/agent/templates/mora/INTRO.md"))
    );
    assert_eq!(
        template.input.documents.heartbeat.as_deref(),
        Some(include_str!("../src/agent/templates/HEARTBEAT.md"))
    );
    assert!(template.input.documents.user.is_none());

    let mut input = template.input;
    input.documents.soul = Some("用户修改过的模板。".into());
    let edited = agent::save_agent_template(&f.home, input, Some(template.version)).unwrap();
    prepare();
    let current = agent::list_agent_templates(&f.home)
        .unwrap()
        .templates
        .pop()
        .unwrap();
    assert_eq!(current.version.revision, edited.version.revision);
    agent::delete_agent_template(&f.home, current.version).unwrap();
    prepare();
    assert!(agent::list_agent_templates(&f.home)
        .unwrap()
        .templates
        .is_empty());
}

#[test]
fn retiring_templates_preserves_edited_and_same_named_local_templates() {
    let f = Fixture::new();
    let custom = agent::save_role_template(
        &f.home,
        agent::RoleTemplateInput {
            template_name: "项目推进与交接".into(),
            content: role_input("协调员", "保留自定义内容"),
        },
        None,
    )
    .unwrap();
    let edited_id = "e21e922f-c6cd-4bd0-84a2-5419f80011ae";
    std::fs::write(f.home.root.join(format!("role-templates/{edited_id}.toml")), format!(
        "schema_version = 1\nid = \"{edited_id}\"\ntemplate_name = \"本组交接\"\nname = \"协调员\"\nprompt = \"先查交接清单\"\n",
    )).unwrap();
    agent::retire_builtin_role_templates(&f.home).unwrap();

    let catalog = agent::list_role_templates(&f.home).unwrap();
    assert!(catalog.unreadable_templates.is_empty());
    assert_eq!(catalog.templates.len(), 2);
    assert!(catalog
        .templates
        .iter()
        .any(|template| template.version.revision == custom.version.revision));
    let edited = catalog
        .templates
        .iter()
        .find(|template| template.version.id == edited_id)
        .unwrap();
    assert_eq!(edited.content.prompt, "先查交接清单");
}

#[test]
fn preset_mora_and_workspace_steward_keep_their_identity_and_respect_deletion() {
    let f = Fixture::new();
    let roots = profile_roots(&f);
    let same_name = create_profile(&f, "Mora");
    let prepare = || agent::prepare_preset_profiles(f.db(), &f.home, &f.layer, &roots).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(&prepare);
        prepare();
    });
    let projects = f.db().list_projects().unwrap();
    assert_eq!(projects.len(), 2);
    let preset = projects
        .iter()
        .find(|p| p.id != same_name.project.id)
        .unwrap();
    assert_eq!(preset.name, "Mora");
    let detail = f.project_detail(&preset.id).unwrap();
    let profile = detail.agent.unwrap();
    assert!(profile.files.intro.content.starts_with("我是 Mora。"));
    assert!(profile.files.intro.content.trim().chars().count() <= 200);
    assert_eq!(
        profile.files.soul.content,
        include_str!("../src/agent/templates/mora/SOUL.md")
    );
    assert_eq!(profile.files.user.state, "missing");
    assert!(profile.files.heartbeat.content.contains("复查自己跟进"));
    let archive = detail
        .workspace_paths
        .iter()
        .find(|path| path.id == profile.workspace_path_id)
        .unwrap();
    let archive = std::path::Path::new(&archive.canonical_path);
    assert!(noending::skills::list(&roots, Some(archive))
        .resources
        .iter()
        .any(|skill| skill.name == "noending" && skill.error.is_none()));
    let teams = serde_json::to_value(agent::list_teams(f.db(), &f.home).unwrap()).unwrap();
    let teams = teams["teams"].as_array().unwrap();
    assert_eq!(teams.len(), 1);
    let team = &teams[0];
    assert_eq!(team["name"], "NoEnding 工作区管家");
    assert_eq!(team["project_ids"], serde_json::json!([]));
    let positions = team["positions"].as_array().unwrap();
    assert_eq!(positions.len(), 1);
    assert_eq!(positions[0]["members"], serde_json::json!([profile.id]));
    assert_eq!(positions[0]["name"], "工作区管家");
    assert_eq!(positions[0]["template"], serde_json::Value::Null);
    let team_preset = include_str!("../src/agent/templates/teams/workspace-steward.toml")
        .parse::<toml_edit::Document>()
        .unwrap();
    for field in ["description", "guidelines"] {
        assert_eq!(team[field].as_str(), team_preset["team"][field].as_str());
    }
    for field in ["description", "prompt"] {
        assert_eq!(
            positions[0][field].as_str(),
            team_preset["position"][field].as_str()
        );
    }
    assert!(agent::list_role_templates(&f.home)
        .unwrap()
        .templates
        .is_empty());

    let previous_default = "A default from an earlier build.\n";
    let previous_revision = format!("{:x}", Sha256::digest(previous_default));
    f.db()
        .set_setting(
            &format!("agent.preset.defaults.{}.SOUL.md", profile.id),
            &previous_revision,
        )
        .unwrap();
    std::fs::write(
        archive.join("SOUL.md"),
        previous_default.replace('\n', "\r\n"),
    )
    .unwrap();
    std::fs::write(archive.join("INTRO.md"), "我在这里帮你查工作记录。\n").unwrap();
    f.db().write().execute(
        "INSERT INTO projects(id,name,name_customized,created_at,updated_at) VALUES ('older','旧项目',1,'2020-01-01','2020-01-01')",
        [],
    ).unwrap();
    let merged = project::merge_projects(f.db(), &preset.id, "older").unwrap();
    assert_eq!(merged.survivor, "older");
    project::rename_project(f.db(), &f.home, &merged.survivor, "工作区助手").unwrap();
    project::set_project_archived(f.db(), &merged.survivor, true).unwrap();
    let reopened = Db::open(&f.home.db_path).unwrap();
    agent::prepare_preset_profiles(&reopened, &f.home, &f.layer, &roots).unwrap();
    let archived = reopened.get_project(&merged.survivor).unwrap().unwrap();
    assert_eq!(archived.name, "工作区助手");
    assert_eq!(archived.visibility, "archived");
    let retained = f.project_detail(&merged.survivor).unwrap().agent.unwrap();
    assert_eq!(retained.id, profile.id);
    assert_eq!(retained.files.soul.content, profile.files.soul.content);
    assert_eq!(retained.files.intro.content, "我在这里帮你查工作记录。\n");

    std::fs::remove_file(archive.join("INTRO.md")).unwrap();
    agent::prepare_preset_profiles(&reopened, &f.home, &f.layer, &roots).unwrap();
    assert!(!archive.join("INTRO.md").exists());

    agent::delete_team(
        &f.home,
        serde_json::from_value(serde_json::json!({
            "id": team["id"], "revision": team["revision"],
        }))
        .unwrap(),
    )
    .unwrap();
    project::delete_project_permanently(
        f.db(),
        &merged.survivor,
        f.layer.projection().policy(),
        Some(&f.home),
    )
    .unwrap();
    prepare();
    let remaining = f.db().list_projects().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, same_name.project.id);
    assert_eq!(
        serde_json::to_value(agent::list_teams(f.db(), &f.home).unwrap()).unwrap()["teams"],
        serde_json::json!([])
    );
}

#[test]
fn former_mom_becomes_mora_once_without_replacing_the_archive_or_creating_ned() {
    let f = Fixture::new();
    let roots = profile_roots(&f);
    let old = create_profile(&f, "mom");
    let id = f.project_detail(&old.project.id).unwrap().agent.unwrap().id;
    f.db()
        .set_setting("agent.preset.mom.id", &id.to_string())
        .unwrap();
    let namesake = create_profile(&f, "Mora");
    let archive = PathBuf::from(old.workspace_path.canonical_path);
    std::fs::write(archive.join("USER.md"), "保留现有印象").unwrap();
    let previous_intro = concat!(
        "我是 Mom。你可以带着一件反复落回自己手里的事来找我。",
        "告诉我最近一次发生了什么、你希望有人替你做到哪一步，我会把它整理成一个智能体的性格、职责和第一项试用任务。\n\n",
        "如果你已经有一个智能体，却总要纠正它同一件事，也可以带一段例子来。我们一起找出它在哪一步理解错了，再改那一小段档案。\n",
    );
    std::fs::write(
        archive.join("INTRO.md"),
        previous_intro.replace('\n', "\r\n"),
    )
    .unwrap();

    let team_id = "bd83ff7c-43f1-4da7-bb26-788e47d9229d";
    let teams_dir = f.home.root.join("teams");
    std::fs::create_dir(&teams_dir).unwrap();
    let steward =
        include_str!("../src/agent/templates/teams/workspace-steward.toml").replace("\r\n", "\n");
    let (_, role) = steward.split_once("\n[position]\n").unwrap();
    std::fs::write(
        teams_dir.join(format!("{team_id}.toml")),
        format!(
            "schema_version = 1\nid = \"{team_id}\"\n\n[[positions]]\nmembers = [\"{id}\"]\n\n\
         [positions.role]\nid = \"8a3dba7a-32d5-4687-ad23-987c5cac81e3\"\n{role}\n\
         [team]\nname = \"NoEnding 工作区管家\"\nguidelines = \"保留本地约定\"\n",
        ),
    )
    .unwrap();

    let prepare = || agent::prepare_preset_profiles(f.db(), &f.home, &f.layer, &roots).unwrap();
    prepare();
    let projects = f.db().list_projects().unwrap();
    assert_eq!(projects.len(), 2);
    assert!(projects.iter().all(|project| project.name == "Mora"));
    let identity = std::fs::read_to_string(archive.join("IDENTITY.md")).unwrap();
    assert!(identity.contains("名称：Mora") && identity.contains(&id.to_string()));
    assert_eq!(
        std::fs::read_to_string(archive.join("USER.md")).unwrap(),
        "保留现有印象"
    );
    let migrated = f
        .project_detail(&old.project.id)
        .unwrap()
        .agent
        .unwrap()
        .files;
    assert_eq!(migrated.soul.content, old.files.soul.content);
    assert!(migrated.intro.content.starts_with("我是 Mora。"));
    let teams = serde_json::to_value(agent::list_teams(f.db(), &f.home).unwrap()).unwrap();
    assert_eq!(teams["teams"].as_array().unwrap().len(), 1);
    assert_eq!(teams["teams"][0]["id"], team_id);
    assert_eq!(teams["teams"][0]["guidelines"], "保留本地约定");
    assert_eq!(
        teams["teams"][0]["positions"][0]["template"],
        serde_json::Value::Null
    );
    assert_eq!(
        teams["teams"][0]["positions"][0]["members"],
        serde_json::json!([id])
    );

    project::rename_project(f.db(), &f.home, &old.project.id, "Mom").unwrap();
    prepare();
    assert_eq!(
        f.db().get_project(&old.project.id).unwrap().unwrap().name,
        "Mom"
    );
    assert_eq!(
        f.db()
            .get_project(&namesake.project.id)
            .unwrap()
            .unwrap()
            .name,
        "Mora"
    );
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
        format!("# 身份\n\n- 名称：Atlas\n- 智能体 ID：`{identity_id}`\n")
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
        format!("# 身份\n\n- 名称：Atlas 改名\n- 智能体 ID：`{identity_id}`\n")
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
        noending::commands::project::project_cards(f.db(), f.layer.projection().policy())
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
    assert!(
        serde_json::from_value::<agent::AgentPatch>(serde_json::json!({
            "file": "agents",
            "content": custom_guide,
        }))
        .is_err()
    );
    std::fs::write(&guide, custom_guide).unwrap();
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
    std::fs::write(&personal_index, "- 随手记.md\n").unwrap();
    assert_eq!(profile.files.user.state, "missing");
    assert_eq!(profile.files.intro.state, "missing");
    let prepared = agent::prepare_profile_files(f.db(), &f.home, project_id).unwrap();
    assert_eq!(prepared.user.state, "missing");
    assert_eq!(prepared.intro.state, "missing");
    assert!(!user_path.exists());
    assert!(!intro_path.exists());
    assert_eq!(
        std::fs::read_to_string(&personal_index).unwrap(),
        "- 随手记.md\n"
    );

    let impressions = "用户多次先问交付结论，再追问风险。\n";
    let introduction = "## 什么时候找我\n\n我可以帮你核对发布验收。\n";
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
    std::fs::write(&intro_path, introduction).unwrap();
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
    assert_eq!(files.intro.state, "current");
    assert_eq!(files.intro.content, introduction);
    assert_eq!(files.heartbeat.content, external_heartbeat);
    let prepared = agent::prepare_profile_files(f.db(), &f.home, project_id).unwrap();
    assert_eq!(prepared.user.revision, files.user.revision);
    assert_eq!(prepared.intro.revision, files.intro.revision);
    assert_eq!(prepared.heartbeat.revision, files.heartbeat.revision);
    assert_eq!(prepared.user.content, external_impressions);
    assert_eq!(std::fs::read_to_string(&intro_path).unwrap(), introduction);
    assert_eq!(
        std::fs::read_to_string(&heartbeat_path).unwrap(),
        external_heartbeat
    );
}

#[test]
fn agent_project_lists_sessions_by_workspace_and_supplies_collaboration_candidates() {
    use noending::{domain::AgentTool, workspace::workstream};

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
    let additional_dir = f.root.join("additional-workspace");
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
    // Existing project links follow the surviving project through a merge.
    let task = workstream::create_workstream(
        f.db(),
        "项目任务",
        "",
        &[additional_path.project_id.clone()],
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
    let resolve = |path: &str| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_ne"))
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

    let mut candidates = f
        .db()
        .collaboration_candidate_sessions(&task.id, None, 50, None, None, None)
        .unwrap()
        .items;
    candidates.sort();
    let mut expected = [
        sid.clone(),
        alternate_session.clone(),
        other_session.clone(),
    ];
    expected.sort();
    assert_eq!(candidates, expected);

    workstream::update_with_associations(f.db(), &task, None, &[archive.id], &[]).unwrap();
    let agent_id = archive.id.to_string();
    let candidate_ids = |project_id, agent_id| {
        let mut ids = f
            .db()
            .collaboration_candidate_sessions(&task.id, None, 50, project_id, agent_id, None)
            .unwrap()
            .items;
        ids.sort();
        ids
    };
    let mut archive_sessions = [sid.clone(), alternate_session.clone()];
    archive_sessions.sort();
    assert_eq!(
        candidate_ids(None, None),
        expected,
        "overlapping sources list each session once"
    );
    assert_eq!(
        candidate_ids(None, Some(agent_id.as_str())),
        archive_sessions
    );
    assert_eq!(candidate_ids(Some(&profile.project.id), None), expected);

    workstream::set_workstream_projects(f.db(), &task.id, &[]).unwrap();
    assert_eq!(candidate_ids(None, None), archive_sessions);
    assert!(candidate_ids(Some(&profile.project.id), None).is_empty());
    let member = |id: &str| noending::storage::collaboration::SelectedMember {
        session_id: id.into(),
        wake_method: "terminal".into(),
    };
    let error = f
        .db()
        .collaboration_start(
            &task.id,
            &[member(&sid), member(&other_session)],
            None,
            None,
            None,
            "outside-archive",
        )
        .unwrap_err();
    assert!(error.to_string().contains(&other_session));
    let outcome = f
        .db()
        .collaboration_start(
            &task.id,
            &[member(&sid), member(&alternate_session)],
            None,
            None,
            None,
            "linked-agent",
        )
        .unwrap();
    assert_eq!(outcome.room.selected_members.len(), 2);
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
    let before = project::project_detail(f.db(), &p.project.id, f.layer.projection().policy())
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

    let cards = noending::commands::project::project_cards(f.db(), policy).unwrap();
    assert!(cards
        .iter()
        .any(|card| card.id == *project_id && card.is_agent));
    assert!(cards
        .iter()
        .any(|card| card.id == ordinary_path.project_id && !card.is_agent));
    let detail = project::project_detail(f.db(), project_id, policy)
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

#[cfg(unix)]
#[test]
fn agent_deletion_rejects_a_replaced_working_directory_without_touching_its_target() {
    let f = Fixture::new();
    let profile = create_profile(&f, "Coordinator");
    let directory = PathBuf::from(&profile.workspace_path.canonical_path);
    let moved = directory.with_extension("moved");
    std::fs::rename(&directory, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &directory).unwrap();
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
fn agent_mail_has_one_handler_and_survives_detached_conversations() {
    use noending::storage::agent_mailbox::{Action, Change, Filter};
    use std::sync::{Arc, Barrier};

    let f = Fixture::new();
    let profile = create_profile(&f, "发布协调员");
    let agent = f
        .project_detail(&profile.project.id)
        .unwrap()
        .agent
        .unwrap()
        .id
        .to_string();
    let first = profile_session(&f, &profile, "inbox-first");
    let second = profile_session(&f, &profile, "inbox-second");
    let ordinary = f
        .db()
        .upsert_logical_session_unchecked(
            noending::domain::AgentTool::Codex,
            "outside-inbox",
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .0;
    let letter = f
        .db()
        .agent_mailbox_send(&f.home, &agent, Some(&ordinary), "核对发布结果")
        .unwrap();
    let another = f
        .db()
        .agent_mailbox_send(&f.home, &agent, None, "准备下次交付")
        .unwrap();
    assert!(f
        .db()
        .agent_mailbox_list(&f.home, &agent, Some(&ordinary), Filter::All, None, 10)
        .is_err());
    assert!(f
        .db()
        .agent_mailbox_send(&f.home, &agent, Some(&first), "循环")
        .is_err());
    let page = f
        .db()
        .agent_mailbox_list(&f.home, &agent, Some(&first), Filter::Pending, None, 1)
        .unwrap();
    assert_eq!(page.items[0].id, another.id);
    assert_eq!(page.unread, 2);
    let second_page = f
        .db()
        .agent_mailbox_list(
            &f.home,
            &agent,
            Some(&second),
            Filter::Pending,
            page.next_cursor,
            1,
        )
        .unwrap();
    assert_eq!(second_page.items[0].id, letter.id);
    assert_eq!(second_page.unread, 2);

    let change = |operation, revision, target_session| Change {
        message_id: letter.id.clone(),
        operation,
        revision,
        target_session,
    };
    let claim = change(Action::Claim, 1, None);
    let barrier = Arc::new(Barrier::new(2));
    let claims = std::thread::scope(|scope| {
        let handles = [&first, &second].map(|session| {
            let barrier = barrier.clone();
            let claim = &claim;
            let agent = &agent;
            let home = &f.home;
            scope.spawn(move || {
                let db = Db::open(&home.db_path).unwrap();
                barrier.wait();
                db.agent_mailbox_change(home, agent, Some(session), claim)
            })
        });
        handles.map(|handle| handle.join().unwrap())
    });
    assert_eq!(claims.iter().filter(|result| result.is_ok()).count(), 1);
    let claimed = claims.into_iter().find_map(Result::ok).unwrap();
    assert!(claimed.read_at.is_none());
    let handler = claimed.handler_session_id.unwrap();
    let other = if handler == first { &second } else { &first };
    assert!(f
        .db()
        .agent_mailbox_change(
            &f.home,
            &agent,
            Some(other),
            &change(Action::Complete, 2, None)
        )
        .is_err());
    let read = f
        .db()
        .agent_mailbox_change(&f.home, &agent, Some(other), &change(Action::Read, 2, None))
        .unwrap();
    assert!(read.read_at.is_some());
    assert_eq!(read.handler_session_id.as_deref(), Some(handler.as_str()));

    assert!(f
        .db()
        .agent_mailbox_change(
            &f.home,
            &agent,
            None,
            &change(Action::Transfer, 3, Some(ordinary))
        )
        .is_err());
    let transferred = f
        .db()
        .agent_mailbox_change(
            &f.home,
            &agent,
            None,
            &change(Action::Transfer, 3, Some(other.clone())),
        )
        .unwrap();
    assert_eq!(
        transferred.handler_session_id.as_deref(),
        Some(other.as_str())
    );
    let completed = f
        .db()
        .agent_mailbox_change(
            &f.home,
            &agent,
            Some(other),
            &change(Action::Complete, 4, None),
        )
        .unwrap();
    assert!(completed.completed_at.is_some());
    assert!(f
        .db()
        .agent_mailbox_change(&f.home, &agent, None, &change(Action::Release, 5, None))
        .is_err());

    f.db()
        .agent_mailbox_change(
            &f.home,
            &agent,
            Some(&handler),
            &Change {
                message_id: another.id.clone(),
                operation: Action::Claim,
                revision: 1,
                target_session: None,
            },
        )
        .unwrap();
    f.db()
        .write()
        .execute("DELETE FROM sessions WHERE id=?1", [&handler])
        .unwrap();
    let released = f
        .db()
        .agent_mailbox_read(&f.home, &agent, Some(other), &another.id)
        .unwrap();
    assert!(released.handler_session_id.is_none());
    assert_eq!(released.revision, 3);
    let renamed =
        project::rename_project(f.db(), &f.home, &profile.project.id, "发布负责人").unwrap();
    assert_ne!(renamed.name, profile.project.name);
    let page = f
        .db()
        .agent_mailbox_list(&f.home, &agent, Some(other), Filter::Completed, None, 10)
        .unwrap();
    assert_eq!(
        page.items[0].handler_session_id.as_deref(),
        Some(other.as_str())
    );
    assert_eq!(page.unread, 1);
    assert_eq!(f.db().mailbox_unread(other).unwrap(), 0);
    let mut survivor = renamed;
    survivor.id = new_id();
    survivor.created_at = "2000-01-01T00:00:00Z".into();
    f.db().upsert_project(&survivor).unwrap();
    let merged = project::merge_projects(f.db(), &survivor.id, &profile.project.id).unwrap();
    assert_eq!(merged.survivor, survivor.id);
    assert_eq!(
        f.db()
            .agent_mailbox_read(&f.home, &agent, Some(other), &letter.id)
            .unwrap()
            .completed_at,
        completed.completed_at
    );
}

#[test]
fn team_positions_persist_members_and_apply_templates_only_on_request() {
    use agent::TeamEdit::*;
    use serde_json::{json, to_value, Value};

    let f = Fixture::new();
    let profile = create_profile(&f, "验收员");
    let member = f
        .project_detail(&profile.project.id)
        .unwrap()
        .agent
        .unwrap()
        .id;
    let team = agent::create_team(
        &f.home,
        agent::TeamInput {
            name: " 发布组 ".into(),
            description: "交付前核对".into(),
            guidelines: "验收后记录证据。".into(),
        },
    )
    .unwrap();
    let team = to_value(team).unwrap();
    let team_id = team["id"].as_str().unwrap().to_owned();
    let version = |value: &Value| agent::RoleVersion {
        id: value["id"].as_str().unwrap().into(),
        revision: value["revision"].as_str().unwrap().into(),
    };
    let read = || to_value(agent::get_team(f.db(), &f.home, &team_id).unwrap().unwrap()).unwrap();
    let change = |read: &Value, edit| agent::change_team(f.db(), &f.home, version(read), edit);
    let initial = agent::save_role_template(
        &f.home,
        agent::RoleTemplateInput {
            template_name: "交付模板".into(),
            content: role_input("默认验收", "核对第一版"),
        },
        None,
    )
    .unwrap();

    change(
        &team,
        CreatePosition {
            input: role_input("本地验收", "核对第一版"),
            template: Some(initial.version.clone()),
        },
    )
    .unwrap();
    let first = read();
    let position_id = serde_json::from_value(first["positions"][0]["id"].clone()).unwrap();
    assert_eq!(first["name"], "发布组");
    assert_eq!(first["positions"][0]["members"], json!([]));
    assert!(change(&team, DeletePosition { position_id }).is_err());
    assert!(change(
        &first,
        SetMembers {
            position_id,
            members: vec![uuid::Uuid::new_v4()]
        }
    )
    .is_err());
    assert!(change(
        &first,
        SetMembers {
            position_id,
            members: vec![member, member]
        }
    )
    .is_err());
    change(
        &first,
        SetMembers {
            position_id,
            members: vec![member],
        },
    )
    .unwrap();

    change(
        &read(),
        CreatePosition {
            input: role_input("交接记录", ""),
            template: None,
        },
    )
    .unwrap();
    assert_eq!(read()["positions"][1]["template"], Value::Null);

    let updated = agent::save_role_template(
        &f.home,
        agent::RoleTemplateInput {
            template_name: initial.template_name,
            content: role_input("默认验收", "核对第二版"),
        },
        Some(initial.version),
    )
    .unwrap();
    assert_eq!(read()["positions"][0]["prompt"], "核对第一版");
    let associations = agent::role_template_applications(&f.home, &updated.version).unwrap();
    let associations = to_value(associations).unwrap();
    let role = &associations["team_applications"][0]["role"];
    assert_eq!(role["customized"], false);
    let selection = json!({
        "team_id": team_id, "id": role["id"], "revision": role["revision"],
    });
    let result = agent::apply_role_template(
        &f.home,
        updated.version.clone(),
        vec![serde_json::from_value(selection).unwrap()],
    )
    .unwrap();
    assert!(result.write_failures.is_empty());
    assert_eq!(read()["positions"][0]["prompt"], "核对第二版");
    assert_eq!(read()["positions"][0]["name"], "本地验收");
    assert_eq!(read()["positions"][0]["members"], json!([member]));
    assert_eq!(read()["positions"][1]["name"], "交接记录");

    agent::delete_role_template(&f.home, updated.version).unwrap();
    assert_eq!(read()["positions"][0]["template"], Value::Null);
    assert_eq!(read()["positions"][0]["prompt"], "核对第二版");
    change(
        &read(),
        SetMembers {
            position_id,
            members: vec![],
        },
    )
    .unwrap();
    assert_eq!(read()["positions"][0]["members"], json!([]));
    let before_delete = read();
    agent::delete_team(&f.home, version(&before_delete)).unwrap();
    assert!(agent::get_team(f.db(), &f.home, &team_id)
        .unwrap()
        .is_none());
    assert_eq!(
        to_value(agent::list_teams(f.db(), &f.home).unwrap()).unwrap()["teams"],
        json!([])
    );
    assert!(f.project_detail(&profile.project.id).is_some());
}
