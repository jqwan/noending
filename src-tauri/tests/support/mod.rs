//! Fixture constructors shared by the integration tests.
//!
//! They live here rather than on the domain types because no production path
//! builds a whole object by hand: these are only ever the *input* to such a
//! path, so the domain stays free of fixture-only constructors.
#![allow(dead_code)] // each test binary uses a subset

use noending::domain::{AgentTool, Id, Project, Session, Workstream};
use noending_lib as noending;

/// Exercise both phases of a single-project deletion in lifecycle fixtures.
pub fn delete_one_project(
    db: &noending::storage::Db,
    id: &str,
    policy: &dyn noending::workspace::project::WorkspacePolicy,
    home: Option<&noending::workspace::home::NoEndingHome>,
) -> noending::error::Result<noending::workspace::project::ProjectDeletion> {
    use noending::workspace::project::{delete_projects_permanently, project_deletion_impact};
    let ids = [id.to_owned()];
    let impact = project_deletion_impact(db, &ids, policy)?;
    delete_projects_permanently(db, &ids, &impact, policy, home)
}

/// Point the resolver at a binary that certainly exists so `resolve_install`
/// never touches PATH (`current_exe` is real on macOS, Windows and Linux).
pub fn seed_installation(db: &noending::storage::Db, agent: AgentTool) {
    db.save_installation(&noending::platform::exec_resolver::AgentToolInstallation {
        agent,
        executable_path: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .to_string(),
        version: Some("test".into()),
    })
    .unwrap();
}

pub fn session_desktop(
    home: &noending::workspace::home::NoEndingHome,
    sessions: &[&str],
) -> noending::session_control::DesktopHost {
    use noending::session_control::{ControlCommand, DesktopHost};
    let db = noending::storage::Db::open(&home.db_path).unwrap();
    use rusqlite::OptionalExtension;
    let mut identities = std::collections::HashMap::new();
    for &session in sessions {
        let agent = db
            .read()
            .query_row(
                "SELECT a.agent_id FROM sessions s
                 JOIN workspace_paths w ON w.id=s.workspace_path_id
                 JOIN project_agents a ON a.project_id=w.project_id
                 WHERE s.id = ?1",
                [session],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .unwrap();
        identities.insert(session.to_owned(), agent);
    }
    DesktopHost::start(home, move |command, terminal| {
        if let ControlCommand::Service {
            operation: noending::session_control::ServiceOperation::Status,
            instance_id: None,
            offer_settings: false,
        } = &command
        {
            assert!(terminal
                .as_ref()
                .is_some_and(|t| identities.contains_key(t)));
            return Ok(serde_json::json!({"state":"running","terminals":identities.len()}));
        }
        let profile = matches!(command, ControlCommand::VerifyAgentProfile { .. });
        if let (
            ControlCommand::VerifyAgentSession { access }
            | ControlCommand::VerifyAgentProfile { access }
            | ControlCommand::VerifyTerminalIdentity { access },
            Some(id),
        ) = (command, terminal)
        {
            if let Some(agent) = identities.get(&id) {
                if access == format!("test-access-{id}") && (!profile || agent.is_some()) {
                    return Ok(
                        serde_json::json!({"session_id":id,"identity_revision":0,"agent_id":agent}),
                    );
                }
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

#[cfg(target_os = "macos")]
pub fn deny_home_file_access(
    home: &noending::workspace::home::NoEndingHome,
    program: impl AsRef<std::ffi::OsStr>,
) -> std::process::Command {
    sandboxed_command(home, program, None)
}

#[cfg(target_os = "macos")]
fn sandboxed_command(
    home: &noending::workspace::home::NoEndingHome,
    program: impl AsRef<std::ffi::OsStr>,
    socket: Option<&std::path::Path>,
) -> std::process::Command {
    let physical = home.root.canonicalize().unwrap();
    let root = serde_json::to_string(&physical).unwrap();
    let mut command = std::process::Command::new("/usr/bin/sandbox-exec");
    let mut profile =
        format!("(version 1)(allow default)(deny file-read* file-write* (subpath {root}))");
    if let Some(socket) = socket {
        let socket = serde_json::to_string(socket).unwrap();
        profile.push_str(&format!("(deny network-outbound)(allow network-outbound (remote unix-socket (literal {socket})))"));
    }
    command.arg("-p").arg(profile).arg(program);
    command
}

pub fn restricted_session_command(
    home: &noending::workspace::home::NoEndingHome,
    host: &noending::session_control::DesktopHost,
    program: impl AsRef<std::ffi::OsStr>,
    session: &str,
) -> std::process::Command {
    let socket = host.terminal_rpc_socket().expect(
        "测试宿主未能启动终端 RPC，请查看启动错误。Windows 请在普通桌面终端中运行宿主集成测试",
    );
    #[cfg(target_os = "macos")]
    let mut command = sandboxed_command(home, program, Some(socket));
    #[cfg(not(target_os = "macos"))]
    let mut command = std::process::Command::new(program);
    session_credentials(&mut command, session);
    command
        .env("NOENDING_HOME", home.root.join("wrong-home"))
        .env("NOENDING_TERMINAL_RPC_SOCKET", socket)
        .env_remove("NOENDING_EXTERNAL_HOST");
    command
}

/// Register a real, user-created archive and attach a verified test session.
pub fn workspace_manager(
    db: &noending::storage::Db,
    home: &noending::workspace::home::NoEndingHome,
    session: &str,
) {
    let project = noending::agent::create_profile(
        db,
        home,
        &noending::workspace::wiring::WorkspaceLayer::new(home),
        noending::agent::AgentCreate {
            name: "Test agent".into(),
            agents: None,
        },
    )
    .unwrap();
    let path_id: String = db
        .read()
        .query_row(
            "SELECT workspace_path_id FROM project_agents WHERE project_id=?1",
            [project.id],
            |row| row.get(0),
        )
        .unwrap();
    db.write().execute(
        "INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id,cwd)
         VALUES(?1,'codex',?1,'jsonl',?1,?2,(SELECT canonical_path FROM workspace_paths WHERE id=?2))
         ON CONFLICT(id) DO UPDATE SET workspace_path_id=excluded.workspace_path_id,cwd=excluded.cwd",
        rusqlite::params![session, path_id],
    ).unwrap();
}

pub fn session_agent(db: &noending::storage::Db, session: &str) -> String {
    db.read().query_row("SELECT a.agent_id FROM project_agents a JOIN sessions s ON s.workspace_path_id=a.workspace_path_id WHERE s.id=?1", [session],|row|row.get(0)).unwrap()
}

pub fn register_directory(
    db: &noending::storage::Db,
    home: &noending::workspace::home::NoEndingHome,
    directory: &std::path::Path,
) -> noending::domain::WorkspacePath {
    let layer = noending::workspace::wiring::WorkspaceLayer::new(home);
    let projection = layer.projection();
    let observation = projection.observer().observe(directory.to_str().unwrap());
    noending::workspace::project::ensure_workspace_path(db, &observation, projection.policy())
        .unwrap()
}

pub fn command_as(exe: impl AsRef<std::ffi::OsStr>, session: &str) -> std::process::Command {
    let mut command = std::process::Command::new(exe);
    session_credentials(&mut command, session);
    command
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

pub mod mcp;
