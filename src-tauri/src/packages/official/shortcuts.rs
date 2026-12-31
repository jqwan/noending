//! Publish bundled skills and manual template shortcuts. Several clients
//! scan a single directory level. Some cannot traverse links into the vault.
//! Never project the plugin's MCP config, launcher or rendered access.json.
use super::{
    bundle::Bundle,
    enabled,
    guides::{BundledSkill, RETIRED, SKILLS},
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
    let entries: Vec<_> = skill
        .files
        .iter()
        .copied()
        .filter(|(path, _)| !path.starts_with("agents/"))
        .collect();
    project_files(parent, tool, skill.name, None, &entries, active)
}

fn project_files(
    parent: &Path,
    tool: AgentTool,
    name: &str,
    template_id: Option<&str>,
    entries: &[(&str, &str)],
    active: bool,
) -> Result<()> {
    let dir = parent.join(name);
    let next = Stamp {
        tool,
        skill: name.into(),
        template_id: template_id.map(str::to_owned),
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
        let Some(prev) = stamp(&dir)
            .filter(|s| s.tool == tool && s.skill == name && s.template_id == next.template_id)
        else {
            return if active { Err(conflict(&dir)) } else { Ok(()) };
        };
        if skills::shortcuts::is_link(&dir.join("references"))
            || (tool == AgentTool::Codex && skills::shortcuts::is_link(&dir.join("agents")))
        {
            return Err(conflict(&dir));
        }
        let mut current = prev == next;
        for (rel, _) in entries {
            let file = dir.join(rel);
            if skills::shortcuts::is_link(&file) {
                return Err(conflict(&file));
            }
            if !file.try_exists()? {
                current = false;
                continue;
            }
            let Some(hash) = prev.files.get(*rel) else {
                return Err(conflict(&file));
            };
            if !file.is_file() || file.metadata()?.len() > 1024 * 1024 {
                return Err(conflict(&file));
            }
            if hash != &skills::key(fs::read(&file)?) {
                // Only live, explicitly stamped template copies are regenerated.
                // Never delete changed files or replace edits to bundled skills.
                if !active || template_id.is_none() {
                    return Err(conflict(&file));
                }
                current = false;
            }
        }
        // Previous releases copied task guides alongside the shortcut.
        // Allow only the fixed old paths and keep modified copies intact.
        if name == "ne-task" && dir.join("references").is_dir() {
            for name in [
                "planning.md",
                "dispatch.md",
                "execution.md",
                "review.md",
                "handoff.md",
                "commands.md",
                "access.json",
            ] {
                let rel = format!("references/{name}");
                let path = dir.join(&rel);
                if let Some(hash) = prev.files.get(&rel) {
                    if !skills::shortcuts::is_link(&path)
                        && path
                            .metadata()
                            .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
                        && fs::read(&path).is_ok_and(|bytes| skills::key(bytes) == *hash)
                    {
                        fs::remove_file(path)?;
                    }
                }
            }
            let _ = fs::remove_dir(dir.join("references"));
        }
        if !active {
            for (rel, _) in entries {
                let file = dir.join(rel);
                if file.try_exists()? {
                    fs::remove_file(file)?;
                }
            }
            if tool == AgentTool::Codex {
                let _ = fs::remove_dir(dir.join("agents"));
            }
            fs::remove_file(dir.join(NATIVE_MARKER))?;
            // Other files and non-empty directories belong to the user.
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
fn pi_prompt(root: &Path, name: &str, title: &str, active: bool) -> Result<()> {
    let prompts = root.join("prompts");
    if !plain_dir(&prompts, active)? {
        return Ok(());
    }
    let path = prompts.join(format!("{name}.md"));
    let content = format!(
        "---\ndescription: NoEnding · {title}\n---\n先读取 NoEnding 技能 `{name}` 的 SKILL.md，再按技能默认行为或以下要求处理。\n$ARGUMENTS\n"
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
    for retired in RETIRED {
        let dir = parent.join(retired.name);
        if has_parent && skills::shortcuts::managed_native(&dir, tool) {
            fs::remove_file(dir.join("SKILL.md"))?;
            fs::remove_file(dir.join(NATIVE_MARKER))?;
            let _ = fs::remove_dir(dir);
        }
        if tool == AgentTool::Pi {
            pi_prompt(root, retired.name, retired.title, false)?;
        }
    }
    for skill in SKILLS {
        let result = if has_parent {
            project_skill(&parent, tool, skill, active)
        } else {
            Ok(())
        };
        if tool == AgentTool::Pi {
            let title = match skill.entry {
                "tasks" => "任务协作",
                "memory" => "回顾历史",
                "ideas" => "记录想法",
                _ => continue,
            };
            if let Err(err) = pi_prompt(root, skill.name, title, active && result.is_ok()) {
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

fn project_codex(root: &Path, base: &Path, active: bool) -> Result<()> {
    let retired: Vec<_> = RETIRED.iter().map(|s| s.name).chain(["noending"]).collect();
    let cleanup = skills::shortcuts::project(root, base, &retired, false);
    let names: Vec<_> = SKILLS.iter().map(|s| s.name).collect();
    skills::shortcuts::project(root, base, &names, active)?;
    cleanup
}

mod templates;
pub(crate) use templates::name as template_name;

pub(crate) enum Sync {
    All,
    Tool(AgentTool),
    Templates,
}

pub(crate) fn sync(db: &Db, home: &NoEndingHome, scope: Sync) -> Result<()> {
    if crate::workspace::home::resolve_explicit_override().is_some() {
        return Ok(());
    }
    let _guard = MUTATION.lock().map_err(|_| other("插件操作锁不可用"))?;
    sync_in(db, home, scope, &Roots::current()?, &cli::executable()?)
}

fn sync_in(db: &Db, home: &NoEndingHome, scope: Sync, roots: &Roots, exe: &Path) -> Result<()> {
    let mut errors = Vec::new();
    let templates = crate::schedules::templates(db);
    if let Err(err) = &templates {
        errors.push(err.to_string());
    }
    for &tool in AgentTool::all() {
        let supports_templates = templates::supported(tool);
        if matches!(scope, Sync::Tool(t) if t != tool)
            || (matches!(scope, Sync::Templates) && !supports_templates)
        {
            continue;
        }
        let bundle = Bundle::new(home, tool, exe);
        let active = enabled(db, tool)
            && match bundle.skills_current() {
                Ok(current) => current,
                Err(e) => {
                    errors.push(e.to_string());
                    false
                }
            };
        for root in roots_for(roots, tool) {
            let result = if matches!(scope, Sync::Templates) {
                Ok(())
            } else if tool == AgentTool::Codex {
                project_codex(&root, &bundle.root().join("skills"), active)
            } else {
                let _guard = skills::MUTATION
                    .lock()
                    .map_err(|_| other("配置操作锁不可用"))?;
                project(&root, tool, active)
            };
            if let Err(e) = result {
                errors.push(format!("{} · {e}", tool.display_name()));
            }
            // Disabling still withdraws shortcuts if the catalog is unreadable.
            let rows = match &templates {
                _ if !active => &[][..],
                Ok(rows) => rows.as_slice(),
                Err(_) => continue,
            };
            if let Err(e) = templates::publish(&root, tool, rows) {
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
