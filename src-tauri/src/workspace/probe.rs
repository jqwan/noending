//! Read-only path probing for the "pick a working directory" UI.
//!
//! [`probe_workspace_path`] reports what the attacher would decide about a
//! string and which Project it would land in; it is advisory only — the
//! attacher's `Ok(None)` inside the caller's transaction stays the authority.
//! The probe derives its answer from the same observation the attacher runs, so
//! the two can disagree only about timing, never about facts.
//! [`list_recent_workspace_paths`] unions the WorkspacePath registry with Session
//! cwd history for the picker; nothing here creates a WorkspacePath.
//!
//! Both run on the `Db` read half and never observe inside a write guard
//! (a `git` call never holds the DB lock).

use serde::Serialize;

use crate::domain::{git_state, GitDetection};
use crate::error::Result;
use crate::storage::workspace::{
    find_git_identity_by_common_dir_conn, get_project_conn, get_workspace_path_conn,
    project_by_git_id_conn,
};
use crate::storage::Db;
use crate::workspace::identity::auto_project_name;
use crate::workspace::project::{
    find_directory_group_project_conn, resolve_common_dir, WorkspacePolicy,
};
use crate::workspace::resolver::{
    exists_on_disk, is_observable, ProbeRejection, WorkspaceObserving,
};

/// [`PathProbe::status`] — why the string is not a WorkspacePath right now.
/// Serialized mirror of [`ProbeRejection`] (whose variants carry the meanings)
/// plus the attachable `Ok` face, for UI feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Ok,
    Unresolvable,
    Reserved,
    Home,
}

/// The Project a path would land in, predicted read-only. `known = false`
/// means the commit would CREATE it with the reported (automatic) name.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectHint {
    pub id: Option<String>,
    pub name: Option<String>,
    pub known: bool,
}

/// One path as the picker's feedback line renders it. Every field is an
/// observation or a read — a probe must never turn the registry's rows into
/// promises the attacher has not made.
#[derive(Debug, Clone, Serialize)]
pub struct PathProbe {
    pub raw: String,
    pub status: ProbeStatus,
    pub canonical_path: Option<String>,
    pub exists: bool,
    /// `detected | none | unavailable` — the resolver's fresh evidence, not the
    /// stored row (which a reconcile may not have refreshed yet).
    pub git_state: Option<String>,
    pub git_kind: Option<String>,
    pub project: Option<ProjectHint>,
}

