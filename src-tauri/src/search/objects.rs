//! Shared object identity matching for boards and navigation.
use crate::{
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
};
use rusqlite::{params_from_iter, types::Value};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    AgentTool,
    Project,
    Session,
    Workstream,
    Skill,
    Agent,
    ScheduleTemplate,
    Package,
}

pub(super) struct ObjectQuery {
    pub pattern: String,
    pub exact: String,
    pub prefix: String,
    lower: String,
}
impl ObjectQuery {
    pub fn new(query: &str) -> Self {
        let query = query.trim();
        let query = query
            .strip_prefix("NoEnding ID：")
            .or_else(|| query.strip_prefix("NoEnding ID:"))
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or(query);
        let exact = query
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_");
        Self {
            pattern: format!("%{exact}%"),
            prefix: format!("{exact}%"),
            exact,
            lower: query.to_lowercase(),
        }
    }
    pub fn tool_rank(&self, agent: AgentTool) -> Option<i64> {
        let label = agent.display_name().to_lowercase();
        let id = agent.as_str();
        if self.lower.is_empty()
            || label == self.lower
            || AgentTool::parse(&self.lower) == Some(agent)
        {
            Some(0)
        } else if label.starts_with(&self.lower) || id.starts_with(&self.lower) {
            Some(1)
        } else if label.contains(&self.lower) || id.contains(&self.lower) {
            Some(2)
        } else {
            None
        }
    }
    pub fn catalog_rank(&self, name: &str, id: &str, extra: &[&str]) -> Option<i64> {
        let name = name.to_lowercase();
        let id = id.to_lowercase();
        if self.lower.is_empty() {
            None
        } else if id == self.lower {
            Some(-1)
        } else if name == self.lower {
            Some(0)
        } else if name.starts_with(&self.lower) || id.starts_with(&self.lower) {
            Some(1)
        } else if name.contains(&self.lower)
            || id.contains(&self.lower)
            || extra
                .iter()
                .any(|field| field.to_lowercase().contains(&self.lower))
        {
            Some(2)
        } else {
            None
        }
    }
}

// Match copied identifiers exactly. Codex also records the source rollout's
// filename ID, which can differ from the native ID used to resume a session.
pub(super) const PROJECT_ID: &str = "p.id LIKE ?2 ESCAPE '!' OR EXISTS(
    SELECT 1 FROM project_agents a WHERE a.project_id=p.id AND a.agent_id LIKE ?2 ESCAPE '!')";
pub(super) const TASK_ID: &str = "w.id LIKE ?2 ESCAPE '!'";
pub(super) const SESSION_ID: &str =
    "s.id LIKE ?2 ESCAPE '!' OR s.root_native_session_id LIKE ?2 ESCAPE '!'
    OR (s.agent_tool='codex' AND CASE WHEN json_valid(s.metadata)
        THEN json_extract(s.metadata,'$.rollout_id') LIKE ?2 ESCAPE '!' END)";

/// Aliases are fixed by the query builders: p=projects, w=workstreams, s=sessions.
pub(super) fn predicate(kind: ObjectKind) -> String {
    let (fields, ids) = match kind {
        ObjectKind::Project => ("p.name LIKE ?1 ESCAPE '!' OR EXISTS(
            SELECT 1 FROM workspace_paths wp WHERE wp.project_id=p.id AND wp.canonical_path LIKE ?1 ESCAPE '!')", PROJECT_ID),
        ObjectKind::Workstream => ("w.title LIKE ?1 ESCAPE '!'", TASK_ID),
        ObjectKind::Session => ("s.title LIKE ?1 ESCAPE '!' OR s.cwd LIKE ?1 ESCAPE '!' OR s.source_path LIKE ?1 ESCAPE '!'", SESSION_ID),
        _ => unreachable!("non-relational objects are searched through their catalogs"),
    };
    format!("({fields} OR {ids})")
}

/// Complete match identities, without a preview limit or entity payloads.
/// The board supplies its complete filtered candidate set. The primary-key
/// constraint applies before text matching, so excluded objects are neither
/// searched nor transferred back to the UI. An empty set produces no matches.
pub fn matching_ids(
    db: &Db,
    kind: ObjectKind,
    query: &str,
    candidate_ids: &[String],
) -> Result<Vec<String>> {
    if candidate_ids.is_empty() {
        return Ok(Vec::new());
    }
    let parsed = ObjectQuery::new(query);
    if kind == ObjectKind::AgentTool {
        return Ok(AgentTool::all()
            .iter()
            .filter(|a| {
                candidate_ids.iter().any(|id| id == a.as_str()) && parsed.tool_rank(**a).is_some()
            })
            .map(|a| a.as_str().to_string())
            .collect());
    }
    if kind == ObjectKind::Skill {
        return Ok(candidate_ids
            .iter()
            .filter(|id| {
                let id_lower = id.to_lowercase();
                parsed.lower.is_empty() || id_lower.contains(&parsed.lower)
            })
            .cloned()
            .collect());
    }
    let (table, alias) = match kind {
        ObjectKind::Project => ("projects", "p"),
        ObjectKind::Workstream => ("workstreams", "w"),
        ObjectKind::Session => ("sessions", "s"),
        _ => return Err(other("此看板的搜索由其目录处理")),
    };
    let empty = query.trim().is_empty();
    let mut values = Vec::<Value>::new();
    if !empty {
        values.push(parsed.pattern.into());
        values.push(parsed.exact.into());
    }
    let condition = if empty {
        "1".into()
    } else if kind == ObjectKind::Workstream {
        format!(
            "({} OR w.description LIKE ?1 ESCAPE '!' OR w.goal LIKE ?1 ESCAPE '!'
          OR w.scope LIKE ?1 ESCAPE '!' OR w.criteria LIKE ?1 ESCAPE '!'
          OR w.conclusion LIKE ?1 ESCAPE '!' OR EXISTS(
            SELECT 1 FROM task_items i WHERE i.task_id=w.id AND (
            i.title LIKE ?1 ESCAPE '!' OR i.progress LIKE ?1 ESCAPE '!'
            OR i.blocker LIKE ?1 ESCAPE '!' OR i.next_step LIKE ?1 ESCAPE '!')))",
            predicate(kind)
        )
    } else {
        predicate(kind)
    };
    let mut sql = format!("SELECT {alias}.id FROM {table} {alias} WHERE {condition}");
    values.push(serde_json::to_string(candidate_ids)?.into());
    sql.push_str(&format!(
        " AND {alias}.id IN (SELECT value FROM json_each(?{}))",
        values.len()
    ));
    sql.push_str(&format!(" ORDER BY {alias}.id"));
    let conn = db.read();
    let mut statement = conn.prepare(&sql)?;
    let read = |r: &rusqlite::Row<'_>| r.get::<_, String>(0);
    let rows = statement.query_map(params_from_iter(values), read)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}
