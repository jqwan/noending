//! Publish templates as native, explicit-only skills. Keep the catalog in the
//! workspace: no template text in the bundled plugin, registry or MCP metadata.
use super::{plain_dir, project_files, stamp, AgentTool};
use crate::{
    error::{other, Result},
    schedules::Template,
    skills,
};
use std::{collections::HashSet, fs, path::Path};

pub(super) fn supported(tool: AgentTool) -> bool {
    matches!(
        tool,
        AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Pi | AgentTool::Antigravity
    )
}

// The title can be anything (including duplicate titles). Never use it as a path.
pub(crate) fn name(id: &str) -> String {
    format!("ne-t-{}", &skills::key(id)[..12])
}

fn project(parent: &Path, tool: AgentTool, id: &str, template: Option<&Template>) -> Result<()> {
    let command = name(id);
    let mut body = String::new();
    let mut policy = String::new();
    if let Some(row) = template {
        let title = row
            .definition
            .name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let label = serde_json::to_string(&title.chars().take(100).collect::<String>())?;
        // Claude pre-processes shell placeholders, including fenced commands.
        // A template is plain text and must never execute during expansion.
        let text = &row.definition.description;
        let literal;
        let prompt = if tool == AgentTool::ClaudeCode {
            literal = text.replace("!`", "\\!`").replace("```!", "```\\!");
            &literal
        } else {
            text
        };
        body = format!("---\nname: {command}\ndescription: {label}\ndisable-model-invocation: true\n---\n\n{prompt}\n");
        if body.len() > 1024 * 1024 {
            return Err(other(format!("指令模板 {command} 超过技能文件大小限制")));
        }
        if tool == AgentTool::Codex {
            policy = format!("interface:\n  display_name: {label}\n  short_description: {label}\npolicy:\n  allow_implicit_invocation: false\n");
        }
    }
    // Publish the policy before the body and remove it last.
    let mut entries = vec![("SKILL.md", body.as_str())];
    if tool == AgentTool::Codex {
        entries.push(("agents/openai.yaml", policy.as_str()));
    }
    project_files(
        parent,
        tool,
        &command,
        Some(id),
        &entries,
        template.is_some(),
    )
}

pub(super) fn publish(root: &Path, tool: AgentTool, rows: &[Template]) -> Result<()> {
    if !root.is_absolute() || !root.is_dir() || !supported(tool) {
        return Ok(());
    }
    let _guard = skills::MUTATION
        .lock()
        .map_err(|_| other("配置操作锁不可用"))?;
    let parent = root.join("skills");
    if !plain_dir(&parent, !rows.is_empty())? {
        return Ok(());
    }
    let mut errors = Vec::new();
    let mut keep = HashSet::new();
    for row in rows {
        keep.insert(row.shortcut.as_str());
        if let Err(e) = project(&parent, tool, &row.id, Some(row)) {
            errors.push(e.to_string());
        }
    }
    for child in fs::read_dir(&parent)? {
        let child = child?;
        let file_name = child.file_name();
        let Some(command) = file_name.to_str() else {
            continue;
        };
        if !command.starts_with("ne-t-") || keep.contains(command) {
            continue;
        }
        let Some(id) = stamp(&child.path())
            .filter(|s| s.tool == tool)
            .and_then(|s| s.template_id)
        else {
            continue;
        };
        if command == name(&id) {
            if let Err(e) = project(&parent, tool, &id, None) {
                errors.push(e.to_string());
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(other(errors.join("\n")))
    }
}
