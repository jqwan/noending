//! One macOS layout stored archives in vault/agents. A native cwd there is
//! historical evidence, not an alias for the active agents directory.
use super::*;
use crate::workspace::{
    home::NoEndingHome, session::move_session_to_path_conn, wiring::HomePolicy,
};
use std::path::Path;

fn vault_suffix(root: &Path, raw: &str) -> Option<std::path::PathBuf> {
    if !raw.contains("/vault/") {
        return None;
    }
    let path = normalize_path(raw)?;
    // Resolve the Home itself only. The cwd may no longer exist, or may now
    // point to a completely unrelated directory.
    let suffix = |home: &Path| {
        Path::new(&path)
            .strip_prefix(home.join("vault/agents"))
            .ok()
            .filter(|tail| !tail.as_os_str().is_empty())
            .map(Path::to_owned)
    };
    suffix(root).or_else(|| suffix(&root.canonicalize().ok()?))
}

pub(crate) fn retired_agent_cwd(root: &Path, raw: &str) -> bool {
    vault_suffix(root, raw).is_some()
}

pub(super) fn observe(root: &Path, path: &str) -> Option<WorkspaceObservation> {
    vault_suffix(root, path)?;
    let canonical_path = path.to_owned();
    let exists = false;
    Some(WorkspaceObservation {
        path_id: path_identity(&canonical_path),
        exists,
        canonical_path,
        git: GitDetection::None,
    })
}

// Separate index lookups on sessions.workspace_path_id. Avoid a scan of
// ordinary project history even for a Home shared by many short-lived CLIs.
const CANDIDATES: &str = "SELECT s.id, s.cwd FROM sessions s
    WHERE s.workspace_path_id IN (
        SELECT w.id FROM workspace_paths w JOIN project_agents a ON a.project_id=w.project_id
    ) AND instr(s.cwd, '/vault/') > 0
    UNION ALL SELECT id, cwd FROM sessions
    WHERE workspace_path_id IS NULL AND instr(cwd, '/vault/') > 0";

fn candidates(conn: &Connection, root: &Path) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(CANDIDATES)?;
    let mut rows = stmt.query([])?;
    let mut confirmed = Vec::new();
    while let Some(row) = rows.next()? {
        let cwd: String = row.get(1)?;
        if vault_suffix(root, &cwd).is_some() {
            confirmed.push((row.get(0)?, cwd));
        }
    }
    Ok(confirmed)
}

