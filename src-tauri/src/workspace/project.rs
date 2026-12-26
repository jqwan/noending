//! Project projection — the WorkspacePath registry and every ownership rule.
//!
//! Two entry points, and the ONLY writers of `workspace_paths.project_id` and
//! `projects.git_id`:
//!
//! ```text
//! ensure_workspace_path(db, observation) -> Result<WorkspacePath>
//! reconcile_workspace_path(db, path_id)  -> Result<WorkspacePath>
//! ```
//!
//! The decision table, in one place:
//!
//! * known ordinary path, no Git now → keep Project + `git_id`; `detected → missing`
//! * confirmed Git removal in chat directories → return to application grouping
//! * new path, no Git → create a path-backed Project (`git_id = NULL`)
//!   (default chat directories instead join their app's shared Project)
//! * new path, Git `G` known to Project B → join B
//! * new path, Git `G` unrecognized → create `git_identities` row + git-backed Project
//! * known path upgrades to `G` → adopt in place, or merge into `G`'s Project
//!   (a shared chat Project moves only the path that supplied Git evidence)
//! * known path reports a different `G2` → reassign only this path; retain the old Project
//!
//! Hard rules:
//!
//! * `projects.git_id` is UNIQUE when non-null and `workspace_paths.project_id`
//!   is NOT NULL: a WorkspacePath belongs to exactly one Project.
//! * Split-created projects inherit the source archive state; joining an existing
//!   project keeps the destination state, and in-place conversions keep their own.
//! * Projects and registered paths are never automatically garbage-collected.
//!   Explicit cleanup may remove missing paths without session references.
//!   Users can archive any project independently of its tasks and sessions.
//! * Permanent deletion requires archive state, no associated sessions and
//!   only finished tasks with no outstanding dispatch. Tasks without a
//!   surviving local project are removed with the selected projects.
//!   Chat projects keep their shared directory registration. Deleting a project
//!   that owns profiles also deletes those profiles and their managed directories.
//! * `name_customized` wins over every automatic rename, and automatic naming
//!   happens at Project creation only: no reconcile, worktree discovery or merge
//!   renames an existing row (a merge may only carry a `name_customized` name
//!   into a survivor that has none).
//! * Reconcile must not hold the DB mutex across a `git` call, must not write
//!   task project associations, and must not advance any cursor.
//! * `git_identities.id` is app-assigned (uuid), unlike `workspace_paths.id`
//!   which is derived from the path.
//! * WorkspacePath / Project mutations must re-index the affected search rows
//!   (Session metadata and message projections).
//!
//! A merge only ever moves a *path-backed* Project's paths (one with no family
//! identity of its own); a *git-backed* Project keeps its other paths when one of
//! them reports a different family. Evidence is per-path, so swallowing paths
//! that produced none would invent membership.

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::domain::{
    git_state, GitDetection, GitWorktreeKind, Project, ProjectKind, ProjectPurpose,
    SessionListItem, WorkspaceObservation, WorkspacePath, Workstream,
};
use crate::error::{other, Result};
use crate::storage::workspace::{
    adopt_git_identity_conn, clear_git_identity_conn, delete_merged_project_conn,
    ensure_git_identity_conn, get_project_conn, get_workspace_path_conn,
    insert_workspace_path_conn, list_workspace_paths_for_project_conn, project_by_git_id_conn,
    reassign_workspace_path_project_conn, record_project_merge_conn, scan_workspace_paths_conn,
    set_project_name_conn, update_workspace_path_observation_conn,
};
use crate::storage::{new_id, now, upsert_project_conn, Db};
use crate::workspace::identity::{auto_project_name, normalize_path, path_identity, same_location};
use crate::workspace::resolver::WorkspaceObserving;
use crate::workspace::WorkspaceAttaching;

/// What the Project policy may ask about the surrounding world without touching
/// it. `workspace::home` provides the real implementation; this seam exists so
/// ownership rules are testable with a scripted answer instead of a Home
/// directory on disk.
pub trait WorkspacePolicy {
    fn storage_root(&self) -> Option<&str> {
        None
    }
    fn in_storage_home(&self, _path: &str) -> bool {
        false
    }
    /// Paths excluded from ordinary project discovery. Storage ownership is resolved first.
    fn is_reserved(&self, canonical_path: &str) -> bool {
        let _ = canonical_path;
        false
    }
    /// Application-owned chat roots on this host (Codex, Qoder and WorkBuddy).
    fn chat_bucket(&self, canonical_path: &str) -> Option<&'static str> {
        crate::platform::paths::app_chat_bucket_of(canonical_path)
    }
    /// Paths requiring user-initiated access are kept out of background probes.
    fn defer_background_probe(&self, _canonical_path: &str) -> bool {
        false
    }
    /// Is this directory actually on this machine right now?
    ///
    /// Existence is an *observation*, and this layer never reads the
    /// filesystem, so it asks rather than computing. Deliberately no default
    /// body: an implementor that has not been wired to a real host must choose
    /// an answer out loud, not inherit a guess about the user's disk.
    fn exists_on_disk(&self, canonical_path: &str) -> bool;
}

/// The policy for a registry that has no NoEnding Home in play yet (tests, and
/// any caller that has not resolved one): nothing is reserved.
pub struct UnrestrictedWorkspace;

pub fn project_purpose(
    _project_id: &str,
    paths: &[String],
    policy: &dyn WorkspacePolicy,
) -> Option<ProjectPurpose> {
    if paths.iter().any(|p| policy.chat_bucket(p).is_some()) {
        Some(ProjectPurpose::Chat)
    } else {
        None
    }
}

pub fn project_kind(
    project: &Project,
    paths: &[String],
    policy: &dyn WorkspacePolicy,
) -> ProjectKind {
    if project.git_id.is_some() {
        ProjectKind::Git
    } else if paths.iter().any(|p| policy.chat_bucket(p).is_some()) {
        ProjectKind::DirectoryGroup
    } else {
        ProjectKind::SingleDirectory
    }
}

impl WorkspacePolicy for UnrestrictedWorkspace {
    fn exists_on_disk(&self, canonical_path: &str) -> bool {
        super::resolver::exists_on_disk(canonical_path)
    }
}

/// The WorkspacePath registry for one database. Holds the two things the layer
/// needs beyond SQL: who observes paths, and what the surrounding Home forbids.
pub struct ProjectProjection<'a> {
    observer: &'a dyn WorkspaceObserving,
    policy: &'a dyn WorkspacePolicy,
}

impl<'a> ProjectProjection<'a> {
    pub fn new(observer: &'a dyn WorkspaceObserving) -> Self {
        Self {
            observer,
            policy: &UnrestrictedWorkspace,
        }
    }

    pub fn with_policy(
        observer: &'a dyn WorkspaceObserving,
        policy: &'a dyn WorkspacePolicy,
    ) -> Self {
        Self { observer, policy }
    }

    pub fn observer(&self) -> &dyn WorkspaceObserving {
        self.observer
    }

    pub fn policy(&self) -> &dyn WorkspacePolicy {
        self.policy
    }
}

fn push_unique(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|known| known == id) {
        list.push(id.to_string());
    }
}

/// The result of applying one observation to the registry.
#[derive(Debug, Clone)]
pub struct EnsureOutcome {
    /// The path row AFTER the decision, so a reassignment is visible to the
    /// caller without a second read.
    pub path: WorkspacePath,
    /// Sibling worktrees pulled in as new WorkspacePaths. They join the same
    /// Project; they are never added to any Workstream's path list.
    pub discovered: Vec<WorkspacePath>,
}

/// A Project fold. `survivor` / `loser` are the outcome of
/// [`pick_canonical`], which is deterministic, so a replayed ingest batch merges
/// the same pair the same way round.
#[derive(Debug, Clone)]
pub struct MergeOutcome {
    pub survivor: String,
    pub loser: String,
    pub moved_paths: Vec<String>,
    /// Set when the survivor took the loser's user-chosen name.
    pub adopted_name: Option<String>,
}

/// One reconcile sweep.
#[derive(Debug, Default, Clone)]
pub struct ReconcileReport {
    pub scanned: usize,
    /// Swept paths observed as absent from disk this round. It is
    /// the refresh summary's "N 个目录变为不可用".
    pub missing_paths: usize,
    /// Paths that ended up under a different Project than they started.
    pub moved_paths: usize,
    /// New WorkspacePaths discovered through Git worktree listings.
    pub discovered_paths: Vec<String>,
    /// Paths that could not be observed or committed. One bad path never aborts
    /// the sweep: a filesystem or `git` problem must not become a user-visible
    /// failure, and the registry is per-path independent anyway.
    pub failed: Vec<(String, String)>,
}

