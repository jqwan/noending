//! Local policy belongs to the executing workspace, including for peer orders.
use super::*;

const KEY: &str = "dispatch.tools";
pub(super) const SUPPORTED: [AgentTool; 4] = [
    AgentTool::Codex,
    AgentTool::ClaudeCode,
    AgentTool::Pi,
    AgentTool::Antigravity,
];

fn validate(tools: &[AgentTool]) -> Result<()> {
    for (index, tool) in tools.iter().enumerate() {
        if !SUPPORTED.contains(tool) || tools[..index].contains(tool) {
            return Err(other("自动派工工具不受支持或重复"));
        }
    }
    Ok(())
}

fn configured(c: &Connection) -> Result<Vec<AgentTool>> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key=?", [KEY], |r| {
            r.get(0)
        })
        .optional()?;
    let tools: Vec<AgentTool> = raw
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_default();
    validate(&tools)?;
    Ok(tools)
}

#[tauri::command]
pub(crate) fn get_dispatch_tools(
    state: tauri::State<'_, crate::commands::AppState>,
) -> Result<Vec<AgentTool>> {
    configured(&state.db.read())
}

fn save(db: &Db, tools: Vec<AgentTool>) -> Result<Vec<AgentTool>> {
    validate(&tools)?;
    if tools.is_empty() {
        db.delete_setting(KEY)?;
    } else {
        db.set_setting(KEY, &serde_json::to_string(&tools)?)?;
    }
    Ok(tools)
}

#[tauri::command]
pub(crate) fn set_dispatch_tools(
    state: tauri::State<'_, crate::commands::AppState>,
    tools: Vec<AgentTool>,
) -> Result<Vec<AgentTool>> {
    save(&state.db, tools)
}

pub(super) fn permits(c: &Connection, tool: AgentTool) -> Result<bool> {
    let allowed = configured(c)?;
    Ok(SUPPORTED.contains(&tool) && (allowed.is_empty() || allowed.contains(&tool)))
}

pub(super) fn has_alternative(c: &Connection, failed: &str) -> Result<bool> {
    let tools = configured(c)?;
    let choices = if tools.is_empty() {
        &SUPPORTED[..]
    } else {
        tools.as_slice()
    };
    Ok(choices.iter().any(|a| a.as_str() != failed))
}

// A requested tool narrows the local list. Never widen it on retry.
pub(super) fn order(db: &Db, requested: &str, failed: Option<AgentTool>) -> Result<Vec<AgentTool>> {
    let mut tools = configured(&db.read())?;
    if tools.is_empty() {
        tools = SUPPORTED.to_vec();
        let default = crate::commands::default_tool_of(db)?;
        tools.sort_by_key(|a| Some(*a) != default);
    }
    tools.retain(|tool| {
        (requested.is_empty() || requested == tool.as_str()) && Some(*tool) != failed
    });
    Ok(tools)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_order_is_also_an_allowlist_and_pinning_never_expands_it() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        use AgentTool::*;
        db.set_setting("launcher.default_tool", "pi").unwrap();
        assert_eq!(order(&db, "", None).unwrap()[0], Pi);
        save(&db, vec![ClaudeCode, Codex]).unwrap();
        assert!(save(&db, vec![Pi, Pi]).is_err());
        assert!(save(&db, vec![Dsh]).is_err());
        assert_eq!(order(&db, "", None).unwrap(), [ClaudeCode, Codex]);
        assert_eq!(order(&db, "", Some(ClaudeCode)).unwrap(), [Codex]);
        assert!(order(&db, "pi", None).unwrap().is_empty());
        assert!(order(&db, "codex", Some(Codex)).unwrap().is_empty());
        assert!(!permits(&db.read(), Pi).unwrap());
        save(&db, vec![]).unwrap();
        assert_eq!(order(&db, "pi", None).unwrap(), [Pi]);
    }
}
