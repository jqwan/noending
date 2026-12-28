//! Persistence for NoEnding-owned runtime overrides.
//!
//! Only explicit overrides are stored. The settings row is deleted once every
//! field returns to *agent tool default*, so "no row" and "all fields null" mean
//! exactly the same thing. agent tool native defaults and model catalogs are
//! dynamic and are never persisted here.

use crate::domain::AgentTool;
use crate::error::{other, Result};
use crate::storage::Db;

use super::AgentRuntimeOverrides;

const KEY_PREFIX: &str = "agent_tool.runtime.";

fn key(agent: AgentTool) -> String {
    format!("{}{}", KEY_PREFIX, agent.as_str())
}

pub fn get_runtime_overrides(db: &Db, agent: AgentTool) -> Result<AgentRuntimeOverrides> {
    let Some(raw) = db.get_setting(&key(agent))? else {
        return Ok(AgentRuntimeOverrides::default());
    };
    let parsed: AgentRuntimeOverrides = serde_json::from_str(&raw).map_err(|e| {
        other(format!(
            "{} 的运行时配置已损坏（{}）：{}。请在 Settings → Agents 重新设置。",
            agent.display_name(),
            key(agent),
            e
        ))
    })?;
    Ok(parsed.normalized())
}

pub fn set_runtime_overrides(
    db: &Db,
    agent: AgentTool,
    overrides: &AgentRuntimeOverrides,
) -> Result<()> {
    super::validate_runtime_overrides(agent, overrides)?;
    let normalized = overrides.normalized();
    if normalized.is_default() {
        return db.delete_setting(&key(agent));
    }
    let raw = serde_json::to_string(&normalized)
        .map_err(|e| other(format!("运行时配置序列化失败: {}", e)))?;
    db.set_setting(&key(agent), &raw)
}

/// A launch preference, independent of executable detection and history sources.
pub fn launch_enabled(db: &Db, agent: AgentTool) -> Result<bool> {
    Ok(db
        .get_setting(&format!("agent_tool.launch.{}.enabled", agent.as_str()))?
        .as_deref()
        != Some("false"))
}

pub fn set_launch_enabled(db: &Db, agent: AgentTool, enabled: bool) -> Result<()> {
    if !crate::adapters::adapter_for(agent).has_terminal_cli() {
        return Err(other("该 运行工具 不支持新建终端会话"));
    }
    let key = format!("agent_tool.launch.{}.enabled", agent.as_str());
    if enabled {
        db.delete_setting(&key)
    } else {
        db.set_setting(&key, "false")
    }
}

// Only an explicitly selected launch model is reusable. Scope the hint to
// both session IDs so a replaced native source cannot inherit the old model.
pub(crate) fn launch_setting(session: &str) -> String {
    format!("dispatch.last_model.{session}")
}

pub(crate) fn remember_launch(db: &Db, session: &str, native: &str, agent: AgentTool, key: &str) {
    let name = launch_setting(session);
    let result = if key.ends_with(':') {
        db.write().execute(
            "DELETE FROM settings WHERE key=?1 AND EXISTS
         (SELECT 1 FROM sessions WHERE id=?2 AND root_native_session_id=?3 AND agent_tool=?4)",
            rusqlite::params![name, session, native, agent.as_str()],
        )
    } else {
        db.write().execute("INSERT INTO settings(key,value)
         SELECT ?1,json_array(?3,?5) FROM sessions WHERE id=?2 AND root_native_session_id=?3 AND agent_tool=?4
         ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE value!=excluded.value",
         rusqlite::params![name,session,native,agent.as_str(),key])
    };
    // An already-started terminal must never be retried due to a failed hint write.
    if let Err(e) = result {
        eprintln!("[dispatch] could not remember launch model: {e}");
    }
}

pub(crate) fn last_launch(
    db: &Db,
    session: &str,
    native: &str,
    agent: AgentTool,
) -> Result<Option<String>> {
    Ok(db.get_setting(&launch_setting(session))?.and_then(|raw| {
        let (source, key): (String, String) = serde_json::from_str(&raw).ok()?;
        (source == native && key.split(':').next() == Some(agent.as_str())).then_some(key)
    }))
}