/// The single door for "this path exists and belongs somewhere".
///
/// Runs inside the CALLER's transaction, so path registration commits together
/// with everything derived from it, including session search metadata.
pub fn ensure_workspace_path_conn(
    conn: &Connection,
    observation: &WorkspaceObservation,
    policy: &dyn WorkspacePolicy,
) -> Result<EnsureOutcome> {
    let raw = observation.canonical_path.trim();
    if raw.is_empty() {
        return Err(other(
            "ensure_workspace_path 需要一个已规范化的绝对路径（observation.canonical_path 为空）",
        ));
    }
    // Identity is recomputed from the canonical spelling and nowhere else. An
    // observation whose own `path_id` copy disagrees would put the same directory
    // under two keys and split every chain that reads through it, so this door
    // refuses it; [`WorkspaceAttaching::ensure_path`] turns the same contradiction
    // into `Ok(None)` so one bad string cannot fail an ingest run.
    let canonical = normalize_path(raw).unwrap_or_else(|| raw.to_string());
    let id = path_identity(&canonical);
    if observation.path_id != id {
        return Err(other(format!(
            "观察与 workspace::identity 冲突：path_id {} 不是 {canonical} 的身份",
            observation.path_id
        )));
    }
    let archive = super::archive_git::owner(conn, policy, &observation.git, &canonical)?;
    if policy.in_storage_home(&canonical) {
        let Some(profile) = &archive else {
            return super::archive_paths::attach(conn, policy, observation);
        };
        if super::archive_paths::owner(conn, policy, &canonical)?.as_deref()
            != Some(profile.id.as_str())
        {
            return Err(other("工作树与智能体档案归属不同，不能自动合并"));
        }
    }
    if policy.is_reserved(&canonical) {
        return Err(other(format!(
            "保留的 NoEnding Home 路径不会成为 WorkspacePath: {canonical}"
        )));
    }

    let family = git_family(conn, &observation.git)?;
    if let Some(f) = &family {
        let owner = project_by_git_id_conn(conn, &f.git_id)?;
        if let Some(profile) = &archive {
            if profile.git_id.as_ref().is_some_and(|id| id != &f.git_id) {
                return Err(other("智能体档案已关联其他 Git 仓库"));
            }
            if let Some(previous) = owner.filter(|old| old.id != profile.id) {
                // Preserve the profile project ID if an older version registered
                // its external worktree before discovering the archive repository.
                merge_projects_conn(conn, &profile.id, &previous.id)?;
            } else if profile.git_id.is_none() {
                adopt_git_identity_conn(conn, &profile.id, &f.git_id)?;
            }
        } else if let Some(existing) = owner {
            if crate::storage::agent_profiles::path_for_project(conn, &existing.id)?.is_some() {
                return Err(other("无法核实智能体工作树的所属仓库"));
            }
        }
    }
    let known = get_workspace_path_conn(conn, &id)?;
    let (mut state, kind) = next_git_observation(known.as_ref(), &observation.git, &family);
    let mut discovered = Vec::new();

    match known {
        // A path the registry has never seen always ends up under a Project,
        // because `project_id` is NOT NULL. A recognized family joins its
        // existing Project; otherwise a Project is created, git-backed only when
        // there is evidence to back it.
        None => {
            let project_id = match &family {
                Some(f) => match project_by_git_id_conn(conn, &f.git_id)? {
                    Some(owner) => owner.id,
                    None => create_project_row(conn, &canonical, Some(&f.git_id), "normal")?.id,
                },
                None => {
                    // A chat scratch directory joins its agent tool's ONE bucket;
                    // everything else becomes its own path-backed Project.
                    match policy.chat_bucket(&canonical) {
                        Some(label) => {
                            directory_group_project(conn, label, &canonical, policy, "normal")?.id
                        }
                        None => create_project_row(conn, &canonical, None, "normal")?.id,
                    }
                }
            };
            insert_workspace_path_conn(conn, &canonical, &project_id)?;
        }
        // A known path keeps its Project unless THIS path's own evidence says
        // otherwise.
        Some(row) => {
            let mine = get_project_conn(conn, &row.project_id)?
                .ok_or_else(|| other(format!("WorkspacePath {} 指向了不存在的 Project", row.id)))?;
            match &family {
                None => {
                    let group = policy.chat_bucket(&canonical);
                    let confirmed_plain = observation.exists
                        && matches!(observation.git, GitDetection::None | GitDetection::Missing);
                    if let Some(label) = group.filter(|_| confirmed_plain && mine.git_id.is_some())
                    {
                        let paths = list_workspace_paths_for_project_conn(conn, &mine.id)?;
                        let existing = find_directory_group_project_conn(conn, label, policy)?;
                        if paths.len() == 1 {
                            // Preserve this project's name. If
                            // its directory group exists, fold the two non-Git projects.
                            clear_git_identity_conn(conn, &mine.id)?;

                            if let Some(existing) = existing {
                                merge_projects_conn(conn, &mine.id, &existing.id)?;
                            }
                        } else {
                            // Other worktrees remain in their family; only this plain
                            // built-in directory returns to its application grouping.
                            let destination = directory_group_project(
                                conn,
                                label,
                                &canonical,
                                policy,
                                &mine.visibility,
                            )?;
                            reassign_workspace_path_project_conn(conn, &id, &destination.id)?;
                        }
                        state = git_state::NONE.to_string();
                    }
                }
                Some(f) => {
                    // A chat bucket can own unrelated conversation directories.
                    // Git appearing in one of them must not carry the others into
                    // that repository. A single-directory Project still upgrades
                    // in place, preserving its id and customized name.
                    let can_upgrade = if mine.git_id.is_none() {
                        let paths = list_workspace_paths_for_project_conn(conn, &mine.id)?;
                        paths.len() == 1
                            || project_kind(
                                &mine,
                                &paths
                                    .into_iter()
                                    .map(|p| p.canonical_path)
                                    .collect::<Vec<_>>(),
                                policy,
                            ) != ProjectKind::DirectoryGroup
                    } else {
                        false
                    };
                    match project_by_git_id_conn(conn, &f.git_id)? {
                        Some(owner) if owner.id == mine.id => {
                            // Already the family's Project; an upgrade may still be
                            // owed.
                            if mine.git_id.is_none() {
                                adopt_git_identity_conn(conn, &mine.id, &f.git_id)?;
                            }
                        }
                        Some(owner) => {
                            // An observed checkout cannot promote unrelated directories.
                            if can_upgrade
                                && (archive.is_none()
                                    || list_workspace_paths_for_project_conn(conn, &mine.id)?.len()
                                        == 1)
                            {
                                // This path is the first family evidence its
                                // (identity-less) Project ever had, and the family
                                // already has a Project: the two are one thing, so
                                // merge. `pick_canonical` makes the git-backed side
                                // the survivor and carries a user's name across.
                                merge_projects_conn(conn, &mine.id, &owner.id)?;
                            } else {
                                // A different Git family or a shared chat bucket:
                                // only this path moves; its siblings keep their
                                // existing Project.
                                if owner.id != row.project_id {
                                    reassign_workspace_path_project_conn(conn, &id, &owner.id)?;
                                }
                            }
                        }
                        None => {
                            if can_upgrade {
                                // First branch: adopt in place. `Project.id`
                                // does not move, so no Session or audit
                                // reference has to be repaired.
                                adopt_git_identity_conn(conn, &mine.id, &f.git_id)?;
                            } else {
                                // A known path meets an unseen family: the new
                                // Project is created git-backed, this path moves
                                // into it, and the old one remains registered.
                                let fresh = create_project_row(
                                    conn,
                                    &canonical,
                                    Some(&f.git_id),
                                    &mine.visibility,
                                )?;
                                reassign_workspace_path_project_conn(conn, &id, &fresh.id)?;
                            }
                        }
                    }
                }
            }
        }
    }

    // The observation is refreshed after the ownership decision so a reassignment
    // cannot be undone by a later write of the same row, and so this stays the
    // only writer of the observed facts even on the create path.
    update_workspace_path_observation_conn(conn, &id, observation.exists, &state, kind.as_deref())?;
    if let Some(f) = &family {
        let path =
            get_workspace_path_conn(conn, &id)?.ok_or_else(|| other("WorkspacePath 写入后消失"))?;
        discovered = adopt_sibling_worktrees(conn, &path, f, policy)?;
    }

    let path =
        get_workspace_path_conn(conn, &id)?.ok_or_else(|| other("WorkspacePath 写入后消失"))?;
    Ok(EnsureOutcome { path, discovered })
}