/// What would happen if this raw string were attached as a working path?
///
/// Pure reads: the observation runs exactly like the attacher's, then the
/// registry is consulted for the Project prediction — a known path keeps its
/// Project, a fresh Git family joins the Project that owns the family, and
/// anything else would start a new one with the automatic name.
pub fn probe_workspace_path(
    db: &Db,
    observing: &dyn WorkspaceObserving,
    policy: &dyn WorkspacePolicy,
    raw: &str,
) -> Result<PathProbe> {
    let trimmed = raw.trim();
    let mut probe = PathProbe {
        raw: raw.to_string(),
        status: ProbeStatus::Unresolvable,
        canonical_path: None,
        exists: false,
        git_state: None,
        git_kind: None,
        project: None,
    };
    if trimmed.is_empty() {
        return Ok(probe);
    }

    let observation = super::archive_paths::observation(policy, trimmed)
        .unwrap_or_else(|| observing.observe(trimmed));
    if !is_observable(&observation) {
        probe.status = match observing.probe_rejection(trimmed) {
            ProbeRejection::Reserved => ProbeStatus::Reserved,
            ProbeRejection::Home => ProbeStatus::Home,
            ProbeRejection::Unresolvable => ProbeStatus::Unresolvable,
        };
        return Ok(probe);
    }

    probe.status = ProbeStatus::Ok;
    probe.canonical_path = Some(observation.canonical_path.clone());
    probe.exists = observation.exists;
    let (state, kind) = match &observation.git {
        GitDetection::Detected { kind, .. } => (
            git_state::DETECTED.to_string(),
            Some(kind.as_str().to_string()),
        ),
        // "Could not ask" is its own line in the UI — never quietly "none".
        GitDetection::Unavailable => ("unavailable".to_string(), None),
        GitDetection::None | GitDetection::Missing => (git_state::NONE.to_string(), None),
    };
    probe.git_state = Some(state);
    probe.git_kind = kind;

    let conn = db.read();
    if policy.in_storage_home(&observation.canonical_path) {
        if let Some(id) = super::archive_paths::owner(&conn, policy, &observation.canonical_path)? {
            let project = get_project_conn(&conn, &id)?;
            probe.project = Some(ProjectHint {
                id: Some(id),
                known: project.is_some(),
                name: project.map(|p| p.name),
            });
            return Ok(probe);
        }
    }
    probe.project = Some(
        match get_workspace_path_conn(&conn, &observation.path_id)? {
            Some(row) => ProjectHint {
                id: Some(row.project_id.clone()),
                name: get_project_conn(&conn, &row.project_id)?.map(|p| p.name),
                known: true,
            },
            None => {
                let bucket_label = if matches!(observation.git, GitDetection::Detected { .. }) {
                    None
                } else {
                    policy.chat_bucket(&observation.canonical_path)
                };
                let family_project = match &observation.git {
                    GitDetection::Detected { common_dir, .. } => {
                        let common = resolve_common_dir(common_dir);
                        if let Some(owner) = super::archive_git::owner(
                            &conn,
                            policy,
                            &observation.git,
                            &observation.canonical_path,
                        )? {
                            Some(owner)
                        } else if common.is_empty() {
                            None
                        } else {
                            find_git_identity_by_common_dir_conn(&conn, &common)?
                                .map(|identity| identity.id)
                                .and_then(|git_id| {
                                    project_by_git_id_conn(&conn, &git_id).ok().flatten()
                                })
                        }
                    }
                    _ => match bucket_label {
                        Some(label) => find_directory_group_project_conn(&conn, label, policy)?,
                        None => None,
                    },
                };
                match family_project {
                    // An identity without a Project cannot happen (the
                    // Project is created with the family); if the data says
                    // otherwise, "would create one" stays the honest prediction.
                    Some(project) => ProjectHint {
                        id: Some(project.id),
                        name: Some(project.name),
                        known: true,
                    },
                    None => ProjectHint {
                        id: None,
                        name: Some(
                            bucket_label
                                .map(str::to_owned)
                                .unwrap_or_else(|| auto_project_name(&observation.canonical_path)),
                        ),
                        known: false,
                    },
                }
            }
        },
    );
    Ok(probe)
}

/// One entry of the picker's "recent / known directories" list. `known = false`
/// entries come straight from Session cwd history and are NOT WorkspacePaths
/// yet — attaching one is still the user's explicit act.
#[derive(Debug, Clone, Serialize)]
pub struct RecentWorkspacePath {
    pub path: String,
    pub known: bool,
    pub exists: bool,
    pub project_name: Option<String>,
    pub git_state: Option<String>,
    pub git_kind: Option<String>,
    pub last_used_at: Option<String>,
}

