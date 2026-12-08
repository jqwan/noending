//! Fixture constructors shared by the integration tests.
//!
//! They live here rather than on the domain types because no production path
//! builds a whole object by hand: these are only ever the *input* to such a
//! path, so the domain stays free of fixture-only constructors.
#![allow(dead_code)] // each test binary uses a subset

use noending::domain::{AgentTool, Id, Project, Session, Workstream};
use noending_lib as noending;

pub fn session_desktop(
    home: &noending::workspace::home::NoEndingHome,
    sessions: &[&str],
) -> noending::session_control::DesktopHost {
    use noending::session_control::{ControlCommand, DesktopHost};
    let sessions: Vec<_> = sessions.iter().map(|id| (*id).to_owned()).collect();
    DesktopHost::start(home, move |command, terminal| {
        if let (ControlCommand::VerifyAgentSession { access }, Some(id)) = (command, terminal) {
            if sessions.contains(&id) && access == format!("test-access-{id}") {
                return Ok(
                    serde_json::json!({"session_id":id,"identity_revision":0,"agent_id":null}),
                );
            }
        }
        Err(noending::cli::CliError {
            code: "session_access_denied".into(),
            message: "fixture refused invalid session credentials".into(),
            details: None,
        })
    })
    .unwrap()
}

pub fn session_credentials(command: &mut std::process::Command, session: &str) {
    command
        .env("NOENDING_TERMINAL_ID", session)
        .env("NOENDING_SESSION_ACCESS", format!("test-access-{session}"));
}

/// A path-backed, app-named Project.
pub fn project(id: Id, name: impl Into<String>) -> Project {
    let ts = noending::storage::now();
    Project {
        id,
        name: name.into(),
        git_id: None,
        name_customized: false,
        visibility: "normal".into(),
        created_at: ts.clone(),
        updated_at: ts,
    }
}

/// A title-only Workstream: no paths, active, visible.
pub fn workstream(id: Id, title: impl Into<String>) -> Workstream {
    let ts = noending::storage::now();
    Workstream {
        id,
        title: title.into(),
        description: String::new(),
        visibility: noending::domain::workstream_visibility::NORMAL.into(),
        created_at: ts.clone(),
        updated_at: ts,
    }
}

/// An ownerless Logical Session with no source facts. `root_native_session_id`
/// is the source's AgentTool-side Resume identity.
pub fn session(id: Id, agent: AgentTool, root_native_session_id: impl Into<String>) -> Session {
    Session {
        id,
        agent,
        root_native_session_id: root_native_session_id.into(),
        title: None,
        cwd: None,
        workspace_path_id: None,
        project_id: None,
        forked_from_session_id: None,
        started_at: None,
        last_activity_at: None,
        last_conversation_at: None,
        archived_at: None,
        source_kind: String::new(),
        source_path: String::new(),
        metadata: serde_json::json!({}),
        source_file_identity: String::new(),
        source_generation: 0,
        source_byte_offset: 0,
        source_last_seen_size: 0,
        source_mtime: None,
        source_prefix_hash: String::new(),
        source_tail_hash: String::new(),
        fact_generation: 0,
        latest_message_seq: 0,
    }
}

/// Ensure the logical session row exists (keyed by root identity) and return
/// it — the way every integration test creates a Session now, mirroring what
/// `ingestion::ensure_logical_session` does for real discoveries.
pub fn ensure_session(
    db: &noending::storage::Db,
    id: Id,
    agent: AgentTool,
    root_native_session_id: impl Into<String>,
) -> Session {
    let root_id = root_native_session_id.into();
    let (row_id, _) = db
        .upsert_logical_session_unchecked(agent, &root_id, None, None, None, None, None, None)
        .expect("ensure logical session");
    let _ = id; // row id is store-assigned; callers use the returned Session
    db.get_session(&row_id).unwrap().expect("session row")
}

/// Ensure the session row's root-source columns point at `source_path`
/// (source identity = the session's root id).
pub fn ensure_session_source(
    db: &noending::storage::Db,
    agent: AgentTool,
    root_native_session_id: &str,
    source_path: &str,
) -> String {
    let (session_id, _) = db
        .upsert_logical_session(
            agent,
            root_native_session_id,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            "test_root",
            source_path,
            &serde_json::json!({}),
        )
        .expect("ensure session source");
    session_id
}

/// A parsed root-conversation message, ready for `commit_ingest`.
pub fn parsed_message(
    source_message_id: impl Into<String>,
    role: noending::domain::SessionMessageRole,
    content: impl Into<String>,
) -> noending::domain::ParsedSessionMessage {
    noending::domain::ParsedSessionMessage {
        source_message_id: Some(source_message_id.into()),
        ts: None,
        role,
        content: content.into(),
    }
}

/// Seed a logical session + conversation messages through the production
/// commit path (`commit_ingest`), so a fixture conversation satisfies the same
/// invariants a real ingest does. Returns (session row, stored messages).
pub fn seed_conversation(
    db: &noending::storage::Db,
    agent: AgentTool,
    root_native_session_id: &str,
    messages: &[noending::domain::ParsedSessionMessage],
) -> (Session, Vec<noending::domain::SessionMessage>) {
    let (session_id, _) = db
        .upsert_logical_session_unchecked(
            agent,
            root_native_session_id,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("seed: ensure logical session");
    let stored = db
        .commit_ingest(&session_id, messages, &seed_source(0))
        .expect("seed: commit ingest");
    let session = db.get_session(&session_id).unwrap().expect("seed: session");
    (session, stored)
}

/// A replay-shaped source update (full scan from genesis).
pub fn seed_source(generation: i64) -> noending::domain::SourceCursorUpdate {
    noending::domain::SourceCursorUpdate {
        file_identity: format!("seed-identity-{generation}"),
        generation,
        byte_offset: 100,
        last_seen_size: 100,
        mtime: None,
        start_byte_offset: 0,
        prefix_hash: String::new(),
    }
}

pub fn associate_path_project(
    conn: &rusqlite::Connection,
    task: &str,
    path: &str,
) -> noending::error::Result<()> {
    conn.execute("INSERT OR IGNORE INTO workstream_projects(workstream_id,project_id) SELECT ?1,project_id FROM workspace_paths WHERE id=?2",rusqlite::params![task,path])?;
    Ok(())
}

/// Content search through the same scoped engine used by `ne search`.
pub fn search_messages(
    db: &noending::storage::Db,
    query: &str,
    limit: i64,
) -> noending::error::Result<Vec<noending::search::SearchHit>> {
    if query.trim().is_empty() {
        return Ok(vec![]);
    }
    Ok(noending::search::sessions::page(
        db,
        query.trim(),
        &noending::search::sessions::SessionFilter {
            scope: "all".into(),
            ..Default::default()
        },
        limit as usize,
        0,
        None,
    )?
    .0
    .into_iter()
    .map(|r| r.hit)
    .collect())
}

pub mod summary;
