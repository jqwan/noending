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

const PRIORITY: &str = "dispatch.priority";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Choice {
    pub(super) agent: AgentTool,
    model: Option<String>,
    provider: Option<String>,
    pub(super) enabled: bool,
    preserve_exclusions: bool,
}

impl Choice {
    pub(super) fn selected(&self) -> Option<DispatchModel> {
        self.model.as_ref().map(|m| DispatchModel {
            model: m.clone(),
            provider: self.provider.clone(),
        })
    }

    pub(super) fn matches(&self, agent: AgentTool, key: &str) -> bool {
        self.agent == agent
            && self
                .selected()
                .is_none_or(|m| models::matches(agent, &m, key))
    }
}

fn validate(rows: &mut [Choice]) -> Result<()> {
    for i in 0..rows.len() {
        let (prev, rest) = rows.split_at_mut(i);
        let row = &mut rest[0];
        if !SUPPORTED.contains(&row.agent) {
            return Err(other("工具不支持自动派工"));
        }
        if let Some(mut m) = row.selected() {
            models::normalize(row.agent, &mut m)?;
            row.model = Some(m.model);
            row.provider = m.provider;
            row.preserve_exclusions = false;
        } else if row.provider.is_some() {
            return Err(other("指定供应商时必须指定模型"));
        }
        for earlier in prev.iter().filter(|r| r.agent == row.agent) {
            if row.model.is_none() || earlier.model.is_none() {
                return Err(other("同一工具只能选择沿用原模型或指定型号"));
            }
            let key = availability::key(row.agent, row.provider.as_deref(), row.model.as_deref());
            if earlier.matches(row.agent, &key) {
                return Err(other("请移除重复的候选模型"));
            }
        }
    }
    if SUPPORTED
        .iter()
        .any(|a| !rows.iter().any(|row| row.agent == *a))
    {
        return Err(other("请刷新后保存完整派工设置"));
    }
    Ok(())
}

pub(super) fn saved(c: &Connection) -> Result<Option<Vec<Choice>>> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key=?", [PRIORITY], |r| {
            r.get(0)
        })
        .optional()?;
    raw.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
}

// Read old choices in their original order until the first explicit save.
fn legacy(c: &Connection) -> Result<Option<Vec<AgentTool>>> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key=?", [KEY], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(raw) = raw else { return Ok(None) };
    let tools: Vec<AgentTool> = serde_json::from_str(&raw)?;
    if tools
        .iter()
        .enumerate()
        .any(|(i, a)| !SUPPORTED.contains(a) || tools[..i].contains(a))
    {
        return Err(other("自动派工工具不受支持或重复"));
    }
    Ok(Some(tools))
}

fn settings(db: &Db) -> Result<Vec<Choice>> {
    let enabled = {
        let c = db.read();
        if let Some(rows) = saved(&c)? {
            return Ok(rows);
        }
        legacy(&c)?
    };
    let enabled = match enabled {
        Some(tools) => tools,
        None => {
            let mut tools = SUPPORTED.to_vec();
            let default = crate::commands::default_tool_of(db)?;
            tools.sort_by_key(|a| Some(*a) != default);
            tools
        }
    };
    let c = db.read();
    let mut rows = Vec::new();
    for &agent in enabled
        .iter()
        .chain(SUPPORTED.iter().filter(|a| !enabled.contains(a)))
    {
        let selected = models::legacy_list(&c, agent)?;
        let default = Choice {
            agent,
            model: None,
            provider: None,
            enabled: enabled.contains(&agent),
            preserve_exclusions: selected.is_empty() && models::has_exclusions(&c, agent)?,
        };
        if selected.is_empty() {
            rows.push(default);
        } else {
            rows.extend(selected.into_iter().map(|m| Choice {
                model: Some(m.model),
                provider: m.provider,
                ..default.clone()
            }));
        }
    }
    Ok(rows)
}

#[tauri::command]
pub(crate) fn get_dispatch_settings(
    state: tauri::State<'_, crate::commands::AppState>,
) -> Result<Vec<Choice>> {
    settings(&state.db)
}