/// Called only while publishing a freshly allocated archive. Ingestion may
/// have observed this path as an ordinary directory just before registration.
pub(crate) fn create_profile_directory_conn(
    conn: &Connection,
    observation: &WorkspaceObservation,
) -> Result<WorkspacePath> {
    let canonical = &observation.canonical_path;
    let project = create_project_row(conn, canonical, None, "normal")?;
    let path_id = insert_workspace_path_conn(conn, canonical, &project.id)?;
    reassign_workspace_path_project_conn(conn, &path_id, &project.id)?;
    update_workspace_path_observation_conn(
        conn,
        &path_id,
        observation.exists,
        git_state::NONE,
        None,
    )?;
    get_workspace_path_conn(conn, &path_id)?.ok_or_else(|| other("智能体档案目录未登记"))
}

/// Rename the editable display name and refresh project/session search in one transaction.
pub fn rename_project(
    db: &Db,
    home: &super::home::NoEndingHome,
    id: &str,
    name: &str,
) -> Result<Project> {
    let _profile_lock = crate::agent::lock(home)?;
    db.tx(|tx| crate::storage::workspace::rename_project_conn(tx, id, name))
}

// The target identity frozen at dispatch time must not follow a path to
// another project. Orders possibly already sent require verification.
fn revoke_project_queue(conn: &Connection, project: &str) -> Result<()> {
    // This is automatic revocation, never a claim that a person has
    // confirmed an in-flight job stopped. Leave verified_stop untouched.
    let reason = "项目已归档、合并或移除，请重新确认会话归属";
    let stamp = now();
    let mut query = conn.prepare(
        "UPDATE dispatches SET active=0,closure='superseded',reason=?2,updated_at=?3,
            delivery=CASE WHEN delivery='delivered' THEN delivery WHEN delivery='sending' OR attempted_at IS NOT NULL
                THEN 'uncertain' ELSE 'revoked' END
         WHERE active=1 AND (project_id=?1 OR EXISTS(
            SELECT 1 FROM project_session_membership m
            WHERE m.project_id=?1 AND m.session_id=dispatches.sender_session_id))
         RETURNING task_id,item_id",
    )?;
    let pending = query
        .query_map(rusqlite::params![project, reason, stamp], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (task, item) in pending {
        conn.execute(
            "UPDATE task_items SET revision=revision+1,updated_at=?2 WHERE id=?1",
            rusqlite::params![item, stamp],
        )?;
        super::task_flow::touch(conn, &task)?;
    }
    Ok(())
}

fn project_link_changed(conn: &Connection, task: &str) -> Result<()> {
    conn.execute(
        "UPDATE workstreams SET version=version+1 WHERE id=?1",
        [task],
    )?;
    super::task_flow::touch(conn, task)?;
    Ok(())
}

/// Project archive state is independent of its tasks and sessions.
pub fn set_project_archived(db: &Db, id: &str, archived: bool) -> Result<Project> {
    db.tx(|tx| set_project_archived_conn(tx, id, archived))
}

pub(crate) fn set_project_archived_conn(
    conn: &Connection,
    id: &str,
    archived: bool,
) -> Result<Project> {
    let mut project =
        get_project_conn(conn, id)?.ok_or_else(|| other(format!("Project {id} 不存在")))?;
    let visibility = if archived { "archived" } else { "normal" };
    let stamp = now();
    if project.visibility != visibility {
        if archived {
            revoke_project_queue(conn, id)?;
        }
        conn.execute(
            "UPDATE projects SET visibility=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, visibility, stamp],
        )?;
        project.visibility = visibility.into();
        project.updated_at = stamp;
    }
    Ok(project)
}

/// Shared cleanup projection. Physical checks run outside a database lock;
/// unreadable paths, symlinks, Session and Agent references are retained.
fn cleanable_missing_paths(db: &Db, project_id: &str) -> Result<Vec<(String, String)>> {
    let candidates = {
        let conn = db.read();
        let mut statement = conn.prepare(
            "SELECT id,canonical_path FROM workspace_paths WHERE project_id=?1 AND exists_on_disk=0
             AND NOT EXISTS(SELECT 1 FROM sessions WHERE workspace_path_id=workspace_paths.id)
             AND NOT EXISTS(SELECT 1 FROM item_worktrees WHERE root_id=workspace_paths.id OR repo_id=workspace_paths.id) AND NOT EXISTS(SELECT 1 FROM project_agents WHERE workspace_path_id=workspace_paths.id) ORDER BY id",
        )?;
        let rows = statement.query_map([project_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    let missing: Vec<_> = candidates.into_iter()
        .filter(|(_, path)| {
            matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
        })
        .collect();
    Ok(missing)
}

/// Explicitly forget eligible missing paths, rechecking ownership and all
/// Session/Agent references in the deletion transaction.
pub fn clean_missing_project_paths(db: &Db, project_id: &str) -> Result<usize> {
    if db.get_project(project_id)?.is_none() {
        return Err(other(format!("Project {project_id} 不存在")));
    }
    let missing = cleanable_missing_paths(db, project_id)?;
    db.tx(|tx| {
        if get_project_conn(tx, project_id)?.is_none() {
            return Err(other(format!("Project {project_id} 不存在")));
        }
        let mut removed = 0;
        for (id, path) in &missing {
            removed += tx.execute(
                "DELETE FROM workspace_paths WHERE id=?1 AND project_id=?2
                 AND canonical_path=?3 AND exists_on_disk=0
                 AND NOT EXISTS(SELECT 1 FROM sessions WHERE workspace_path_id=?1)
                 AND NOT EXISTS(SELECT 1 FROM item_worktrees WHERE root_id=?1 OR repo_id=?1) AND NOT EXISTS(SELECT 1 FROM project_agents WHERE workspace_path_id=?1)",
                rusqlite::params![id, project_id, path],
            )?;
        }
        if removed > 0 {
            tx.execute(
                "UPDATE projects SET updated_at=?2 WHERE id=?1",
                rusqlite::params![project_id, now()],
            )?;
        }
        Ok(removed)
    })
}

#[derive(Debug, Default, Serialize)]
pub struct ProjectDeletion {
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectDeletionTask {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectDeletionImpact {
    pub delete_tasks: Vec<ProjectDeletionTask>,
    pub unlink_tasks: Vec<ProjectDeletionTask>,
    pub revision: String,
}

struct DeletionPlan {
    ids: Vec<String>,
    archives: Vec<WorkspacePath>,
    impact: ProjectDeletionImpact,
}

/// One snapshot for the whole selection. Include all associations in the
/// revision even when swapping a surviving project wouldn't change the lists.
fn deletion_plan(
    conn: &Connection,
    ids: &[String],
    policy: &dyn WorkspacePolicy,
) -> Result<DeletionPlan> {
    use sha2::{Digest, Sha256};

    let mut ids = ids.to_vec();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Err(other("请选择要永久删除的项目"));
    }
    let mut digest = Sha256::new();
    let mut archives = Vec::new();
    for id in &ids {
        let project =
            get_project_conn(conn, id)?.ok_or_else(|| other("所选项目已变化，请刷新后重试"))?;
        if project.visibility != "archived" {
            return Err(other("只能永久删除已归档的项目"));
        }
        let paths = list_workspace_paths_for_project_conn(conn, id)?;
        let canonical: Vec<_> = paths.iter().map(|p| p.canonical_path.clone()).collect();
        if project_purpose(id, &canonical, policy).is_some() {
            return Err(other("聊天项目不能永久删除"));
        }
        let profile = crate::storage::agent_profiles::registration_for_project(conn, id)?
            .map(|(agent, path)| (agent.to_string(), path));
        digest.update(serde_json::to_vec(&(project, canonical, &profile))?);
        if let Some((_, path_id)) = profile {
            archives.push(
                paths
                    .into_iter()
                    .find(|p| p.id == path_id)
                    .ok_or_else(|| other("智能体档案目录未登记"))?,
            );
        }
    }
    let selected = serde_json::to_string(&ids)?;
    let mut tasks = conn.prepare(
        "SELECT w.id,w.title,w.status,w.visibility,w.version,w.change_seq,
            EXISTS(SELECT 1 FROM dispatches d WHERE d.task_id=w.id
                AND (d.active=1 OR (d.delivery IN ('sending','uncertain','delivered') AND d.stop_verified=0))),
            (SELECT json_group_array(project_id) FROM (
                SELECT project_id FROM workstream_projects WHERE workstream_id=w.id ORDER BY project_id)),
            (SELECT json_group_array(project_id) FROM (
                SELECT project_id FROM task_peer_projects WHERE workstream_id=w.id ORDER BY project_id))
         FROM workstreams w WHERE w.id IN (
            SELECT workstream_id FROM workstream_projects WHERE project_id IN (SELECT value FROM json_each(?1)))
         ORDER BY w.id")?;
    let mut rows = tasks.query([&selected])?;
    let mut delete_tasks = Vec::new();
    let mut unlink_tasks = Vec::new();
    let mut unfinished = Vec::new();
    let mut unresolved = Vec::new();
    while let Some(row) = rows.next()? {
        let task = ProjectDeletionTask {
            id: row.get(0)?,
            title: row.get(1)?,
        };
        let status: String = row.get(2)?;
        if !matches!(status.as_str(), "completed" | "cancelled") {
            unfinished.push(task.title);
            continue;
        }
        if row.get::<_, bool>(6)? {
            unresolved.push(task.title);
            continue;
        }
        // Only a remaining *local* project keeps this workspace's task.
        // Peer links matter to the confirmation snapshot, never to ownership.
        let local: Vec<String> = serde_json::from_str(&row.get::<_, String>(7)?)?;
        digest.update(serde_json::to_vec(&(
            &task,
            &status,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            &local,
            row.get::<_, String>(8)?,
        ))?);
        if local.iter().all(|p| ids.binary_search(p).is_ok()) {
            delete_tasks.push(task);
        } else {
            unlink_tasks.push(task);
        }
    }
    if !unfinished.is_empty() {
        return Err(other(format!(
            "仍有 {} 个未完成任务，不能永久删除项目。请先完成或取消：{}",
            unfinished.len(),
            unfinished.join("、")
        )));
    }
    if !unresolved.is_empty() {
        return Err(other(format!(
            "仍有 {} 个任务的派工未确认结束，不能永久删除项目：{}",
            unresolved.len(),
            unresolved.join("、")
        )));
    }
    if conn.query_row("SELECT EXISTS(SELECT 1 FROM project_session_membership WHERE project_id IN (SELECT value FROM json_each(?1)))",
        [&selected], |row| row.get::<_,bool>(0))? {
        return Err(other("项目仍有关联会话，不能永久删除（包括已归档会话）"));
    }
    Ok(DeletionPlan {
        ids,
        archives,
        impact: ProjectDeletionImpact {
            delete_tasks,
            unlink_tasks,
            revision: format!("{:x}", digest.finalize()),
        },
    })
}

pub fn project_deletion_impact(
    db: &Db,
    ids: &[String],
    policy: &dyn WorkspacePolicy,
) -> Result<ProjectDeletionImpact> {
    let conn = db.read();
    let tx = conn.unchecked_transaction()?;
    Ok(deletion_plan(&tx, ids, policy)?.impact)
}

/// Revalidate before touching any directory. Only the server's recomputed
/// selection is applied. One transaction protects the entire batch.
pub fn delete_projects_permanently(
    db: &Db,
    ids: &[String],
    impact: &ProjectDeletionImpact,
    policy: &dyn WorkspacePolicy,
    home: Option<&super::home::NoEndingHome>,
) -> Result<ProjectDeletion> {
    let _profile_lock = home.map(crate::agent::lock).transpose()?;
    let mut staged = Vec::new();
    let removed = db.tx(|tx| {
        let plan = deletion_plan(tx, ids, policy)?;
        if &plan.impact != impact {
            return Err(other("项目或关联任务已变化，请重新确认删除范围"));
        }
        for task in plan.impact.delete_tasks {
            crate::storage::workstream_projects::purge_workstream_data_conn(tx, &task.id)?;
        }
        tx.execute(
            "DELETE FROM workstream_projects WHERE project_id IN (SELECT value FROM json_each(?1))",
            [serde_json::to_string(&plan.ids)?],
        )?;
        for task in plan.impact.unlink_tasks {
            project_link_changed(tx, &task.id)?;
        }
        for path in &plan.archives {
            let home = home.ok_or_else(|| other("NoEnding Home 未初始化"))?;
            if let Some(directory) = crate::agent::stage_profile_directory(home, path)? {
                staged.push(directory);
            }
        }
        for id in &plan.ids {
            revoke_project_queue(tx, id)?;
            // Never remove checkouts as a side effect of deleting a project.
            tx.execute("DELETE FROM item_worktrees WHERE project_id=?1", [id])?;
            tx.execute("DELETE FROM project_agents WHERE project_id=?1", [id])?;
            tx.execute("DELETE FROM workspace_paths WHERE project_id=?1", [id])?;
            tx.execute("DELETE FROM projects WHERE id=?1", [id])?;
        }
        Ok(())
    });
    match removed {
        Ok(()) => Ok(ProjectDeletion {
            warnings: staged
                .into_iter()
                .filter_map(|dir| dir.delete().err().map(|error| error.to_string()))
                .collect(),
        }),
        Err(error) => {
            let failures: Vec<_> = staged
                .into_iter()
                .rev()
                .filter_map(|dir| dir.restore().err())
                .collect();
            if !failures.is_empty() {
                let details: Vec<_> = failures.iter().map(ToString::to_string).collect();
                return Err(other(format!("{error}。{}", details.join("。"))));
            }
            Err(error)
        }
    }
}

/// The self-transacting form. Use this when you are not already inside a
/// write; use [`ensure_workspace_path_conn`] when you are.
pub fn ensure_workspace_path(
    db: &Db,
    observation: &WorkspaceObservation,
    policy: &dyn WorkspacePolicy,
) -> Result<WorkspacePath> {
    Ok(ensure_workspace_path_outcome(db, observation, policy)?.path)
}

/// The self-transacting form that also reports what it did to Projects.
pub fn ensure_workspace_path_outcome(
    db: &Db,
    observation: &WorkspaceObservation,
    policy: &dyn WorkspacePolicy,
) -> Result<EnsureOutcome> {
    db.tx(|tx| ensure_workspace_path_conn(tx, observation, policy))
}

/// The string door every caller shares: a Session cwd, a chosen working
/// directory, a worktree path.
///
/// `Ok(None)` means "this string is not a WorkspacePath": empty or otherwise
/// unresolvable, a reserved app path under NoEnding Home, or an observation whose
/// identity does not agree with `workspace::identity`. Callers must then leave
/// `workspace_path_id` NULL — never substitute a guess.
///
/// Lock discipline: this observes the filesystem, so a caller must not hold the
/// DB mutex across it. Batch work belongs in
/// [`reconcile_workspace_paths`], which releases the lock around every `git`
/// call. A `git` failure is `GitDetection::Unavailable` inside the observation,
/// never an `Err` from here.
impl WorkspaceAttaching for ProjectProjection<'_> {
    fn ensure_path(&self, conn: &Connection, raw_path: &str) -> Result<Option<String>> {
        Ok(self
            .ensure_path_outcome(conn, raw_path)?
            .map(|outcome| outcome.path.id))
    }
}

impl ProjectProjection<'_> {
    pub(crate) fn ensure_ingested_path(
        &self,
        conn: &Connection,
        raw_path: &str,
    ) -> Result<Option<String>> {
        if let Some(canonical) = normalize_path(raw_path) {
            if !self.policy.in_storage_home(&canonical)
                && self.policy.defer_background_probe(&canonical)
            {
                if self.policy.is_reserved(&canonical) {
                    return Ok(None);
                }
                let id = path_identity(&canonical);
                if get_workspace_path_conn(conn, &id)?.is_none() {
                    // A transcript can register its cwd without reading the directory.
                    // Use the registry's initial availability until a user checks it.
                    ensure_workspace_path_conn(
                        conn,
                        &WorkspaceObservation {
                            path_id: id.clone(),
                            canonical_path: canonical,
                            exists: true,
                            git: GitDetection::Unavailable,
                        },
                        self.policy,
                    )?;
                }
                return Ok(Some(id));
            }
        }
        self.ensure_path(conn, raw_path)
    }

    /// Register a path inside the caller's transaction.
    pub fn ensure_path_outcome(
        &self,
        conn: &Connection,
        raw_path: &str,
    ) -> Result<Option<EnsureOutcome>> {
        if raw_path.trim().is_empty() {
            return Ok(None);
        }
        if let Some(obs) = super::archive_paths::observation(self.policy, raw_path) {
            return Ok(Some(super::archive_paths::attach(conn, self.policy, &obs)?));
        }
        let observation = self.observer.observe(raw_path);
        let Some(canonical) = normalize_path(&observation.canonical_path) else {
            // The resolver could not make this absolute. Attaching a guessed
            // directory would create a physical fact out of nothing.
            return Ok(None);
        };
        if observation.path_id != path_identity(&canonical) {
            eprintln!(
                "[workspace] {} 的观察身份与 identity 不一致，忽略该路径而不写入任何一方",
                raw_path.trim()
            );
            return Ok(None);
        }
        if self.policy.is_reserved(&canonical) {
            return Ok(None);
        }
        Ok(Some(ensure_workspace_path_conn(
            conn,
            &observation,
            self.policy,
        )?))
    }
}

// Internals

/// A recognized family for one observation: the `git_identities` row plus the
/// worktree list the resolver reported with it.
#[derive(Debug, Clone)]
struct GitFamily {
    git_id: String,
    kind: String,
    worktrees: Vec<String>,
}

fn git_family(conn: &Connection, detection: &GitDetection) -> Result<Option<GitFamily>> {
    let GitDetection::Detected {
        common_dir,
        kind,
        worktrees,
        remotes,
        ..
    } = detection
    else {
        // `None` / `Unavailable` / `Missing`: no family evidence. Which of the
        // three it was only changes `git_state`, decided by
        // `next_git_observation`, never ownership.
        return Ok(None);
    };
    let common_dir = resolve_common_dir(common_dir);
    if common_dir.is_empty() {
        // "Detected" with no common directory is not evidence of a family; a row
        // keyed on an empty string would silently adopt every other broken report.
        return Ok(None);
    }
    let git_id = ensure_git_identity_conn(conn, &common_dir)?;
    // The remotes are part of the same observation that recognized the
    // family; refreshing them here keeps the Project-facing URL one reconcile
    // behind the repository at most. Storage refreshes wholesale.
    crate::storage::workspace::set_git_identity_remotes_conn(conn, &git_id, remotes)?;
    Ok(Some(GitFamily {
        git_id,
        kind: kind.as_str().to_string(),
        worktrees: worktrees.clone(),
    }))
}

/// Keying identities on the common dir is what keeps one repository from
/// splitting into one family per worktree. `classify_git` canonicalizes git's
/// answer (a main worktree's `--git-common-dir` is a relative `.git`) before a
/// `GitDetection` is ever built, so this only normalizes; an answer it cannot
/// turn into a clean absolute path is no family evidence (callers treat empty
/// that way).
pub(crate) fn resolve_common_dir(common_dir: &str) -> String {
    normalize_path(common_dir.trim()).unwrap_or_default()
}

/// The `git_state` / `git_kind` this observation implies.
///
/// `detected → missing` is the interesting transition; `missing → missing` is the
/// point: a path that once had evidence and does not now is remembered, not
/// reclassified as "never was a repository". `none → none` for a plain directory
/// that is merely unreadable right now. `Unavailable` ("could not ask") keeps
/// the stored row verbatim — a transient git failure is never recorded as
/// ".git is gone" (see [`GitDetection::Unavailable`]).
fn next_git_observation(
    known: Option<&WorkspacePath>,
    detection: &GitDetection,
    family: &Option<GitFamily>,
) -> (String, Option<String>) {
    if matches!(detection, GitDetection::Unavailable) {
        return match known {
            Some(row) => (row.git_state.clone(), row.git_kind.clone()),
            None => (git_state::NONE.to_string(), None),
        };
    }
    if let Some(f) = family {
        return (git_state::DETECTED.to_string(), Some(f.kind.clone()));
    }
    match known.map(|row| row.git_state.as_str()) {
        Some(state) if state == git_state::DETECTED || state == git_state::MISSING => {
            (git_state::MISSING.to_string(), None)
        }
        // A first-ever observation without evidence is `none`: we have no history
        // that would make `missing` an honest statement.
        _ => (git_state::NONE.to_string(), None),
    }
}

pub(super) fn create_project_row(
    conn: &Connection,
    canonical_path: &str,
    git_id: Option<&str>,
    visibility: &str,
) -> Result<Project> {
    let ts = now();
    let project = Project {
        id: new_id(),
        // Automatic names use the directory basename.
        name: auto_project_name(canonical_path),
        git_id: git_id.map(|g| g.to_string()),
        // App-named by construction; only `rename_project` may set this.
        name_customized: false,
        visibility: visibility.into(),
        created_at: ts.clone(),
        updated_at: ts,
    };
    upsert_project_conn(conn, &project)?;

    Ok(project)
}

/// Directory groups are only defined by application roots, never by a name or
/// user-selected parent. Renaming a group does not change its membership.
fn directory_group_project(
    conn: &Connection,
    label: &str,
    seed_path: &str,
    policy: &dyn WorkspacePolicy,
    visibility: &str,
) -> Result<Project> {
    if let Some(existing) = find_directory_group_project_conn(conn, label, policy)? {
        return Ok(existing);
    }
    let fresh = create_project_row(conn, seed_path, None, visibility)?;
    set_project_name_conn(conn, &fresh.id, label, false)?;
    Ok(fresh)
}

pub(crate) fn find_directory_group_project_conn(
    conn: &Connection,
    label: &str,
    policy: &dyn WorkspacePolicy,
) -> Result<Option<Project>> {
    let mut st = conn.prepare(
        "SELECT p.id, wp.canonical_path FROM projects p
        JOIN workspace_paths wp ON wp.project_id = p.id WHERE p.git_id IS NULL
        ORDER BY p.created_at, p.id",
    )?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (id, path) = row?;
        if policy.chat_bucket(&path) == Some(label) {
            return get_project_conn(conn, &id);
        }
    }
    Ok(None)
}

/// A Git family's worktree list becomes WorkspacePaths, and only that.
///
/// Nothing here may touch task project associations (discovering a WorkspacePath ≠
/// associating a task), and an existing row is left alone: we hold no
/// observation of our own about a sibling, so we must not overwrite facts another
/// call owns. Only siblings present on disk are adopted: Git may still list a
/// removed worktree; new missing siblings need not be registered. Existing missing
/// rows remain registered and are refreshed by the direct scan.
fn adopt_sibling_worktrees(
    conn: &Connection,
    path: &WorkspacePath,
    family: &GitFamily,
    policy: &dyn WorkspacePolicy,
) -> Result<Vec<WorkspacePath>> {
    let archive = crate::storage::agent_profiles::path_for_project(conn, &path.project_id)?
        .map(|id| get_workspace_path_conn(conn, &id))
        .transpose()?
        .flatten()
        .map(|p| std::path::PathBuf::from(p.canonical_path));
    let mut created = Vec::new();
    for worktree in &family.worktrees {
        let Some(canonical) = normalize_path(worktree) else {
            continue;
        };
        // Same location, not same spelling: `git worktree list` and the row we
        // are holding may differ only in case on a Windows volume, and adopting
        // the "other" spelling would add a second WorkspacePath — and therefore
        // a second path to this Project — for one directory.
        if same_location(&canonical, &path.canonical_path) {
            continue;
        }
        if policy.is_reserved(&canonical) {
            continue;
        }
        if let Some(root) = &archive {
            if policy.in_storage_home(&canonical)
                && super::archive_paths::owner(conn, policy, &canonical)?.as_deref()
                    != Some(path.project_id.as_str())
            {
                continue;
            }
            let Some(real) = std::path::Path::new(&canonical).canonicalize().ok() else {
                continue;
            };
            if !super::archive_git::linked(root, &real) {
                continue;
            }
        } else if policy.in_storage_home(&canonical) {
            continue;
        }
        let sibling_id = path_identity(&canonical);
        if get_workspace_path_conn(conn, &sibling_id)?.is_some() {
            continue;
        }
        let exists = policy.exists_on_disk(&canonical);
        if !exists {
            continue;
        }
        insert_workspace_path_conn(conn, &canonical, &path.project_id)?;
        update_workspace_path_observation_conn(
            conn,
            &sibling_id,
            // Observed, not assumed. `git worktree list` reports registrations for
            // directories that may or may not still be on this machine, and a
            // hardcoded `false` here made the Projects page say "目录不存在"
            // about worktrees that were sitting right there until a later sweep
            // corrected the row.
            exists,
            git_state::DETECTED,
            // Only archive siblings have been verified by a reciprocal link.
            Some(
                if archive.is_some() {
                    GitWorktreeKind::Linked
                } else {
                    GitWorktreeKind::Unknown
                }
                .as_str(),
            ),
        )?;
        if let Some(row) = get_workspace_path_conn(conn, &sibling_id)? {
            created.push(row);
        }
    }
    Ok(created)
}

// Merge / reassignment

/// Picking the canonical Project, made deterministic.
///
/// The Git family decides first, because `projects.git_id` is UNIQUE: a family
/// has exactly one Project, so the git-backed side is the survivor and the
/// family-less side collapses into it. Only when the identity does not decide is
/// a human fact used: a user-chosen name outranks an automatic one, then the
/// older row, then the id. Never "whichever row the scan reached first" — a
/// retry must merge the same pair the same way round.
fn pick_canonical(a: &Project, b: &Project) -> (Project, Project) {
    let rank = |p: &Project| {
        (
            // higher survives
            p.git_id.is_some(),
            p.name_customized,
            // inverted so "older wins" and "smaller id wins" are both ascending
            std::cmp::Reverse(p.created_at.clone()),
            std::cmp::Reverse(p.id.clone()),
        )
    };
    if rank(a) >= rank(b) {
        (a.clone(), b.clone())
    } else {
        (b.clone(), a.clone())
    }
}

/// Fold two Projects into one.
///
/// Every WorkspacePath of the loser is reassigned, which batch-refreshes the
/// derived Session cache and the affected Workstream search parents in the same
/// statement. The survivor adopts the loser's `git_id` if it has none. A
/// user-chosen name always survives: if the loser had one and the survivor did
/// not, the name and the `name_customized` flag move together. The loser is then
/// absorbed into the survivor. Archive state stays with the canonical owner.
///
/// Two different Git families are never merged: that is not a projection
/// question but a real contradiction in the evidence, and the honest answer is
/// to stop rather than pick a winner and silently drop an identity.
pub fn merge_projects_conn(conn: &Connection, a: &str, b: &str) -> Result<MergeOutcome> {
    let left = get_project_conn(conn, a)?.ok_or_else(|| other(format!("Project {a} 不存在")))?;
    let right = get_project_conn(conn, b)?.ok_or_else(|| other(format!("Project {b} 不存在")))?;
    if let (Some(g1), Some(g2)) = (&left.git_id, &right.git_id) {
        if g1 != g2 {
            return Err(other(format!(
                "两个不同的 Git family ({g1} / {g2}) 不能合并为一个 Project"
            )));
        }
    }
    if left.id == right.id {
        return Ok(MergeOutcome {
            survivor: left.id,
            loser: String::new(),
            moved_paths: Vec::new(),
            adopted_name: None,
        });
    }
    let agent_count: usize = conn.query_row(
        "SELECT COUNT(*) FROM project_agents WHERE project_id IN (?1,?2)",
        [&left.id, &right.id],
        |row| row.get(0),
    )?;
    if agent_count > 1 {
        return Err(other("两个项目各有独立的智能体属性，不能自动合并"));
    }

    if agent_count == 1
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM workstream_projects WHERE project_id IN (?1,?2) AND project_id NOT IN (SELECT project_id FROM project_agents))",
            [&left.id, &right.id],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(other(
            "关联任务的普通项目不能与智能体档案合并，请先解除任务关联",
        ));
    }
    let (survivor, loser) = if agent_count == 1 {
        if crate::storage::agent_profiles::path_for_project(conn, &left.id)?.is_some() {
            (left, right)
        } else {
            (right, left)
        }
    } else {
        pick_canonical(&left, &right)
    };
    revoke_project_queue(conn, &loser.id)?;
    conn.execute(
        "UPDATE item_worktrees SET project_id=? WHERE project_id=?",
        rusqlite::params![survivor.id, loser.id],
    )?;
    let mut moved = Vec::new();
    for path in list_workspace_paths_for_project_conn(conn, &loser.id)? {
        reassign_workspace_path_project_conn(conn, &path.id, &survivor.id)?;
        moved.push(path.id);
    }
    // An agent keeps its stable project ID even when the other side discovered
    // the Git family first. Release the unique key before transferring it.
    if let Some(git_id) = loser.git_id.as_deref() {
        if survivor.git_id.is_none() {
            clear_git_identity_conn(conn, &loser.id)?;
            adopt_git_identity_conn(conn, &survivor.id, git_id)?;
        }
    }
    let mut adopted_name = None;
    if agent_count == 0 && loser.name_customized && !survivor.name_customized {
        set_project_name_conn(conn, &survivor.id, &loser.name, true)?;
        adopted_name = Some(loser.name.clone());
    }
    // `reassign_workspace_path_project_conn` already moved each
    // path's derived Session project and search document, so there is
    // no second pass to make — one door, one job, no half-updated middle state.
    // A task names projects directly. Fold memberships without following paths.
    let affected_tasks = {
        let mut stmt =
            conn.prepare("SELECT workstream_id FROM workstream_projects WHERE project_id=?1")?;
        let rows = stmt.query_map([&loser.id], |r| r.get::<_, String>(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    for task in &affected_tasks {
        project_link_changed(conn, task)?;
    }
    conn.execute("INSERT OR IGNORE INTO workstream_projects(workstream_id,project_id) SELECT workstream_id,?1 FROM workstream_projects WHERE project_id=?2",rusqlite::params![survivor.id,loser.id])?;
    conn.execute(
        "UPDATE ideas SET project_id=?1, revision=revision+1 WHERE project_id=?2",
        rusqlite::params![survivor.id, loser.id],
    )?;
    // Preserve the canonical Git owner's lifecycle during identity merges.
    delete_merged_project_conn(conn, &loser.id)?;
    record_project_merge_conn(conn, &loser.id, &survivor.id)?;
    Ok(MergeOutcome {
        survivor: survivor.id,
        loser: loser.id,
        moved_paths: moved,
        adopted_name,
    })
}

/// Apply a merge atomically.
pub fn merge_projects(db: &Db, a: &str, b: &str) -> Result<MergeOutcome> {
    db.tx(|tx| merge_projects_conn(tx, a, b))
}

// Reconcile

impl ProjectProjection<'_> {
    /// Re-observe one registered path and apply the observation. The only
    /// reconcile for a single path: it refreshes `exists`, Git detectability, the
    /// family, the Project, the derived Session cache and the affected Workstream
    /// parents, in that order, and it is the ONLY reason a stored path's Project
    /// may change without a user action.
    ///
    /// This consults the resolver, so it must not be called while holding the DB
    /// mutex: `db` has to be a guard the caller can afford to hold across one
    /// `git` call (an explicit "refresh this Project" click), or use
    /// [`reconcile_workspace_paths`] for everything at once.
    ///
    /// An unknown `path_id` is an error, not a silent no-op: reconcile operates on
    /// the registry, and creating a path from here would bypass the door that owns
    /// that decision.
    pub fn reconcile_workspace_path(&self, db: &Db, path_id: &str) -> Result<WorkspacePath> {
        let row = db.get_workspace_path(path_id)?.ok_or_else(|| {
            other(format!(
                "WorkspacePath {path_id} 不在 registry 中：请先通过 ensure_workspace_path 注册"
            ))
        })?;
        let observation = super::archive_paths::observation(self.policy, &row.canonical_path)
            .unwrap_or_else(|| self.observer.observe(&row.canonical_path));
        let outcome = ensure_workspace_path_outcome(db, &observation, self.policy)?;
        Ok(outcome.path)
    }
}

/// The startup / explicit refresh sweep, in the one shape that keeps the lock
/// discipline by construction: read the registry, drop the lock, observe each
/// path, re-take it for one short transaction, repeat.
///
/// * Ordered by `path_id` and capped by `limit` for deterministic refreshes.
/// * Updates availability without removing missing or unreferenced paths.
/// * Writes `workspace_paths` / `projects` / the derived Session cache and the FTS
///   parents, nothing else. It never writes task project associations and never
///   advances a cursor.
pub fn reconcile_workspace_paths(
    db: &Db,
    projection: &ProjectProjection<'_>,
    limit: usize,
) -> Result<ReconcileReport> {
    reconcile_workspace_paths_with_progress(db, projection, limit, &|_, _| {})
}

pub(crate) fn reconcile_background_workspace_paths(
    db: &Db,
    projection: &ProjectProjection<'_>,
) -> Result<ReconcileReport> {
    let mut targets = scan_workspace_paths_conn(&db.read(), usize::MAX)?;
    targets.retain(|(_, path)| !projection.policy().defer_background_probe(path));
    reconcile_workspace_path_targets(db, projection, targets, &|_, _| {})
}

pub(crate) fn reconcile_project_workspace_paths(
    db: &Db,
    projection: &ProjectProjection<'_>,
    project_id: &str,
    manual: bool,
) -> Result<(ReconcileReport, Option<String>)> {
    let archive_id = crate::storage::agent_profiles::path_for_project(&db.read(), project_id)?;
    let targets: Vec<_> = db
        .list_workspace_paths_for_project(project_id)?
        .into_iter()
        .filter(|path| {
            manual
                || archive_id.as_deref() == Some(path.id.as_str())
                || projection
                    .policy()
                    .defer_background_probe(&path.canonical_path)
        })
        .map(|path| (path.id, path.canonical_path))
        .collect();
    let first_path = targets.first().map(|(id, _)| id.clone());
    let report = reconcile_workspace_path_targets(db, projection, targets, &|_, _| {})?;
    let moved_to = match first_path {
        Some(id) if db.get_project(project_id)?.is_none() => {
            db.get_workspace_path(&id)?.map(|path| path.project_id)
        }
        _ => None,
    };
    Ok((report, moved_to))
}

/// `reconcile_workspace_paths` with a progress callback: called
/// after every path with (scanned, total) so a refresh UI can show movement
/// without any Git internals leaving the backend.
pub fn reconcile_workspace_paths_with_progress(
    db: &Db,
    projection: &ProjectProjection<'_>,
    limit: usize,
    progress: &dyn Fn(usize, usize),
) -> Result<ReconcileReport> {
    let targets = scan_workspace_paths_conn(&db.read(), limit)?;
    reconcile_workspace_path_targets(db, projection, targets, progress)
}

/// The shared targeted primitive: reconcile an explicit SUBSET of
/// registered path ids through exactly the same observe → ensure rules
/// as the global sweep. The global refresh passes every registered id; a
/// Project refresh passes only the Project's own ids. One rule set, no drift.
///
/// Unknown ids are skipped quietly (a deleted path between listing and sweeping
/// is simply no longer a target), never an error.
pub fn reconcile_workspace_path_ids(
    db: &Db,
    projection: &ProjectProjection<'_>,
    path_ids: &[String],
    progress: &dyn Fn(usize, usize),
) -> Result<ReconcileReport> {
    let targets = {
        let conn = db.read();
        let mut targets = Vec::with_capacity(path_ids.len());
        for id in path_ids {
            if let Some(row) = conn
                .query_row(
                    "SELECT id, canonical_path FROM workspace_paths WHERE id = ?1",
                    rusqlite::params![id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?
            {
                targets.push(row);
            }
        }
        targets
    };
    reconcile_workspace_path_targets(db, projection, targets, progress)
}

fn reconcile_workspace_path_targets(
    db: &Db,
    projection: &ProjectProjection<'_>,
    targets: Vec<(String, String)>,
    progress: &dyn Fn(usize, usize),
) -> Result<ReconcileReport> {
    let mut report = ReconcileReport::default();

    for (path_id, canonical) in &targets {
        // No lock is held here — this is where `git` runs.
        let observation = super::archive_paths::observation(projection.policy(), canonical)
            .unwrap_or_else(|| projection.observer().observe(canonical));
        if !observation.exists {
            report.missing_paths += 1;
        }
        // Registry changes and affected session search metadata commit together.
        let committed =
            match db.tx(|tx| ensure_workspace_path_conn(tx, &observation, projection.policy())) {
                Ok(outcome) => Ok(outcome),
                Err(e) => Err(e.to_string()),
            };
        match committed {
            Ok(outcome) => {
                if outcome.path.id != *path_id {
                    // The stored spelling and the resolver's answer hashed to
                    // different ids, so this sweep registered a second row rather
                    // than refreshing the first. Loud, because it means two
                    // components disagree about one directory.
                    eprintln!(
                        "[workspace] reconcile {path_id} 的观察落在 {}，registry 出现了同一目录的第二条路径",
                        outcome.path.id
                    );
                }
                for discovered in &outcome.discovered {
                    push_unique(&mut report.discovered_paths, &discovered.id);
                }
            }
            Err(message) => report.failed.push((path_id.clone(), message)),
        }
        report.scanned += 1;
        progress(report.scanned, targets.len());
    }

    Ok(report)
}

// Read projections

/// One task associated with a Project through any working path.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectWorkstream {
    pub workstream: Workstream,
}

/// The frozen Project detail shape.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectDetail {
    pub project: Project,
    pub kind: ProjectKind,
    pub purpose: Option<ProjectPurpose>,
    pub agent: Option<crate::agent::ProjectAgentDetail>,
    pub workspace_paths: Vec<WorkspacePath>,
    /// Missing, physically absent paths with neither Session nor Agent references.
    pub cleanable_missing_path_ids: Vec<String>,
    pub workstreams: Vec<ProjectWorkstream>,
    pub sessions: Vec<SessionListItem>,
    /// The linked repository's remote URL (origin preferred), read from the
    /// git identity the Project anchors on. `None` for a directory project or
    /// a repository without remotes.
    pub remote_url: Option<String>,
}

/// Project detail as one read, derived entirely through the registry: the paths
/// it owns, the Workstreams that reach it through any of them, and the Sessions
/// whose working directories belong to the project.
pub fn project_detail(
    db: &Db,
    project_id: &str,
    policy: &dyn WorkspacePolicy,
    home: &crate::workspace::home::NoEndingHome,
) -> Result<Option<ProjectDetail>> {
    let Some(project) = db.get_project(project_id)? else {
        return Ok(None);
    };
    let workspace_paths = db.list_workspace_paths_for_project(project_id)?;
    let kind = project_kind(
        &project,
        &workspace_paths
            .iter()
            .map(|p| p.canonical_path.clone())
            .collect::<Vec<_>>(),
        policy,
    );
    let project_tasks = |tasks: Vec<Workstream>| {
        tasks
            .into_iter()
            .map(|workstream| ProjectWorkstream { workstream })
            .collect()
    };
    let agent = crate::agent::project_agent(db, home, &project, &workspace_paths)?;
    let workstreams = project_tasks(
        crate::storage::workstream_projects::workstreams_for_project(&db.read(), project_id)?,
    );
    let sessions = db.project_session_items(project_id)?;
    let remote_url = match project.git_id.as_deref() {
        Some(git_id) => {
            crate::storage::workspace::git_identity_remote_url_conn(&db.read(), git_id)?
        }
        None => None,
    };
    let purpose = project_purpose(
        project_id,
        &workspace_paths
            .iter()
            .map(|p| p.canonical_path.clone())
            .collect::<Vec<_>>(),
        policy,
    );
    let cleanable_missing_path_ids = cleanable_missing_paths(db, project_id)?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    Ok(Some(ProjectDetail {
        cleanable_missing_path_ids,
        purpose,
        agent,
        project,
        kind,
        workspace_paths,
        workstreams,
        sessions,
        remote_url,
    }))
}

/// A mechanical check, available to tests and to the integrity audit:
/// no WorkspacePath is shared, no Project is empty, no path is unparented.
pub fn registry_is_consistent(db: &Db) -> std::result::Result<(), String> {
    let conn = db.read();
    let check = |sql: &str, label: &str| -> std::result::Result<(), String> {
        let bad: i64 = conn
            .query_row(sql, [], |r| r.get(0))
            .map_err(|e| format!("{label}: {e}"))?;
        if bad != 0 {
            return Err(format!("{label} = {bad}"));
        }
        Ok(())
    };
    check(
        "SELECT COUNT(*) FROM workspace_paths wp LEFT JOIN projects p ON p.id = wp.project_id WHERE p.id IS NULL",
        "workspace path without a project",
    )?;
    // Structural through `idx_projects_git_id` (a partial UNIQUE index), so this
    // can only fire if that index is ever dropped or made conditional — which is
    // precisely the row "non-null git_id unique", and the reason worktree
    // convergence works at all.
    check(
        "SELECT COUNT(*) FROM (SELECT git_id FROM projects WHERE git_id IS NOT NULL GROUP BY git_id HAVING COUNT(*) > 1)",
        "git family owned by two projects",
    )?;
    // The remaining invariant is "every WorkspacePath belongs to exactly one
    // Project". The obvious SQL for that (`GROUP BY id HAVING COUNT(DISTINCT
    // project_id) > 1`) is vacuous and used to sit here: `id` is the PRIMARY KEY,
    // so no group can ever hold two values. What is *not* structural is that the
    // key is the one this path derives to. A row carrying an id its own
    // `canonical_path` does not hash to is a second identity for one directory,
    // and every join in the app would keep agreeing with it, because joins go
    // through `id`. `workspace::identity` is the only place a path key may be
    // computed, so this is the only place that can prove nobody computed it
    // elsewhere.
    let rows: std::result::Result<Vec<(String, String)>, String> = conn
        .prepare("SELECT id, canonical_path FROM workspace_paths ORDER BY id")
        .map_err(|e| format!("workspace path id check: {e}"))
        .and_then(|mut st| {
            st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| format!("workspace path id check: {e}"))
                .and_then(|rows| {
                    rows.collect::<std::result::Result<Vec<_>, _>>()
                        .map_err(|e| format!("workspace path id check: {e}"))
                })
        });
    let mut lying_id: Vec<String> = rows?
        .into_iter()
        .filter(|(id, canonical)| path_identity(canonical) != *id)
        .map(|(id, canonical)| format!("{id} <- {canonical}"))
        .collect();
    if !lying_id.is_empty() {
        lying_id.truncate(5);
        return Err(format!(
            "workspace path id not derived from its canonical_path: {lying_id:?}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    #[test]
    fn document_paths_wait_for_a_project_open_or_manual_refresh() {
        struct Directory(PathBuf);
        impl Drop for Directory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        struct DeferredPaths(PathBuf);
        impl WorkspacePolicy for DeferredPaths {
            fn defer_background_probe(&self, path: &str) -> bool {
                std::path::Path::new(path).starts_with(&self.0)
            }
            fn exists_on_disk(&self, _: &str) -> bool {
                panic!("unexpected filesystem access")
            }
        }

        #[derive(Default)]
        struct Observer(RefCell<Vec<String>>);
        impl WorkspaceObserving for Observer {
            fn observe(&self, path: &str) -> WorkspaceObservation {
                self.0.borrow_mut().push(path.to_string());
                WorkspaceObservation {
                    path_id: path_identity(path),
                    canonical_path: path.to_string(),
                    exists: true,
                    git: GitDetection::None,
                }
            }
        }

        let root =
            Directory(std::env::temp_dir().join(format!("noending-background-{}", new_id())));
        let db = Db::open(&root.0.join("db.sqlite")).unwrap();
        let documents = root.0.join("Documents");
        let protected = documents.join("chat");
        let other_protected = documents.join("other-chat");
        let ordinary = root.0.join("DocumentsBackup").join("project");
        let policy = DeferredPaths(documents);
        let observer = Observer::default();
        let projection = ProjectProjection::with_policy(&observer, &policy);
        let ingest = |path: &std::path::Path| {
            db.tx(|conn| projection.ensure_ingested_path(conn, path.to_str().unwrap()))
                .unwrap()
                .unwrap()
        };
        let protected_id = ingest(&protected);
        ingest(&other_protected);
        assert!(observer.0.borrow().is_empty());
        let ordinary_id = ingest(&ordinary);
        let ordinary_path = db.get_workspace_path(&ordinary_id).unwrap().unwrap();
        assert_eq!(observer.0.take(), [ordinary_path.canonical_path.clone()]);

        update_workspace_path_observation_conn(
            &db.write(),
            &protected_id,
            false,
            git_state::MISSING,
            None,
        )
        .unwrap();
        assert_eq!(ingest(&protected), protected_id);
        assert_eq!(
            reconcile_background_workspace_paths(&db, &projection)
                .unwrap()
                .scanned,
            1
        );
        assert_eq!(observer.0.take(), [ordinary_path.canonical_path.clone()]);
        let protected_path = db.get_workspace_path(&protected_id).unwrap().unwrap();
        assert!(!protected_path.exists);
        assert_eq!(protected_path.git_state, git_state::MISSING);

        assert_eq!(
            reconcile_project_workspace_paths(&db, &projection, &ordinary_path.project_id, false)
                .unwrap()
                .0
                .scanned,
            0
        );
        reconcile_project_workspace_paths(&db, &projection, &protected_path.project_id, false)
            .unwrap();
        assert_eq!(observer.0.take(), [protected_path.canonical_path]);
        assert!(
            db.get_workspace_path(&protected_id)
                .unwrap()
                .unwrap()
                .exists
        );
        reconcile_project_workspace_paths(&db, &projection, &ordinary_path.project_id, true)
            .unwrap();
        assert_eq!(observer.0.take(), [ordinary_path.canonical_path]);
    }

    #[test]
    fn an_absolute_git_common_dir_keys_one_family_per_repository() {
        // classify_git canonicalizes the common dir against the observed
        // directory before a GitDetection is ever built — production only ever
        // hands this function absolute answers.
        // Production only passes absolute paths; a trailing separator must not
        // mint a second common_dir.
        assert_eq!(
            resolve_common_dir("/repo/.git/worktrees/y/"),
            resolve_common_dir("/repo/.git/worktrees/y")
        );
        assert_eq!(resolve_common_dir("   "), "");
        assert_eq!(resolve_common_dir("relative/.git"), "");
    }

    #[test]
    fn git_state_transition_remembers_evidence_even_after_it_is_gone() {
        let no_family: Option<GitFamily> = None;
        let family = Some(GitFamily {
            git_id: "g1".into(),
            kind: "linked".into(),
            worktrees: vec![],
        });
        let row = |state: &str, kind: Option<&str>| WorkspacePath {
            id: "wp".into(),
            canonical_path: "/repo".into(),
            project_id: "p".into(),
            git_state: state.into(),
            git_kind: kind.map(String::from),
            exists: true,
        };

        // First sight, no evidence: `none`. Nothing in our history would make
        // `missing` an honest sentence.
        assert_eq!(
            next_git_observation(None, &GitDetection::None, &no_family),
            (git_state::NONE.to_string(), None)
        );
        assert_eq!(
            next_git_observation(
                Some(&row(git_state::NONE, None)),
                &GitDetection::None,
                &no_family
            ),
            (git_state::NONE.to_string(), None)
        );
        // evidence, then silence, is `missing` — and it stays missing, because
        // `Unavailable` (no git binary, timeout, dubious ownership) is not a
        // reclassification of a repository into a plain directory.
        assert_eq!(
            next_git_observation(
                Some(&row(git_state::DETECTED, Some("main"))),
                &GitDetection::None,
                &no_family
            ),
            (git_state::MISSING.to_string(), None)
        );
        assert_eq!(
            next_git_observation(
                Some(&row(git_state::MISSING, None)),
                &GitDetection::None,
                &no_family
            ),
            (git_state::MISSING.to_string(), None)
        );
        // Evidence returns: the kind comes from the evidence, never from the row.
        assert_eq!(
            next_git_observation(
                Some(&row(git_state::MISSING, None)),
                &GitDetection::Detected {
                    common_dir: "/repo/.git".into(),
                    toplevel: Some("/repo".into()),
                    kind: GitWorktreeKind::Linked,
                    worktrees: vec![],
                    remotes: vec![],
                },
                &family
            ),
            (git_state::DETECTED.to_string(), Some("linked".to_string()))
        );
        assert_eq!(
            next_git_observation(
                Some(&row(git_state::DETECTED, Some("main"))),
                &GitDetection::Detected {
                    common_dir: "/repo/.git".into(),
                    toplevel: Some("/repo".into()),
                    kind: GitWorktreeKind::Linked,
                    worktrees: vec![],
                    remotes: vec![],
                },
                &family
            ),
            (git_state::DETECTED.to_string(), Some("linked".to_string()))
        );
    }

    #[test]
    fn canonical_pick_is_a_total_order_so_a_replay_merges_the_same_way_round() {
        let project = |id: &str, git: Option<&str>, customized: bool, created: &str| Project {
            id: id.into(),
            name: id.into(),
            git_id: git.map(Into::into),
            name_customized: customized,
            visibility: "normal".into(),
            created_at: created.into(),
            updated_at: created.into(),
        };
        let plain = project("a", None, false, "2026-01-01T00:00:00+00:00");
        let backed = project("b", Some("g"), false, "2026-02-01T00:00:00+00:00");
        let named = project("c", None, true, "2026-03-01T00:00:00+00:00");

        // The Git family outranks a newer or user-named row: it is the only fact
        // that cannot survive being dropped.
        assert_eq!(pick_canonical(&named, &backed).0.id, "b");
        assert_eq!(pick_canonical(&backed, &named).0.id, "b");
        // Then a person's choice, then age, then the id — and it is symmetric.
        assert_eq!(pick_canonical(&plain, &named).0.id, "c");
        assert_eq!(pick_canonical(&named, &plain).0.id, "c");
        assert_eq!(pick_canonical(&plain, &backed).0.id, "b");
        let older = project("z", None, false, "2025-01-01T00:00:00+00:00");
        assert_eq!(pick_canonical(&plain, &older).0.id, "z");
        let same_age = project("y", None, false, "2026-01-01T00:00:00+00:00");
        assert_eq!(pick_canonical(&plain, &same_age).0.id, "a");
        assert_eq!(pick_canonical(&same_age, &plain).0.id, "a");
    }
}
