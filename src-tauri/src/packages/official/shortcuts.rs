//! Publish the public, portable parts of the bundled skills. Several clients
//! scan a single directory level. Some cannot traverse links into the vault.
//! Never project the plugin's MCP config, launcher or rendered access.json.
use super::{
    bundle::Bundle,
    enabled,
    guides::{BundledSkill, SKILLS},
    AgentTool, Db, NoEndingHome, MUTATION,
};
use crate::{
    cli,
    error::{other, Result},
    skills::{self, Roots},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

use skills::shortcuts::{stamp, Stamp, NATIVE_MARKER};

fn roots_for(roots: &Roots, tool: AgentTool) -> Vec<PathBuf> {
    use AgentTool::*;
    match tool {
        Codex => vec![roots.codex.clone()],
        ClaudeCode => vec![roots.claude.clone()],
        Pi => vec![roots.pi.clone()],
        Antigravity => vec![roots.home.join(".gemini/config")],
        WorkBuddy => vec![std::env::var_os("WORKBUDDY_CONFIG_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| roots.home.join(".workbuddy"))],
        Qoder => vec![roots.home.join(".qoder-cn"), roots.home.join(".qoder")],
        Dsh => vec![roots.dsh.clone()],
        ZCode => vec![roots.home.join(".zcode")],
    }
}

fn plain_dir(path: &Path, create: bool) -> Result<bool> {
    if !path.try_exists()? && create {
        fs::create_dir(path)?;
    }
    if skills::shortcuts::is_link(path) {
        return Err(other(format!(
            "快捷入口目录已重定向，已保留 {}",
            path.display()
        )));
    }
    if create && !path.is_dir() {
        return Err(conflict(path));
    }
    Ok(path.is_dir())
}

fn conflict(path: &Path) -> crate::error::AppError {
    other(format!("同名入口已有用户内容，已保留 {}", path.display()))
}

// Only bundled relative paths are used for filesystem operations. The local
// stamp is evidence of ownership, never a list of paths to modify.
fn project_skill(parent: &Path, tool: AgentTool, skill: &BundledSkill, active: bool) -> Result<()> {
    let dir = parent.join(skill.name);
    let entries: Vec<_> = skill
        .files
        .iter()
        .copied()
        .filter(|(path, _)| !path.starts_with("agents/"))
        .collect();
    let next = Stamp {
        tool,
        skill: skill.name.into(),
        files: entries
            .iter()
            .map(|(path, body)| (path.to_string(), skills::key(body)))
            .collect(),
    };
    let exists = fs::symlink_metadata(&dir).is_ok();
    if !exists && !active {
        return Ok(());
    }
    if exists {
        let Some(prev) = stamp(&dir).filter(|s| s.tool == tool && s.skill == skill.name) else {
            return if active { Err(conflict(&dir)) } else { Ok(()) };
        };
        if skills::shortcuts::is_link(&dir.join("references")) {
            return Err(conflict(&dir));
        }
        let mut current = prev == next;
        for (rel, _) in &entries {
            let file = dir.join(rel);
            if skills::shortcuts::is_link(&file) {
                return Err(conflict(&file));
            }
            if !file.try_exists()? {
                current = false;
                continue;
            }
            if !file.is_file()
                || file.metadata()?.len() > 1024 * 1024
                || prev.files.get(*rel) != Some(&skills::key(fs::read(&file)?))
            {
                return Err(conflict(&file));
            }
        }
        if !active {
            for (rel, _) in &entries {
                let file = dir.join(rel);
                if file.try_exists()? {
                    fs::remove_file(file)?;
                }
            }
            fs::remove_file(dir.join(NATIVE_MARKER))?;
            // Other files and non-empty directories belong to the user.
            if entries
                .iter()
                .any(|(rel, _)| rel.starts_with("references/"))
            {
                let _ = fs::remove_dir(dir.join("references"));
            }
            let _ = fs::remove_dir(&dir);
            return Ok(());
        }
        if current {
            return Ok(());
        }
    }
    let stage = (!exists)
        .then(|| tempfile::tempdir_in(parent))
        .transpose()?;
    let target = stage.as_ref().map_or(dir.as_path(), |tmp| tmp.path());
    for (rel, body) in entries.iter().rev() {
        let path = target.join(rel);
        fs::create_dir_all(path.parent().unwrap())?;
        cli::transport::publish_private(&path, body).map_err(other)?;
    }
    cli::transport::publish_private(&target.join(NATIVE_MARKER), &serde_json::to_string(&next)?)
        .map_err(other)?;
    if let Some(tmp) = stage {
        fs::rename(tmp.path(), &dir)?;
    }
    Ok(())
}

// Pi's /skill:name form is native. A prompt template adds the shorter /name
// without duplicating the skill body or losing trailing user arguments.
fn pi_prompt(root: &Path, skill: &BundledSkill, active: bool) -> Result<()> {
    let prompts = root.join("prompts");
    if !plain_dir(&prompts, active)? {
        return Ok(());
    }
    let path = prompts.join(format!("{}.md", skill.name));
    let title = match skill.entry {
        "mailbox" => "查收信件",
        "tasks" => "任务协作",
        "brief" => "工作简报",
        "memory" => "回顾历史",
        "extraction" => "提取摘要",
        _ => return Ok(()),
    };
    let content = format!(
        "---\ndescription: NoEnding · {title}\n---\n先读取 NoEnding 技能 `{}` 的 SKILL.md，再按技能默认行为或以下要求处理。\n$ARGUMENTS\n",
        skill.name
    );
    if fs::symlink_metadata(&path).is_ok() {
        if skills::shortcuts::is_link(&path)
            || !path.is_file()
            || path.metadata()?.len() != content.len() as u64
            || fs::read(&path)? != content.as_bytes()
        {
            return if active { Err(conflict(&path)) } else { Ok(()) };
        }
        if !active {
            fs::remove_file(path)?;
        }
    } else if active {
        use std::io::Write;
        let mut temp = tempfile::NamedTempFile::new_in(&prompts)?;
        temp.write_all(content.as_bytes())?;
        temp.persist_noclobber(path).map_err(|e| e.error)?;
    }
    Ok(())
}

fn project(root: &Path, tool: AgentTool, active: bool) -> Result<()> {
    if !root.is_absolute() {
        return Ok(());
    }
    if tool == AgentTool::Antigravity
        && active
        && !root.exists()
        && root
            .parent()
            .is_some_and(|dir| dir.join("antigravity-cli").is_dir())
    {
        fs::create_dir(root)?;
    }
    if !root.is_dir() {
        return Ok(());
    }
    let parent = root.join("skills");
    let has_parent = plain_dir(&parent, active)?;
    let mut warnings = Vec::new();
    for skill in SKILLS.iter().filter(|s| s.name.starts_with("ne-")) {
        let result = if has_parent {
            project_skill(&parent, tool, skill, active)
        } else {
            Ok(())
        };
        if tool == AgentTool::Pi {
            if let Err(err) = pi_prompt(root, skill, active && result.is_ok()) {
                warnings.push(err.to_string())
            }
        }
        if let Err(err) = result {
            warnings.push(err.to_string())
        }
    }
    if warnings.is_empty() {
        Ok(())
    } else {
        Err(other(warnings.join("\n")))
    }
}

pub(crate) fn sync(db: &Db, home: &NoEndingHome, only: Option<AgentTool>) -> Result<()> {
    if crate::workspace::home::resolve_explicit_override().is_some() {
        return Ok(());
    }
    let _guard = MUTATION.lock().map_err(|_| other("插件操作锁不可用"))?;
    let roots = Roots::current()?;
    let exe = cli::executable()?;
    let mut errors = Vec::new();
    for &tool in AgentTool::all() {
        if only.is_some_and(|t| t != tool) {
            continue;
        }
        let bundle = Bundle::new(home, tool, &exe);
        let active = enabled(db, tool)
            && match bundle.check() {
                Ok(state) => state.skill,
                Err(e) => {
                    errors.push(e.to_string());
                    false
                }
            };
        for root in roots_for(&roots, tool) {
            let result = if tool == AgentTool::Codex {
                let names: Vec<_> = SKILLS
                    .iter()
                    .filter(|s| s.name.starts_with("ne-"))
                    .map(|s| s.name)
                    .collect();
                skills::shortcuts::project(&root, &bundle.root().join("skills"), &names, active)
            } else {
                let _guard = skills::MUTATION
                    .lock()
                    .map_err(|_| other("配置操作锁不可用"))?;
                project(&root, tool, active)
            };
            if let Err(e) = result {
                errors.push(format!("{} · {e}", tool.display_name()));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(other(errors.join("\n")))
    }
}

#[cfg(test)]
mod tests;