fn save(db: &Db, mut rows: Vec<Choice>) -> Result<()> {
    validate(&mut rows)?;
    let pi_changed = db.tx(|c| {
        let pi = models::list(c, AgentTool::Pi)?;
        c.execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES(?,?)",
            params![PRIORITY, serde_json::to_string(&rows)?],
        )?;
        c.execute("DELETE FROM settings WHERE key=?", [KEY])?;
        for agent in SUPPORTED {
            models::retire_legacy(
                c,
                agent,
                rows.iter()
                    .any(|r| r.agent == agent && r.preserve_exclusions),
            )?;
        }
        Ok(pi != models::list(c, AgentTool::Pi)?)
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
    settings: Vec<Choice>,
) -> Result<()> {
    save(&state.db, settings)?;
    for tool in SUPPORTED {
        models::notify(&app, tool);
    }
    Ok(())
}

fn enabled(c: &Connection) -> Result<Vec<AgentTool>> {
    if let Some(rows) = saved(c)? {
        return Ok(rows
            .into_iter()
            .filter(|r| r.enabled)
            .map(|r| r.agent)
            .collect());
    }
    Ok(legacy(c)?.unwrap_or_else(|| SUPPORTED.to_vec()))
}

pub(super) fn permits(c: &Connection, tool: AgentTool) -> Result<bool> {
    Ok(enabled(c)?.contains(&tool))
}

pub(super) fn has_alternative(c: &Connection, failed: &str) -> Result<bool> {
    Ok(enabled(c)?.iter().any(|a| a.as_str() != failed))
}

pub(super) fn priority(db: &Db, requested: &str, failed: Option<AgentTool>) -> Result<Vec<Choice>> {
    let mut rows = settings(db)?;
    rows.retain(|r| {
        r.enabled
            && (requested.is_empty() || requested == r.agent.as_str())
            && Some(r.agent) != failed
    });
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentTool::*;

    #[test]
    fn legacy_order_and_exclusions_survive_until_explicit_save() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        db.set_setting("launcher.default_tool", "pi").unwrap();
        assert_eq!(priority(&db, "", None).unwrap()[0].agent, Pi);
        db.set_setting(KEY, r#"["codex","pi"]"#).unwrap();
        db.set_setting(
            "dispatch.models.codex",
            r#"[{"model":"one"},{"model":"two"}]"#,
        )
        .unwrap();
        db.set_setting("dispatch.disabled_models.pi", r#"[{"model":"deny"}]"#)
            .unwrap();
        let mut rows = settings(&db).unwrap();
        assert_eq!(rows[1].model.as_deref(), Some("two"));
        assert!(rows[2].preserve_exclusions);
        rows.swap(1, 2);
        save(&db, rows).unwrap();
        assert!(db.get_setting(KEY).unwrap().is_none());
        assert!(db.get_setting("dispatch.models.codex").unwrap().is_none());
        assert!(models::has_exclusions(&db.read(), Pi).unwrap());
        let agents = |requested, failed| {
            priority(&db, requested, failed)
                .unwrap()
                .into_iter()
                .map(|r| r.agent)
                .collect::<Vec<_>>()
        };
        assert_eq!(agents("", None), [Codex, Pi, Codex]);
        assert_eq!(agents("", Some(Codex)), [Pi]);
        assert!(agents("claude_code", None).is_empty());
        let mut rows = settings(&db).unwrap();
        rows[0].enabled = false;
        rows[1].preserve_exclusions = false;
        save(&db, rows).unwrap();
        assert!(!models::has_exclusions(&db.read(), Pi).unwrap());
        assert_eq!(agents("", None), [Pi, Codex]);
        assert!(models::policy_block(&db.read(), Codex, "codex::one")
            .unwrap()
            .is_some());
        let mut rows = settings(&db).unwrap();
        for row in &mut rows {
            row.enabled = false;
        }
        save(&db, rows).unwrap();
        assert!(agents("", None).is_empty());
        assert!(!permits(&db.read(), Pi).unwrap());
        assert!(!has_alternative(&db.read(), "pi").unwrap());
    }

    #[test]
    fn matching_precedes_replacement_and_priority_precedes_liveness() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let row = |agent, model: &str| Choice {
            agent,
            model: Some(model.into()),
            provider: None,
            enabled: true,
            preserve_exclusions: false,
        };
        let mut rows = vec![
            row(Codex, "one"),
            Choice {
                provider: Some("vendor".into()),
                ..row(Pi, "two")
            },
            row(Codex, "three"),
        ];
        rows.extend(
            settings(&db)
                .unwrap()
                .into_iter()
                .filter(|r| matches!(r.agent, ClaudeCode | Antigravity))
                .map(|r| Choice {
                    enabled: false,
                    ..r
                }),
        );
        save(&db, rows).unwrap();
        let rows = priority(&db, "", None).unwrap();
        let rank_for = |agent, key, replace, live| rank(&rows, agent, key, replace, live).unwrap();
        let closed = rank_for(Codex, "codex::one", false, false);
        assert!(rank_for(Codex, "codex::one", false, true) < closed);
        assert!(closed < rank_for(Pi, "pi:vendor:two", false, true));
        assert!(
            rank_for(Pi, "pi:vendor:two", false, false)
                < rank_for(Codex, "codex::three", false, true)
        );
        let s = db.get_session("x").unwrap().unwrap();
        let (fallback, replace) = models::resume_choice(&db, &s).unwrap();
        assert!(replace);
        assert_eq!(fallback.model.as_deref(), Some("one"));
        assert!(
            rank_for(Codex, "codex::three", false, false)
                < rank_for(Codex, "codex::one", replace, false)
        );
        assert!(rank(&rows, Codex, "codex::unlisted", false, true).is_none());

        let item = super::super::tests::send(&db, "i");
        let order = Order::load(&db.read(), item["dispatch_id"].as_str().unwrap()).unwrap();
        let choose = || choose_launch(&db, &order, |_| false, |_| Ok(true)).unwrap();
        availability::record(&db.write(), "codex::one", availability::Fault::Limit).unwrap();
        assert!(matches!(choose(),Launch::Ready(Pi,r) if r.model.as_deref()==Some("two")));
        availability::record(&db.write(), "pi:vendor:two", availability::Fault::Auth).unwrap();
        assert!(matches!(choose(),Launch::Ready(Codex,r) if r.model.as_deref()==Some("three")));
    }

    #[test]
    fn invalid_rows_never_replace_the_current_list() {
        let (_dir, db, _) = crate::workspace::dispatch::tests::fixture();
        let rows = settings(&db).unwrap();
        for i in 0..4 {
            let mut r = rows.clone();
            match i {
                0 => {
                    r.pop();
                }
                1 => r[0].agent = Dsh,
                2 => r[0].model = Some("-invalid".into()),
                _ => r.push(r[0].clone()),
            }
            assert!(save(&db, r).is_err());
        }
        assert!(saved(&db.read()).unwrap().is_none());
    }
}
