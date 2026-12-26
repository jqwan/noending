use super::*;

fn roots(base: &Path) -> Roots {
    Roots {
        home: base.to_owned(),
        pi: base.join(".pi/agent"),
        claude: base.join(".claude"),
        dsh: base.join(".dsh"),
        codex: base.join(".codex"),
    }
}

fn hosts(roots: &Roots) -> Vec<(AgentTool, PathBuf)> {
    let mut hosts = Vec::new();
    for &tool in AgentTool::all() {
        if tool == AgentTool::Codex {
            continue;
        }
        // Never use the invoking developer's WORKBUDDY_CONFIG_DIR in a test.
        let dirs = if tool == AgentTool::WorkBuddy {
            vec![roots.home.join(".workbuddy")]
        } else {
            roots_for(roots, tool)
        };
        for root in dirs {
            assert!(root.starts_with(&roots.home));
            hosts.push((tool, root));
        }
    }
    hosts
}

#[test]
fn native_shortcuts_follow_each_plugin_without_registering_extra_skills() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = roots(tmp.path());
    let hosts = hosts(&roots);
    assert_eq!(hosts.len(), 8); // both Qoder editions
    for (tool, root) in &hosts {
        project(root, *tool, true).unwrap();
        assert!(!root.exists());
        fs::create_dir_all(root).unwrap();
        project(root, *tool, false).unwrap();
        assert!(!root.join("skills").exists());
        project(root, *tool, true).unwrap();
        let parent = root.join("skills");
        assert_eq!(fs::read_dir(&parent).unwrap().count(), SKILLS.len());
        for name in ["ne-idea", "ne-recall", "ne-task"] {
            let dir = parent.join(name);
            assert!(!skills::shortcuts::is_link(&dir));
            let body = fs::read_to_string(dir.join("SKILL.md")).unwrap();
            assert!(body
                .replace("\r\n", "\n")
                .starts_with(&format!("---\nname: {name}\n")));
            assert!(!dir.join("agents").exists());
            assert_eq!(stamp(&dir).unwrap().tool, *tool);
            let alias = root.join("prompts").join(format!("{name}.md"));
            assert_eq!(alias.exists(), *tool == AgentTool::Pi);
            if alias.exists() {
                let template = fs::read_to_string(alias).unwrap();
                assert!(template.contains(name) && template.contains("$ARGUMENTS"));
            }
        }
        let refs = parent.join("ne-task/references");
        assert!(!refs.exists());
        let old = BundledSkill {
            name: "ne-task",
            entry: "tasks",
            files: &[
                ("SKILL.md", "previous"),
                ("references/review.md", "review"),
                ("references/planning.md", "planning"),
            ],
        };
        project_skill(&parent, *tool, &old, true).unwrap();
        fs::write(refs.join("planning.md"), "edited").unwrap();
        let entry = parent.join("ne-recall/SKILL.md");
        let before = entry.metadata().unwrap().modified().unwrap();

        project(root, *tool, true).unwrap();
        assert!(!refs.join("review.md").exists());
        assert_eq!(
            fs::read_to_string(refs.join("planning.md")).unwrap(),
            "edited"
        );
        fs::remove_file(refs.join("planning.md")).unwrap();
        assert_eq!(entry.metadata().unwrap().modified().unwrap(), before);
    }
    assert!(skills::list(&roots, None).resources.is_empty());
    for (i, (tool, root)) in hosts.iter().enumerate() {
        project(root, *tool, false).unwrap();
        assert_eq!(fs::read_dir(root.join("skills")).unwrap().count(), 0);
        assert!(!root.join("prompts/ne-task.md").exists());
        for (_, other) in hosts.iter().skip(i + 1) {
            assert!(other.join("skills/ne-task/SKILL.md").exists());
        }
        project(root, *tool, true).unwrap();
        assert!(root.join("skills/ne-recall/SKILL.md").exists());
    }
}

#[test]
fn preserve_overlapping_user_skills_prompts_and_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = roots(tmp.path());
    let root = &roots.pi;
    let parent = root.join("skills");
    let user = parent.join("ne-recall");
    let prompt = root.join("prompts/ne-task.md");
    fs::create_dir_all(&user).unwrap();
    fs::create_dir_all(prompt.parent().unwrap()).unwrap();
    fs::write(&prompt, "custom prompt").unwrap();
    fs::write(user.join("SKILL.md"), "user skill").unwrap();
    assert!(project(root, AgentTool::Pi, true).is_err());
    assert!(!root.join("prompts/ne-recall.md").exists());
    // A user-owned skill stays intact even when its name is later retired.
    let retired = parent.join("ne-extract");
    fs::rename(user, &retired).unwrap();
    project(root, AgentTool::Pi, true).unwrap_err(); // custom ne-task prompt
    let edit = parent.join("ne-recall/SKILL.md");
    let note = parent.join("ne-task/note");
    fs::write(&edit, "user edit").unwrap();
    fs::write(&note, "note").unwrap();
    assert!(project(root, AgentTool::Pi, true).is_err());
    assert!(project(root, AgentTool::Pi, false).is_err());
    assert_eq!(fs::read_to_string(edit).unwrap(), "user edit");
    assert_eq!(fs::read_to_string(note).unwrap(), "note");
    assert_eq!(fs::read_to_string(prompt).unwrap(), "custom prompt");
    assert_eq!(
        fs::read_to_string(retired.join("SKILL.md")).unwrap(),
        "user skill"
    );
    assert!(!parent.join("ne-task/SKILL.md").exists());
    assert!(!root.join("prompts/ne-recall.md").exists());
}

