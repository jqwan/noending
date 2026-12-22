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
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 5);
        for name in ["ne-mail", "ne-brief", "ne-recall", "ne-extract", "ne-task"] {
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
        let access: serde_json::Value =
            serde_json::from_slice(&fs::read(refs.join("access.json")).unwrap()).unwrap();
        assert_eq!(access, serde_json::json!({"cli":null,"home":null}));
        let entry = parent.join("ne-mail/SKILL.md");
        let before = entry.metadata().unwrap().modified().unwrap();
        fs::remove_file(refs.join("review.md")).unwrap();
        project(root, *tool, true).unwrap();
        assert!(refs.join("review.md").exists());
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
        assert!(root.join("skills/ne-mail/SKILL.md").exists());
    }
}

#[test]
fn preserve_overlapping_user_skills_prompts_and_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = roots(tmp.path());
    let root = &roots.pi;
    let parent = root.join("skills");
    let user = parent.join("ne-mail");
    let prompt = root.join("prompts/ne-recall.md");
    fs::create_dir_all(&user).unwrap();
    fs::create_dir_all(prompt.parent().unwrap()).unwrap();
    fs::write(&prompt, "custom prompt").unwrap();
    fs::write(user.join("SKILL.md"), "user skill").unwrap();
    assert!(project(root, AgentTool::Pi, true).is_err());
    assert!(!root.join("prompts/ne-mail.md").exists());
    let edit = parent.join("ne-brief/SKILL.md");
    let note = parent.join("ne-task/note");
    fs::write(&edit, "user edit").unwrap();
    fs::write(&note, "note").unwrap();
    assert!(project(root, AgentTool::Pi, true).is_err());
    assert!(project(root, AgentTool::Pi, false).is_err());
    assert_eq!(fs::read_to_string(edit).unwrap(), "user edit");
    assert_eq!(fs::read_to_string(note).unwrap(), "note");
    assert_eq!(fs::read_to_string(prompt).unwrap(), "custom prompt");
    assert_eq!(
        fs::read_to_string(user.join("SKILL.md")).unwrap(),
        "user skill"
    );
    assert!(!parent.join("ne-task/SKILL.md").exists());
    assert!(!root.join("prompts/ne-brief.md").exists());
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
    fs::rename(&refs, &private).unwrap();
    symlink(&private, &refs).unwrap();
    let alias = root.join("prompts/ne-mail.md");
    fs::remove_file(&alias).unwrap();
    symlink(private.join("review.md"), &alias).unwrap();
    for active in [true, false] {
        assert!(project(root, AgentTool::Pi, active).is_err());
        assert!(private.join("review.md").exists());
        assert!(alias.is_symlink());
    }
}