/// The picker's candidate list: known WorkspacePaths plus Session cwds the
/// registry has never seen, ranked by the most recent session activity under
/// each directory. Trashed Sessions still count as usage — they were real work
/// in a real directory, and the trash says so about the Session, not the path.
///
/// Unknown cwds are normalized and existence-checked, but never probed
/// with git: a picker listing must stay cheap, and the per-entry probe run
/// answers that properly once the user focuses a candidate.
pub fn list_recent_workspace_paths(
    db: &Db,
    policy: &dyn WorkspacePolicy,
    limit: usize,
) -> Result<Vec<RecentWorkspacePath>> {
    let conn = db.read();

    let mut known_ids = std::collections::HashSet::new();
    let mut out: Vec<RecentWorkspacePath> = Vec::new();
    {
        let mut st = conn.prepare(
            "SELECT wp.canonical_path, wp.id, wp.exists_on_disk, wp.git_state, wp.git_kind,
                    p.name,
                    (SELECT MAX(s.last_activity_at) FROM sessions s
                      WHERE s.workspace_path_id = wp.id) AS activity
             FROM workspace_paths wp
             LEFT JOIN projects p ON p.id = wp.project_id",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? != 0,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?;
        for row in rows {
            let (path, id, exists, git_state, git_kind, project_name, activity) = row?;
            known_ids.insert(id);
            out.push(RecentWorkspacePath {
                path,
                known: true,
                exists,
                project_name,
                git_state,
                git_kind,
                last_used_at: activity,
            });
        }
    }

    // Session cwds the registry has never seen. Grouping in SQL collapses the
    // many-sessions-one-directory case into one entry with its latest activity.
    {
        let mut st = conn.prepare(
            "SELECT cwd, MAX(last_activity_at) FROM sessions
             WHERE cwd IS NOT NULL AND TRIM(cwd) <> ''
             GROUP BY cwd",
        )?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        for row in rows {
            let (cwd, activity) = row?;
            let Some(canonical) = crate::workspace::normalize_path(cwd.trim()) else {
                continue;
            };
            let id = crate::workspace::path_identity(&canonical);
            if known_ids.contains(&id) {
                continue;
            }
            if !policy.in_storage_home(&canonical) && policy.is_reserved(&canonical) {
                continue;
            }
            // Dedupe distinct raw spellings of one directory against entries
            // this loop already produced.
            if out
                .iter()
                .any(|e| !e.known && crate::workspace::identity::same_location(&e.path, &canonical))
            {
                continue;
            }
            known_ids.insert(id);
            let exists = exists_on_disk(&canonical);
            out.push(RecentWorkspacePath {
                path: canonical,
                known: false,
                exists,
                project_name: None,
                git_state: None,
                git_kind: None,
                last_used_at: activity,
            });
        }
    }

    // RFC3339 UTC timestamps compare correctly as strings (storage::now's one
    // format); `None` ranks last so a directory with no activity still shows.
    out.sort_by(|a, b| b.last_used_at.cmp(&a.last_used_at));
    out.truncate(limit);
    Ok(out)
}

/// Lookup of an existing Project, never the picker's "would create" hint.
#[derive(Debug, Serialize)]
pub struct ProjectResolution {
    pub found: bool,
    pub query_path: String,
    pub project: Option<crate::domain::Project>,
    pub matched_path: Option<String>,
    pub matched_by: Option<&'static str>,
    pub reason: Option<&'static str>,
}

/// Match the nearest registered directory, stopping at independent repository
/// boundaries. New worktrees may resolve through an existing Git family, but
/// lookup never registers them or changes any stored ownership.
pub fn resolve_project(
    db: &Db,
    observing: &dyn WorkspaceObserving,
    policy: &dyn WorkspacePolicy,
    raw: &str,
) -> Result<ProjectResolution> {
    use super::{identity, resolver};
    let canonical =
        identity::normalize_path(raw).ok_or_else(|| crate::error::other("需要绝对目录路径"))?;
    if !exists_on_disk(&canonical) {
        return Err(crate::error::other("目录不存在或不可访问"));
    }
    let mut answer = ProjectResolution {
        found: false,
        query_path: canonical.clone(),
        project: None,
        matched_path: None,
        matched_by: None,
        reason: Some("not_registered"),
    };
    if policy.in_storage_home(&canonical) {
        let conn = db.read();
        let id = match super::archive_paths::owner(&conn, policy, &canonical)? {
            Some(id) => id,
            None => {
                let exact = get_workspace_path_conn(&conn, &identity::path_identity(&canonical))?;
                let Some(row) = exact else { return Ok(answer) };
                if crate::storage::agent_profiles::path_for_project(&conn, &row.project_id)?
                    .is_some()
                {
                    return Ok(answer);
                }
                row.project_id
            }
        };
        answer.project = get_project_conn(&conn, &id)?;
        if answer.project.is_some() {
            answer.found = true;
            answer.reason = None;
            // Preserve the public exact-directory contract used to resolve an
            // agent identity. Scope ownership alone never identifies an agent.
            let exact = get_workspace_path_conn(&conn, &identity::path_identity(&canonical))?;
            let physical = resolver::physical_directory(&canonical);
            let physical_match = if exact.as_ref().is_some_and(|path| path.project_id == id) {
                None
            } else {
                crate::storage::workspace::list_workspace_paths_for_project_conn(&conn, &id)?
                    .into_iter()
                    .find(|path| {
                        physical.as_ref().is_some_and(|p| {
                            resolver::physical_directory(&path.canonical_path)
                                .is_some_and(|stored| identity::same_location(p, &stored))
                        })
                    })
            };
            let (matched_by, path) = if let Some(row) = exact.filter(|path| path.project_id == id) {
                ("exact_path", row.canonical_path)
            } else if let Some(row) = physical_match {
                ("physical_path", row.canonical_path)
            } else {
                ("storage_home", canonical)
            };
            answer.matched_path = Some(path);
            answer.matched_by = Some(matched_by);
        }
        return Ok(answer);
    }
    if policy.is_reserved(&canonical) {
        answer.reason = Some("reserved");
        return Ok(answer);
    }
    let mut physical_paths = None;
    for ancestor in std::path::Path::new(&canonical).ancestors() {
        crate::platform::cancellation::check()?;
        let path = ancestor.to_string_lossy();
        match observing.probe_rejection(&path) {
            ProbeRejection::Reserved => {
                answer.reason = Some("reserved");
                return Ok(answer);
            }
            ProbeRejection::Home => {
                answer.reason = Some("home");
                return Ok(answer);
            }
            _ => {}
        }
        let exact = db.get_workspace_path(&identity::path_identity(&path))?;
        let registered = if exact.is_some() {
            exact
        } else {
            if physical_paths.is_none() {
                physical_paths = Some(
                    db.list_workspace_paths()?
                        .into_iter()
                        .filter_map(|registered| {
                            resolver::physical_directory(&registered.canonical_path)
                                .map(|physical| (registered, physical))
                        })
                        .collect::<Vec<_>>(),
                );
            }
            let candidates = physical_paths.as_ref().unwrap();
            let physical = resolver::physical_directory(&path);
            let matches: Vec<_> = candidates
                .iter()
                .filter(|(_, stored)| {
                    physical
                        .as_ref()
                        .is_some_and(|p| identity::same_location(p, stored))
                })
                .map(|(registered, _)| registered)
                .collect();
            if matches
                .first()
                .is_some_and(|first| matches.iter().any(|row| row.project_id != first.project_id))
            {
                answer.reason = Some("ambiguous_paths");
                return Ok(answer);
            }
            matches.first().map(|row| (*row).clone())
        };
        if let Some(registered) = registered {
            answer.project = db.get_project(&registered.project_id)?;
            if answer.project.is_some() {
                answer.found = true;
                answer.matched_by = Some(if !identity::same_location(&path, &canonical) {
                    "ancestor_path"
                } else if identity::same_location(&path, &registered.canonical_path) {
                    "exact_path"
                } else {
                    "physical_path"
                });
                answer.matched_path = Some(registered.canonical_path);
                answer.reason = None;
                return Ok(answer);
            }
        }
        // Plain ancestors need only a metadata check, not a Git subprocess.
        if !resolver::has_repository_marker(&path) {
            continue;
        }
        let probe = probe_workspace_path(db, observing, policy, &path)?;
        if probe.git_state.as_deref() == Some("detected") {
            if let Some(id) = probe.project.and_then(|hint| hint.id) {
                answer.project = db.get_project(&id)?;
                if answer.project.is_some() {
                    answer.found = true;
                    answer.matched_by = Some("git_family");
                    answer.matched_path = Some(path.into_owned());
                    answer.reason = None;
                    return Ok(answer);
                }
            }
            answer.reason = Some("unregistered_repository");
        } else {
            answer.reason = Some(if probe.git_state.as_deref() == Some("unavailable") {
                "git_unavailable"
            } else {
                "unregistered_repository"
            });
        }
        // An unknown or uninspectable repository cannot inherit its outer Project.
        return Ok(answer);
    }
    Ok(answer)
}
