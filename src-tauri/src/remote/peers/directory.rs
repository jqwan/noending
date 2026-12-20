//! Extra contact information is available only on the same-account mail pull.
//! It is descriptive, never an authority, sender, receiver or local task key.
use super::*;
use crate::{
    agent::{self, TeamPositionKind},
    domain::AgentTool,
    terminal::TerminalSummary,
    workspace::task_space,
};
use rusqlite::Connection;
use std::collections::BTreeSet;
use uuid::Uuid;

pub(super) type Details = BTreeMap<String, Detail>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Detail {
    agent_id: Uuid,
    specialty: String,
    roles: Option<BTreeSet<Role>>,
    tool: AgentTool,
    state: State,
    last_activity_at: Option<String>,
    work: Work,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Role {
    Chief,
    ProjectLead,
    TaskLead,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum State {
    Busy,
    Waiting,
    Idle,
    Running,
    External,
    Unknown,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Work {
    lead_count: Option<u32>,
    task_count: u32,
    item_count: u32,
    active_count: u32,
    blocked_count: u32,
    review_count: u32,
}

impl Detail {
    pub(super) fn valid(&self) -> bool {
        !self.agent_id.is_nil()
            && self.specialty.chars().count() <= 80
            && !self.specialty.chars().any(char::is_control)
            && self.last_activity_at.as_deref().is_none_or(valid_date)
            && self.work.task_count <= self.work.item_count
            && self.work.active_count as u64
                + self.work.blocked_count as u64
                + self.work.review_count as u64
                == self.work.item_count as u64
    }
}

fn valid_date(s: &str) -> bool {
    s.len() <= 64 && DateTime::parse_from_rfc3339(s).is_ok()
}

// No remote session has a local task_details scope. Aggregate only current
// assignments, without selecting task names, item text or task identifiers.
fn assignments(tx: &Connection) -> CliResult<BTreeMap<String, Work>> {
    let mut stmt = tx.prepare(
        "SELECT f.executor_id,count(DISTINCT i.task_id),count(*),
                sum(f.status='active'),sum(f.status='blocked'),sum(f.status='review')
         FROM task_item_flow f JOIN task_items i ON i.id=f.item_id
         JOIN workstreams w ON w.id=i.task_id LEFT JOIN task_flow t ON t.task_id=w.id
         WHERE w.visibility='normal' AND coalesce(t.status,'pending') NOT IN ('completed','cancelled')
           AND f.executor_id IS NOT NULL AND f.status IN ('active','blocked','review')
         GROUP BY f.executor_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            Work {
                lead_count: None,
                task_count: r.get(1)?,
                item_count: r.get(2)?,
                active_count: r.get(3)?,
                blocked_count: r.get(4)?,
                review_count: r.get(5)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn roles(tx: &Connection, team: &agent::Team, id: Uuid) -> CliResult<BTreeSet<Role>> {
    let mut roles = BTreeSet::new();
    for seat in team.positions.iter().filter(|s| s.members.contains(&id)) {
        let (role, sql) = match seat.kind {
            TeamPositionKind::Chief => {
                roles.insert(Role::Chief);
                continue;
            }
            TeamPositionKind::ProjectLead => (
                Role::ProjectLead,
                "SELECT EXISTS(SELECT 1 FROM projects WHERE id=? AND visibility='normal')",
            ),
            TeamPositionKind::TaskLead => (
                Role::TaskLead,
                "SELECT EXISTS(SELECT 1 FROM workstreams WHERE id=? AND visibility='normal')",
            ),
            _ => continue,
        };
        if !roles.contains(&role)
            && tx.query_row(sql, [&seat.target_id], |r| r.get::<_, bool>(0))?
        {
            roles.insert(role);
        }
    }
    Ok(roles)
}

// A held native writer is evidence of presence only. Look up one exact
// UUID in the host's configured Codex root, never a path from the sender.
fn external_state(tool: AgentTool, root: Option<&Path>, native: &str) -> State {
    if tool == AgentTool::Codex
        && uuid(native)
        && root.is_some_and(|root| {
            matches!(
                crate::adapters::codex::inbox::Writer::detect(root, native),
                Ok(Some(_))
            )
        })
    {
        State::External
    } else {
        State::Unknown
    }
}

fn live_states(terminals: &[TerminalSummary]) -> BTreeMap<&str, State> {
    let mut states = BTreeMap::new();
    for terminal in terminals.iter().filter(|t| t.live) {
        let Some(id) = terminal.session_id.as_deref() else {
            continue;
        };
        let state = match json!(terminal.activity.state).as_str() {
            Some("working") => State::Busy,
            Some("waiting") => State::Waiting,
            Some("idle" | "completed" | "failed" | "interrupted") => State::Idle,
            _ => State::Running,
        };
        states.entry(id).or_insert(state);
    }
    states
}

pub(super) fn read(
    db: &Db,
    home: &NoEndingHome,
    terminals: Option<&[TerminalSummary]>,
) -> CliResult<(Vec<Card>, BTreeSet<String>, Details)> {
    // No file/channel lease or network operation inside this snapshot.
    let _lock = agent::lock(home)?;
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    let cards = {
        let mut stmt = tx.prepare(&format!("{CARDS} ORDER BY s.id"))?;
        let rows = stmt.query_map([], row)?;
        rows.collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|c| uuid(&c.id))
            .collect()
    };
    let mut agents = BTreeSet::new();
    let mut details = Details::new();
    let mut stmt = tx.prepare(
        "SELECT a.agent_id,a.workspace_path_id,s.id,s.cwd,s.agent_tool,coalesce(s.last_activity_at,s.started_at),s.root_native_session_id
         FROM project_agents a JOIN workspace_paths w ON w.id=a.workspace_path_id AND w.project_id=a.project_id
         JOIN projects p ON p.id=a.project_id JOIN sessions s ON s.workspace_path_id=w.id
         WHERE p.visibility='normal' AND s.archived_at IS NULL ORDER BY a.agent_id,s.id")?;
    let mut rows = stmt.query([])?;
    let mut profiles = BTreeMap::new();
    let states = live_states(terminals.unwrap_or_default());
    let mut work = None;
    let codex = std::cell::OnceCell::new();
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        let path: String = row.get(1)?;
        let session: String = row.get(2)?;
        if !uuid(&raw) || !uuid(&session) {
            continue;
        }
        let id = Uuid::parse_str(&raw).map_err(|_| invalid())?;
        if let std::collections::btree_map::Entry::Vacant(e) = profiles.entry(id) {
            e.insert(if agent::archive_path_id(home, id)? == path {
                agent::ContactProfile::load(&tx, home, &path)?
            } else {
                None
            });
        }
        let Some(profile) = &profiles[&id] else {
            continue;
        };
        if !profile.matches(row.get::<_, Option<String>>(3)?.as_deref()) {
            continue;
        }
        agents.insert(session.clone());
        if terminals.is_none() {
            continue;
        }
        let Some(tool) = AgentTool::parse(&row.get::<_, String>(4)?) else {
            continue;
        };
        if work.is_none() {
            work = Some(assignments(&tx)?);
        }
        let state = match states.get(session.as_str()) {
            Some(state) => *state,
            None if tool == AgentTool::Codex => {
                let root = codex.get_or_init(|| {
                    crate::platform::paths::resolve_agent_data_dir(AgentTool::Codex)
                });
                external_state(tool, root.as_deref(), &row.get::<_, String>(6)?)
            }
            None => State::Unknown,
        };
        details.insert(
            session.clone(),
            Detail {
                agent_id: id,
                specialty: profile.specialty.clone(),
                roles: None,
                tool,
                state,
                last_activity_at: row.get::<_, Option<String>>(5)?.filter(|v| valid_date(v)),
                work: work
                    .as_mut()
                    .and_then(|w| w.remove(&session))
                    .unwrap_or_default(),
            },
        );
    }
    if !details.is_empty() {
        // Broken or absent appointments cannot block the underlying mail service.
        if let Ok(Some(team)) = agent::contact_team_snapshot(&tx, home) {
            let mut duties = BTreeMap::new();
            for (session, detail) in &mut details {
                let id = detail.agent_id;
                if let std::collections::btree_map::Entry::Vacant(e) = duties.entry(id) {
                    let mut leads = BTreeMap::<String, u32>::new();
                    let seats = roles(&tx, &team, id)?;
                    if !seats.is_empty() {
                        for (_, owner) in task_space::lead_sessions(&tx, &team, id, home)? {
                            *leads.entry(owner).or_default() += 1;
                        }
                    }
                    e.insert((seats, leads));
                }
                let (roles, leads) = &duties[&id];
                detail.roles = Some(roles.clone());
                detail.work.lead_count = Some(leads.get(session).copied().unwrap_or_default());
            }
        }
    }
    Ok((cards, agents, details))
}

#[test]
fn external_requires_a_live_writer_for_the_exact_canonical_codex_id() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("thread-writer-locks");
    std::fs::create_dir(&dir).unwrap();
    let id = "abcde123-1234-4567-8abc-123456789abc";
    let lock = dir.join(format!("{id}.lock"));
    let writer = crate::platform::file_lock::exclusive(&lock).unwrap();
    let detect = |tool, id: &str| external_state(tool, Some(root), id);
    assert!(matches!(detect(AgentTool::Codex, id), State::External));
    assert!(matches!(detect(AgentTool::ClaudeCode, id), State::Unknown));
    assert!(matches!(
        detect(AgentTool::Codex, &id.to_uppercase()),
        State::Unknown
    ));
    assert!(matches!(
        detect(AgentTool::Codex, &new_id()),
        State::Unknown
    ));
    drop(writer);
    assert!(matches!(detect(AgentTool::Codex, id), State::Unknown));
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    assert!(matches!(detect(AgentTool::Codex, id), State::Unknown));
}