#[cfg(unix)]
#[test]
fn redirected_resources_are_never_replaced_or_removed() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    project(root, AgentTool::Pi, true).unwrap();
    let refs = root.join("skills/ne-task/references");
    let private = root.join("private");
    fs::create_dir(&private).unwrap();
    fs::write(private.join("review.md"), "private").unwrap();
    symlink(&private, &refs).unwrap();
    let alias = root.join("prompts/ne-recall.md");
    fs::remove_file(&alias).unwrap();
    symlink(private.join("review.md"), &alias).unwrap();
    for active in [true, false] {
        assert!(project(root, AgentTool::Pi, active).is_err());
        assert!(private.join("review.md").exists());
        assert!(alias.is_symlink());
    }
}

#[test]
fn retired_skills_drop_only_owned_entries_and_unchanged_pi_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tool = AgentTool::Pi;
    for old in RETIRED {
        let skill = BundledSkill {
            name: old.name,
            entry: "old",
            files: &[("SKILL.md", "original")],
        };
        fs::create_dir_all(root.join("skills")).unwrap();
        project_skill(&root.join("skills"), tool, &skill, true).unwrap();
        pi_prompt(root, old.name, old.title, true).unwrap();
    }
    assert!(root.join("skills/ne-extract/SKILL.md").exists());
    assert!(root.join("prompts/ne-extract.md").exists());
    let edited = root.join("skills/ne-brief/SKILL.md");
    let note = root.join("skills/ne-mail/my-note");
    let prompt = root.join("prompts/ne-brief.md");
    fs::write(&edited, "mine").unwrap();
    fs::write(&note, "keep").unwrap();
    fs::write(&prompt, "custom").unwrap();
    for active in [true, false] {
        project(root, tool, active).unwrap();
        assert!(!root.join("skills/ne-mail/SKILL.md").exists());
        assert!(!root.join("skills/ne-mail").join(NATIVE_MARKER).exists());
        assert!(!root.join("prompts/ne-mail.md").exists());
        assert!(!root.join("prompts/ne-extract.md").exists());
        assert!(!root.join("skills/ne-extract").exists());
        assert_eq!(fs::read_to_string(&note).unwrap(), "keep");
        assert_eq!(fs::read_to_string(&edited).unwrap(), "mine");
        assert_eq!(fs::read_to_string(&prompt).unwrap(), "custom");
    }
}

#[test]
#[cfg_attr(all(windows, feature = "embedded-tests"), ignore = "junctions")]
fn codex_keeps_only_current_manual_shortcuts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let base = root.join("official-plugins/codex/skills");
    let links = root.join("skills/noending-official");
    for name in
        SKILLS
            .iter()
            .map(|s| s.name)
            .chain(["ne-mail", "ne-brief", "ne-extract", "noending"])
    {
        fs::create_dir_all(base.join(name)).unwrap();
    }
    skills::shortcuts::project(
        root,
        &base,
        &["ne-mail", "ne-brief", "ne-extract", "noending"],
        true,
    )
    .unwrap();
    // Bundle installation can remove the target before the host's links sync.
    assert!(links.join("ne-extract").exists());
    fs::remove_dir(base.join("ne-extract")).unwrap();
    fs::write(links.join("note"), "keep").unwrap();
    project_codex(root, &base, true).unwrap();
    for name in ["ne-task", "ne-recall", "ne-idea"] {
        assert_eq!(
            links.join(name).canonicalize().unwrap(),
            base.join(name).canonicalize().unwrap()
        );
    }
    for name in ["noending", "ne-mail", "ne-brief", "ne-extract"] {
        assert!(fs::symlink_metadata(links.join(name)).is_err());
    }
    project_codex(root, &base, false).unwrap();
    assert!(!links.join("ne-task").exists());
    assert!(fs::symlink_metadata(links.join("ne-idea")).is_err());
    assert_eq!(fs::read_to_string(links.join("note")).unwrap(), "keep");
}
