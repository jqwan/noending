//! Object lookup for navigation. Intentionally independent of content search:
//! Results come from object metadata and local catalogs.
//! Messages and summaries are searched by the content search service.
use super::objects::{predicate, ObjectKind, ObjectQuery, PROJECT_ID, SESSION_ID, TASK_ID};
use crate::{domain::AgentTool, error::Result, storage::Db};
use rusqlite::params;
use serde::Serialize;

const RESULT_LIMIT: usize = 20;

#[derive(Debug, Serialize)]
pub struct NavigationItem {
    pub kind: ObjectKind,
    pub ref_id: String,
    pub title: String,
    pub hint: String,
    pub agent: Option<AgentTool>,
    pub archived: bool,
}

#[derive(Debug, Serialize)]
pub struct NavigationResults {
    pub items: Vec<NavigationItem>,
    pub has_more: bool,
}

struct RankedItem {
    item: NavigationItem,
    rank: i64,
    activity: String,
}

pub fn lookup(db: &Db, query: &str) -> Result<NavigationResults> {
    lookup_with_context(db, query, None, None)
}

pub fn lookup_with_context(
    db: &Db,
    query: &str,
    roots: Option<&crate::skills::Roots>,
    home: Option<&crate::workspace::home::NoEndingHome>,
) -> Result<NavigationResults> {
    let query = query.trim();
    let parsed = ObjectQuery::new(query);
    let sql = if query.is_empty() {
        // Default suggestions are deliberately a preview, not an unbounded
        // preload of projects/tasks/sessions. All Agents are added below.
        "SELECT 'session',id,COALESCE(NULLIF(TRIM(title),''),'未命名会话'),
                COALESCE(cwd,''),agent_tool,archived_at IS NOT NULL,
                COALESCE(last_conversation_at,last_activity_at,started_at,''),0
         FROM sessions
         ORDER BY COALESCE(last_conversation_at,last_activity_at,started_at) DESC,id LIMIT 8"
            .to_string()
    } else {
        format!("SELECT CASE WHEN a.agent_id IS NULL THEN 'project' ELSE 'agent' END AS kind,p.id,p.name AS title,
                COALESCE((SELECT canonical_path FROM workspace_paths wp WHERE wp.project_id=p.id
                    ORDER BY (canonical_path LIKE ?1 ESCAPE '!') DESC,canonical_path LIMIT 1),'') AS hint,
                NULL AS agent_tool,p.visibility='archived' AS archived,p.updated_at AS activity,
                CASE WHEN ({PROJECT_ID}) THEN -1 WHEN p.name LIKE ?2 ESCAPE '!' THEN 0 WHEN p.name LIKE ?3 ESCAPE '!' THEN 1 ELSE 2 END AS relevance
         FROM projects p LEFT JOIN project_agents a ON a.project_id=p.id WHERE {}
         UNION ALL
         SELECT 'workstream',w.id,w.title,'',NULL,w.visibility='archived',w.updated_at,
                CASE WHEN ({TASK_ID}) THEN -1 WHEN w.title LIKE ?2 ESCAPE '!' THEN 0 WHEN w.title LIKE ?3 ESCAPE '!' THEN 1 ELSE 2 END
         FROM workstreams w WHERE {}
         UNION ALL
         SELECT 'session',s.id,COALESCE(NULLIF(TRIM(s.title),''),'未命名会话'),CASE WHEN s.source_path LIKE ?1 ESCAPE '!' AND COALESCE(s.cwd,'') NOT LIKE ?1 ESCAPE '!' THEN s.source_path ELSE COALESCE(s.cwd,'') END,s.agent_tool,
                s.archived_at IS NOT NULL,COALESCE(s.last_conversation_at,s.last_activity_at,s.started_at,''),
                CASE WHEN ({SESSION_ID}) THEN -1 WHEN s.title LIKE ?2 ESCAPE '!' THEN 0 WHEN s.title LIKE ?3 ESCAPE '!' THEN 1 ELSE 2 END
         FROM sessions s WHERE {}
         ORDER BY relevance,activity DESC,kind,id LIMIT ?4",
         predicate(ObjectKind::Project),predicate(ObjectKind::Workstream),predicate(ObjectKind::Session))
    };
    let mut candidates = {
        let conn = db.read();
        let mut statement = conn.prepare(&sql)?;
        let read = |r: &rusqlite::Row<'_>| {
            let kind = match r.get::<_, String>(0)?.as_str() {
                "project" => ObjectKind::Project,
                "agent" => ObjectKind::Agent,
                "workstream" => ObjectKind::Workstream,
                _ => ObjectKind::Session,
            };
            Ok(RankedItem {
                item: NavigationItem {
                    kind,
                    ref_id: r.get(1)?,
                    title: r.get(2)?,
                    hint: r.get(3)?,
                    agent: r
                        .get::<_, Option<String>>(4)?
                        .and_then(|s| AgentTool::parse(&s)),
                    archived: r.get(5)?,
                },
                activity: r.get(6)?,
                rank: r.get(7)?,
            })
        };
        let rows = if query.is_empty() {
            statement.query_map([], read)?
        } else {
            statement.query_map(
                params![
                    parsed.pattern,
                    parsed.exact,
                    parsed.prefix,
                    (RESULT_LIMIT + 1) as i64
                ],
                read,
            )?
        };
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    for agent in AgentTool::all() {
        if let Some(rank) = parsed.tool_rank(*agent) {
            candidates.push(RankedItem {
                item: NavigationItem {
                    kind: ObjectKind::AgentTool,
                    ref_id: agent.as_str().to_string(),
                    title: agent.display_name().to_string(),
                    hint: "运行工具 详情".into(),
                    agent: Some(*agent),
                    archived: false,
                },
                rank,
                activity: String::new(),
            });
        }
    }
    if !query.is_empty() {
        let skill_items: Vec<(String, String, String, String)> = if let Some(roots) = roots {
            let cwds = db
                .list_workspace_paths()?
                .into_iter()
                .map(|p| std::path::PathBuf::from(p.canonical_path))
                .filter(|p| p.is_dir())
                .collect::<Vec<_>>();
            let registry = crate::skills::load_skill_registry(db)?;
            let managed_root = home
                .map(|home| home.root.join("skills"))
                .unwrap_or_default();
            let inventory = crate::skills::catalog(roots, &cwds, &registry, &managed_root);
            inventory
                .resources
                .into_iter()
                .map(|r| (r.id, r.name, r.description, r.path))
                .collect()
        } else {
            let registry = crate::skills::load_skill_registry(db)?;
            registry
                .sources
                .into_iter()
                .map(|s| (s.id, s.name, s.description, s.path))
                .collect()
        };

        let mut add = |kind, id: String, name: String, hint: &str, extra: &[&str]| {
            if let Some(rank) = parsed.catalog_rank(&name, &id, extra) {
                candidates.push(RankedItem {
                    item: NavigationItem {
                        kind,
                        title: if name.is_empty() { id.clone() } else { name },
                        ref_id: id,
                        hint: hint.lines().next().unwrap_or_default().trim().into(),
                        agent: None,
                        archived: false,
                    },
                    rank,
                    activity: String::new(),
                });
            }
        };
        for (id, name, description, path) in skill_items {
            add(
                ObjectKind::Skill,
                id,
                name,
                &description,
                &[&description, &path],
            );
        }
        if let Some(home) = home {
            if let Ok(catalog) = crate::agent::list_teams(db, home) {
                for team in catalog.teams {
                    // Only actual members may make a team discoverable. Do
                    // not pull unrelated profiles, project names or task titles
                    // into its search terms.
                    let members =
                        crate::storage::agent_profiles::registered_agents(&db.read(), false)?;
                    let labels = &team.content.labels;
                    let mut extra = vec![
                        team.content.description.as_str(),
                        labels.member.as_str(),
                        labels.project_lead.as_str(),
                        labels.task_lead.as_str(),
                    ];
                    extra.extend(
                        members
                            .iter()
                            .filter(|m| team.member_ids.contains(&m.id))
                            .map(|m| m.name.as_str()),
                    );
                    extra.extend(
                        team.positions
                            .iter()
                            .filter(|p| p.kind == crate::agent::TeamPositionKind::Chief)
                            .map(|p| p.role.content.name.as_str()),
                    );
                    add(
                        ObjectKind::Team,
                        team.version.id,
                        team.content.name,
                        &team.content.description,
                        &extra,
                    );
                }
            }
        }
        for template in crate::schedules::templates(db)? {
            let definition = template.definition;
            add(
                ObjectKind::ScheduleTemplate,
                template.id,
                definition.name,
                &definition.description,
                &[&definition.description],
            );
        }
        if let Some(roots) = roots {
            for entry in crate::packages::discover(roots).packages {
                add(
                    ObjectKind::Package,
                    entry.id,
                    entry.name,
                    entry.marketplace.as_deref().unwrap_or(&entry.description),
                    &[
                        &entry.description,
                        entry.marketplace.as_deref().unwrap_or_default(),
                        entry.install_path.as_deref().unwrap_or_default(),
                    ],
                );
            }
        }
    }
    candidates.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then_with(|| b.activity.cmp(&a.activity))
            .then_with(|| a.item.kind.cmp(&b.item.kind))
            .then_with(|| a.item.ref_id.cmp(&b.item.ref_id))
    });
    let has_more = candidates.len() > RESULT_LIMIT;
    candidates.truncate(RESULT_LIMIT);
    Ok(NavigationResults {
        items: candidates.into_iter().map(|c| c.item).collect(),
        has_more,
    })
}
