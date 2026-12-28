//! Local policy belongs to the executing workspace, including for peer orders.
use super::*;
use models::DispatchModel;
use serde::{Deserialize, Serialize};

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

// Missing settings use the workspace default. An explicit empty selection
// must never silently enable every tool again.
fn configured(c: &Connection) -> Result<Option<Vec<AgentTool>>> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key=?", [KEY], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(raw) = raw else { return Ok(None) };
    let tools = serde_json::from_str::<Vec<AgentTool>>(&raw)?;
    validate(&tools)?;
    Ok(Some(tools))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolSettings {
    agent: AgentTool,
    enabled: bool,
    models: Vec<DispatchModel>,
    // Older installations may have exclusions without an explicit model list.
    // Keep those until this tool is deliberately reconfigured.
    preserve_exclusions: bool,
}

fn settings(db: &Db) -> Result<Vec<ToolSettings>> {
    let enabled = order(db, "", None)?;
    let c = db.read();
    enabled
        .iter()
        .chain(SUPPORTED.iter().filter(|a| !enabled.contains(a)))
        .map(|&agent| {
            let models = models::list(&c, agent)?;
            Ok(ToolSettings {
                agent,
                enabled: enabled.contains(&agent),
                preserve_exclusions: models.is_empty() && models::has_exclusions(&c, agent)?,
                models,
            })
        })
        .collect()
}

#[tauri::command]
pub(crate) fn get_dispatch_settings(
    state: tauri::State<'_, crate::commands::AppState>,
) -> Result<Vec<ToolSettings>> {
    settings(&state.db)
}

fn save(db: &Db, rows: Vec<ToolSettings>) -> Result<()> {
    let all: Vec<_> = rows.iter().map(|r| r.agent).collect();
    validate(&all)?;
    if all.len() != SUPPORTED.len() {
        return Err(other("请刷新后保存完整派工设置"));
    }
    let enabled: Vec<_> = rows.iter().filter(|r| r.enabled).map(|r| r.agent).collect();
    let mut pi_changed = false;
    db.tx(|c| {
        c.execute(
            "INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![KEY, serde_json::to_string(&enabled)?],
        )?;
        for row in rows {
            if row.agent == AgentTool::Pi && models::list(c, row.agent)? != row.models {
                pi_changed = true;
            }
            models::save(c, row.agent, row.models, row.preserve_exclusions)?;
        }
        Ok(())
    })?;
    if pi_changed {
        models::invalidate_pi(db);
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn set_dispatch_settings(
    app: AppHandle,
    state: tauri::State<'_, crate::commands::AppState>,
    settings: Vec<ToolSettings>,
) -> Result<()> {
    save(&state.db, settings)?;
    for tool in SUPPORTED {
        models::notify(&app, tool);
    }
    Ok(())
}

pub(super) fn permits(c: &Connection, tool: AgentTool) -> Result<bool> {
    Ok(SUPPORTED.contains(&tool) && configured(c)?.is_none_or(|allowed| allowed.contains(&tool)))
}

pub(super) fn has_alternative(c: &Connection, failed: &str) -> Result<bool> {
    Ok(configured(c)?
        .as_deref()
        .unwrap_or(&SUPPORTED)
        .iter()
        .any(|a| a.as_str() != failed))
}

pub(super) fn order(db: &Db, requested: &str, failed: Option<AgentTool>) -> Result<Vec<AgentTool>> {
    let configured = configured(&db.read())?;
    let mut tools = match configured {
        Some(tools) => tools,
        None => {
            let mut tools = SUPPORTED.to_vec();
            let default = crate::commands::default_tool_of(db)?;
            tools.sort_by_key(|a| Some(*a) != default);
            tools
        }
    };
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
        let mut rows = settings(&db).unwrap();
        rows.sort_by_key(|r| r.agent != ClaudeCode);
        for r in &mut rows {
            r.enabled = matches!(r.agent, ClaudeCode | Codex)
        }
        save(&db, rows).unwrap();
        assert!(validate(&[Pi, Pi]).is_err());
        assert!(validate(&[Dsh]).is_err());
        assert_eq!(order(&db, "", None).unwrap(), [ClaudeCode, Codex]);
        assert_eq!(order(&db, "", Some(ClaudeCode)).unwrap(), [Codex]);
        assert!(order(&db, "pi", None).unwrap().is_empty());
        assert!(order(&db, "codex", Some(Codex)).unwrap().is_empty());
        assert!(!permits(&db.read(), Pi).unwrap());
        let mut rows = settings(&db).unwrap();
        rows[0].enabled = false;
        rows[3].models = serde_json::from_value(json!([{"model":"-invalid"}])).unwrap();
        assert!(save(&db, rows).is_err());
        assert_eq!(order(&db, "", None).unwrap(), [ClaudeCode, Codex]);
        let mut rows = settings(&db).unwrap();
        for r in &mut rows {
            r.enabled = false;
        }
        save(&db, rows).unwrap();
        assert!(order(&db, "", None).unwrap().is_empty());
        assert!(!permits(&db.read(), Pi).unwrap());
        assert!(!has_alternative(&db.read(), "pi").unwrap());
    }
}