/// Repair even unchanged/archived sources, which incremental discovery skips.
/// Never change the shared agents/<id> row or infer a cwd from its path ID.
pub(crate) fn reclassify_vault_sessions(db: &Db, root: &Path) -> Result<usize> {
    // Only after a completed physical restore. An old link, an interrupted
    // exchange, or an unresolved conflict cannot trigger a database rewrite.
    if !root
        .join("agents")
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir())
        || !root
            .join("vault/agents")
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        || candidates(&db.read(), root)?.is_empty()
    {
        return Ok(0);
    }
    let home = root
        .to_str()
        .and_then(|p| NoEndingHome::new(p, None))
        .ok_or_else(|| other("无法确认档案所属工作区。"))?;
    let policy = HomePolicy::new(&home);
    // Other long-lived processes may be ingesting while this CLI opens.
    // Reserve the writer before reading the rows we will actually change.
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut moved = 0;
    // Refresh the evidence in the same transaction as the moves.
    for (id, cwd) in candidates(&tx, root)? {
        let obs = observation(&policy, &cwd).ok_or_else(|| other("无法确认旧会话目录。"))?;
        let path = attach(&tx, &policy, &obs)?.path;
        if crate::storage::agent_profiles::path_for_project(&tx, &path.project_id)?.is_some() {
            return Err(other("旧会话目录不能分配给智能体项目。"));
        }
        moved += usize::from(move_session_to_path_conn(&tx, &id, &path.id)?);
    }
    tx.commit()?;
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        adapters::{DiscoveredMember, DiscoveredMemberKind},
        agent,
        cli::access::Access,
        domain::AgentTool,
        workspace::wiring::WorkspaceLayer,
    };

    #[test]
    fn opening_and_rescanning_separate_native_cwds_without_replacing_sessions() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(base.join("work").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let layer = WorkspaceLayer::new(&home);
        agent::prepare_preset_profiles(&db, &home, &layer).unwrap();
        let id =
            crate::storage::agent_profiles::registered_agents(&db.read(), false).unwrap()[0].id;
        let archive = home.root.join("agents").join(id.to_string());
        let retired = home.root.join("vault/agents").join(id.to_string());
        let registered = path_identity(archive.to_str().unwrap());
        let seed = |native, cwd: &Path, path: Option<&str>| {
            db.upsert_logical_session_unchecked(
                AgentTool::ClaudeCode,
                native,
                None,
                cwd.to_str(),
                path,
                None,
                None,
                None,
            )
            .unwrap()
            .0
        };
        let original = seed("original", &archive, Some(&registered));
        let moved = seed("transition", &retired, Some(&registered));
        let archived = seed("archived", &retired, None);
        db.write()
            .execute(
                "UPDATE sessions SET archived_at='past' WHERE id=?1",
                [&archived],
            )
            .unwrap();
        let letter = db
            .mailbox_send(&moved, Some(&original), "local fixture")
            .unwrap();
        assert_eq!(agent::session_agent_id(&db, &original).unwrap(), Some(id));
        assert_eq!(agent::session_agent_id(&db, &moved).unwrap(), None);
        drop(db);

        let db = std::sync::Arc::new(Db::open(&home.db_path).unwrap());
        let before = db.get_session(&moved).unwrap().unwrap();
        assert_eq!(before.cwd.as_deref(), retired.to_str());
        assert_eq!(before.source_path, "/tmp/source");
        assert_eq!(
            before.workspace_path_id,
            Some(path_identity(retired.to_str().unwrap()))
        );
        let project = db
            .get_project(before.project_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(project.visibility, "normal");
        let archived = db.get_session(&archived).unwrap().unwrap();
        assert_eq!(archived.project_id, before.project_id);
        assert!(archived.archived_at.is_some());
        let caller = Access::load(&db, &home, &moved).unwrap();
        assert_eq!(caller.agent_id, None);
        assert!(!caller.session_read(&original));
        assert!(!caller.active_agent);
        assert_eq!(caller.own_project, before.project_id);
        let owner = Access::load(&db, &home, &original).unwrap();
        assert_eq!(owner.agent_id, Some(id));
        assert!(owner.active_agent);
        assert_ne!(owner.own_project, before.project_id);
        {
            use crate::cli::service::{Command, Service};
            let caller = Service::from_verified_host(&home, db.clone(), moved.clone()).unwrap();
            assert_eq!(
                caller.dispatch(Command::AgentSelf).unwrap_err().code,
                "permission_denied"
            );
            let owner = Service::from_verified_host(&home, db.clone(), original.clone()).unwrap();
            owner.dispatch(Command::AgentSelf).unwrap();
        }
        assert_eq!(
            db.mailbox_read(&moved, &letter.id).unwrap().body,
            "local fixture"
        );

        let member = DiscoveredMember {
            agent: AgentTool::ClaudeCode,
            source_member_id: "transition".into(),
            kind: DiscoveredMemberKind::Root,
            parent_source_member_id: None,
            root_hint: None,
            source_kind: "test".into(),
            source_path: before.source_path.into(),
            cwd: before.cwd,
            started_at: None,
            last_activity_at: None,
            native_title: None,
            first_user_text: Some("test".into()),
            first_agent_text: None,
            metadata: serde_json::json!({}),
        };
        let (after, created) = crate::ingestion::ensure_logical_session(&db, &member, &layer)
            .unwrap()
            .unwrap();
        assert!(!created);
        assert_eq!(after.id, moved);
        assert_eq!(after.project_id, before.project_id);
        assert_eq!(reclassify_vault_sessions(&db, &home.root).unwrap(), 0);
        drop(db);
        let db = Db::open(&home.db_path).unwrap();
        assert_eq!(
            db.get_session(&moved).unwrap().unwrap().project_id,
            before.project_id
        );
        assert_eq!(
            db.get_session(&original)
                .unwrap()
                .unwrap()
                .workspace_path_id,
            Some(registered)
        );
        assert!(!retired.exists());
    }

    #[test]
    fn ordinary_opens_do_not_lock_the_writer_or_scan_session_history() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        std::fs::create_dir(root.join("agents")).unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let conn = db.read();
        let mut query = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {CANDIDATES}"))
            .unwrap();
        let plan = query
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            plan.iter()
                .filter(|s| s.contains("idx_sessions_workspace_path"))
                .count(),
            2,
            "{plan:?}"
        );
        drop(query);
        drop(conn);
        let other = Connection::open(&home.db_path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(reclassify_vault_sessions(&db, &root).unwrap(), 0);
    }

    #[test]
    fn interrupted_repair_is_atomic_and_retried_on_next_open() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.to_str().unwrap(), None).unwrap();
        std::fs::create_dir(root.join("agents")).unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let cwd = root
            .join("vault/agents")
            .join(uuid::Uuid::new_v4().to_string());
        let id = db
            .upsert_logical_session_unchecked(
                AgentTool::Pi,
                "orphan",
                None,
                cwd.to_str(),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        db.write()
            .execute_batch(
                "CREATE TEMP TRIGGER fault BEFORE UPDATE OF workspace_path_id ON sessions
            BEGIN SELECT RAISE(ABORT,'simulated failure'); END",
            )
            .unwrap();
        assert!(reclassify_vault_sessions(&db, &root).is_err());
        assert!(db.list_projects().unwrap().is_empty());
        assert!(db.list_workspace_paths().unwrap().is_empty());
        assert!(db
            .get_session(&id)
            .unwrap()
            .unwrap()
            .workspace_path_id
            .is_none());
        drop(db);
        let db = Db::open(&home.db_path).unwrap();
        assert_eq!(
            db.get_session(&id).unwrap().unwrap().workspace_path_id,
            Some(path_identity(cwd.to_str().unwrap()))
        );
    }
}
