//! Session listing, detail and message projections.

use serde::Serialize;
use tauri::State;

use crate::domain::*;
use crate::error::{other, Result};

use super::{with_db, AppState};

#[derive(Serialize)]
pub struct SessionTask {
    id: String,
    title: String,
    status: String,
    completed: i64,
    total: i64,
}

// Ownership is a task relationship, independent of whether the session's
// plugin is currently available. Use one indexed query for the sidebar.
fn managed_tasks(db: &crate::storage::Db, session: &str) -> Result<Vec<SessionTask>> {
    let conn = db.read();
    let mut stmt = conn.prepare_cached(
        "SELECT w.id,w.title,w.status,count(i.id) FILTER (WHERE i.status='completed'),count(i.id)
         FROM workstreams w LEFT JOIN task_items i ON i.task_id=w.id AND i.status!='cancelled'
         WHERE w.lead_session_id=?1 AND w.visibility='normal'
         GROUP BY w.id ORDER BY w.updated_at DESC,w.id",
    )?;
    let rows = stmt.query_map([session], |row| {
        Ok(SessionTask {
            id: row.get(0)?,
            title: row.get(1)?,
            status: row.get(2)?,
            completed: row.get(3)?,
            total: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[test]
fn session_tasks_follow_the_lead_and_count_only_non_cancelled_items() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::storage::Db::open(&dir.path().join("tasks.db")).unwrap();
    db.write().execute_batch("
        INSERT INTO workstreams(id,title,lead_session_id,visibility,status,created_at,updated_at) VALUES
            ('one','First','lead','normal','active','1','2'),
            ('two','Second','lead','normal','completed','1','1'),
            ('hidden','Hidden','lead','archived','active','1','3');
        INSERT INTO task_items(id,task_id,title,status,created_at,updated_at) VALUES
            ('done','one','Done','completed','1','1'),
            ('work','one','Work','active','1','1'),
            ('omit','one','Omit','cancelled','1','1');").unwrap();
    let list = |id: &str| managed_tasks(&db, id).unwrap();
    let rows = list("lead");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "one");
    assert_eq!((rows[0].completed, rows[0].total), (1, 2));
    assert_eq!(rows[1].status, "completed");
    assert_eq!(rows[1].total, 0);
    assert!(list("other").is_empty());
    db.write()
        .execute(
            "UPDATE workstreams SET lead_session_id='other' WHERE id='one'",
            [],
        )
        .unwrap();
    assert_eq!(list("other")[0].id, "one");
    assert_eq!(list("lead").len(), 1);
}

/// Page size for the conversation reader: what one upward scroll asks for.
const MESSAGE_PAGE_DEFAULT: i64 = 60;
const MESSAGE_PAGE_MAX: i64 = 200;
/// 一轮中间回复的展开上限：单轮通常几十条，超过就截断并如实告知。
const TURN_INTERMEDIATES_MAX: i64 = 400;

#[derive(Serialize)]
pub struct SessionDetail {
    pub can_rename: bool,
    pub session: Session,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub managed_tasks: Vec<SessionTask>,
    /// Message count statistics (user messages vs agent replies).
    pub message_stats: SessionMessageStats,
    /// Session Detail shows the WorkspacePath and the Project behind it,
    /// read-only. They travel as display strings because `workspace_path_id`
    /// alone would make the UI join a table it has no command for — and the
    /// Project shown here is derived through that path, never picked by a user.
    pub workspace_path: Option<SessionWorkspacePath>,
    /// Fresh (detail-load time) verdict on the session's source.
    /// `missing` means the adapter confirmed it absent; every other failure
    /// stays `unavailable`.
    pub source_status: SourceAvailability,
    /// Resume eligibility: active session + a present source.
    pub can_resume: bool,
    /// when this session is a fork, its source Session summary.
    pub forked_from: Option<Session>,
}

#[derive(Serialize)]
pub struct SessionWorkspacePath {
    pub id: String,
    pub canonical_path: String,
    pub exists: bool,
    pub project_id: String,
    pub project_name: String,
}

// Board scope: unarchived (default) | archived | all.
#[tauri::command]
pub async fn list_sessions(
    state: State<'_, AppState>,
    project_id: Option<String>,
    agent: Option<String>,
    scope: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<SessionListItem>> {
    if limit.is_some_and(|limit| !(1..=500).contains(&limit)) {
        return Err(other("会话预览数量必须在 1～500 之间"));
    }
    let agent = agent.and_then(|a| AgentTool::parse(&a));
    let scope = scope
        .as_deref()
        .map(SessionListScope::parse)
        .unwrap_or_default();
    let db = state.db.clone();
    super::run_on_blocking_worker(move || {
        db.list_session_items(
            crate::storage::SessionFilter {
                project_id,
                agent,
                scope,
            },
            limit,
        )
    })
    .await?
}

#[tauri::command]
pub async fn get_session_counts_by_tool(
    state: State<'_, AppState>,
) -> Result<std::collections::HashMap<String, i64>> {
    let db = state.db.clone();
    super::run_on_blocking_worker(move || db.session_counts_by_agent()).await?
}

#[tauri::command]
pub async fn get_tool_latest_activities(
    state: State<'_, AppState>,
) -> Result<std::collections::HashMap<String, String>> {
    let db = state.db.clone();
    super::run_on_blocking_worker(move || db.agent_latest_activities()).await?
}

/// Filesystem and executable checks run off the UI thread, in one batch.
#[tauri::command]
pub async fn get_session_terminal_states(
    state: State<'_, AppState>,
    session_ids: Vec<String>,
) -> Result<std::collections::HashMap<String, crate::launcher::availability::TerminalResumeState>> {
    let db = state.db.clone();
    super::run_on_blocking_worker(move || {
        crate::launcher::availability::terminal_resume_states(&db, &session_ids)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn get_session_dispatch_status(
    app: tauri::AppHandle,
    session_id: String,
) -> Result<crate::workspace::dispatch::automatic::status::Status> {
    use tauri::Manager;
    super::run_on_blocking_worker(move || {
        let state = app.state::<AppState>();
        let registry = app.state::<crate::terminal::TerminalRegistry>();
        let row = state
            .db
            .get_session(&session_id)?
            .ok_or_else(|| other("会话不存在"))?;
        Ok(crate::workspace::dispatch::automatic::status::session(
            &state.db, &registry, &row,
        ))
    })
    .await?
}

#[tauri::command]
pub async fn rename_session(
    app: tauri::AppHandle,
    session_id: String,
    title: String,
) -> Result<()> {
    use tauri::Manager;
    super::run_on_blocking_worker(move || {
        let state = app.state::<AppState>();
        let registry = app.state::<crate::terminal::TerminalRegistry>();
        crate::agent_runtime::rename::apply(&state.db, &registry, &session_id, Some(&title))?;
        super::ingestion::enqueue(
            &app,
            super::ingestion::IngestScope::RefreshSession(session_id),
        );
        Ok(())
    })
    .await?
}

#[tauri::command]
pub fn get_session_detail(state: State<AppState>, session_id: String) -> Result<SessionDetail> {
    with_db(&state, |db| {
        let mut session = db
            .get_session(&session_id)?
            .ok_or_else(|| other("Session 不存在"))?;
        let message_stats = db.session_message_stats(&session_id)?;
        let adapter = crate::adapters::adapter_for(session.agent);
        let source_status = adapter.inspect_session_source(&session)?;
        session.source_path = adapter
            .session_source_path(&session)
            .to_string_lossy()
            .into_owned();
        let cwd_usable = session
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map_or(true, crate::launcher::is_usable_directory);
        let can_resume =
            !session.is_archived() && source_status == SourceAvailability::Present && cwd_usable;
        let workspace_path = match session.workspace_path_id.as_deref() {
            Some(id) => db.get_workspace_path(id)?.map(|wp| {
                Ok::<_, crate::error::AppError>(SessionWorkspacePath {
                    id: wp.id.clone(),
                    canonical_path: wp.canonical_path.clone(),
                    exists: wp.exists,
                    project_name: db
                        .get_project(&wp.project_id)?
                        .map(|p| p.name)
                        .unwrap_or_default(),
                    project_id: wp.project_id.clone(),
                })
            }),
            None => None,
        };
        // the fork provenance, resolved to a summary when the source
        // session still exists locally.
        let forked_from = match session.forked_from_session_id.as_deref() {
            Some(id) => db.get_session(id)?,
            None => None,
        };
        Ok(SessionDetail {
            can_rename: crate::storage::session_titles::can_rename(session.agent),
            managed_tasks: managed_tasks(db, &session_id)?,
            session,
            message_stats,
            workspace_path: workspace_path.transpose()?,
            source_status,
            can_resume,
            forked_from,
        })
    })
}

/// Locate the session's source from the stored identity.
#[tauri::command]
pub fn reveal_session_source(state: State<AppState>, session_id: String) -> Result<()> {
    let session = state
        .db
        .get_session(&session_id)?
        .ok_or_else(|| other("源会话路径不可用"))?;
    let path = crate::adapters::adapter_for(session.agent).session_source_path(&session);
    crate::platform::paths::reveal_file(&path)
}

/// One message of a window: the message plus the projection ordinal that puts
/// it in the conversation. The reader orders by `ordinal`, so the rendered
/// order never depends on the order pages were fetched or merged in.
#[derive(Serialize)]
pub struct SessionWindowMessage {
    pub ordinal: i64,
    #[serde(flatten)]
    pub message: SessionMessage,
    /// Final replies only: the turn's collapsible intermediate block. Absent
    /// when there is nothing to collapse.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<SessionTurnSummary>,
}

impl From<crate::storage::WindowedMessage> for SessionWindowMessage {
    fn from(row: crate::storage::WindowedMessage) -> Self {
        Self {
            ordinal: row.ordinal,
            message: row.message,
            turn: row.turn.map(|turn| SessionTurnSummary {
                boundary_ordinal: turn.boundary_ordinal,
                boundary_ts: turn.boundary_ts,
                count: turn.count,
            }),
        }
    }
}

/// The turn a final reply closes, as its reader-facing summary.
#[derive(Serialize)]
pub struct SessionTurnSummary {
    /// The turn's user message — the exclusive lower bound of the expand
    /// range. `0` means the turn opens at the conversation's beginning.
    pub boundary_ordinal: i64,
    /// That user message's ts; the block header derives a duration from it.
    pub boundary_ts: Option<String>,
    /// How many intermediate messages the range holds.
    pub count: i64,
}

/// One page of a Session's Conversation, read backward from the newest message.
#[derive(Serialize)]
pub struct SessionMessageWindow {
    pub messages: Vec<SessionWindowMessage>,
    /// The fact generation the page was read from. A caller paging upward that
    /// sees it change must reload from the tail: the conversation was rewritten.
    pub generation: i64,
    /// How many messages the conversation holds in total（含中间回复）——头部
    /// 的「共 N 条」拿它计数；分页本身按骨架走。
    pub total: i64,
    /// The max projection ordinal of the conversation："是否已在尾部"
    /// 拿它比，不拿 total 比。
    pub tail_ordinal: i64,
    /// 上方还有多少条骨架消息没加载（「加载更早」的计数）。
    pub remaining: i64,
    /// Cursor for the next, older page; `None` means the beginning was reached.
    pub next_before_ordinal: Option<i64>,
}

impl From<crate::storage::MessageWindow> for SessionMessageWindow {
    fn from(window: crate::storage::MessageWindow) -> Self {
        Self {
            messages: window
                .messages
                .into_iter()
                .map(SessionWindowMessage::from)
                .collect(),
            generation: window.generation,
            total: window.total,
            tail_ordinal: window.tail_ordinal,
            remaining: window.remaining,
            next_before_ordinal: window.next_before_ordinal,
        }
    }
}

/// One turn's expanded intermediates.
#[derive(Serialize)]
pub struct TurnIntermediates {
    pub messages: Vec<SessionWindowMessage>,
    /// The range exceeded the cap and was cut short.
    pub truncated: bool,
}

/// One mark on the conversation's navigation rail: a USER message's position.
#[derive(Serialize)]
pub struct SessionMessageMark {
    pub ordinal: i64,
    pub preview: String,
}

/// The Conversation as pages. `before_ordinal = None` is the newest page, and
/// an older page is fetched by passing the previous page's cursor back.
/// `after_ordinal` reads the other direction — the messages NEWER than it —
/// which is how a reader that jumped into the middle keeps going forward.
/// 一页按「用户消息 + 每轮最终回复」计（骨架），运行工具 的中间输出不占加载配额，
/// 由每条最终回复的 `turn` 摘要标注成可展开的块。
#[tauri::command]
pub fn get_session_messages(
    state: State<AppState>,
    session_id: String,
    before_ordinal: Option<i64>,
    after_ordinal: Option<i64>,
    limit: Option<i64>,
    include_intermediates: Option<bool>,
) -> Result<SessionMessageWindow> {
    let limit = limit
        .unwrap_or(MESSAGE_PAGE_DEFAULT)
        .clamp(1, MESSAGE_PAGE_MAX);
    with_db(&state, |db| {
        let turns_only = !include_intermediates.unwrap_or(false);
        db.read_message_window(
            &session_id,
            before_ordinal,
            after_ordinal,
            limit,
            turns_only,
        )
        .map(SessionMessageWindow::from)
    })
}

#[tauri::command]
pub async fn get_session_message_context(
    state: State<'_, AppState>,
    session_id: String,
    message_id: String,
) -> Result<Option<SessionMessageWindow>> {
    let db = state.db.clone();
    super::run_on_blocking_worker(move || {
        Ok(db
            .message_context(&session_id, &message_id)?
            .map(SessionMessageWindow::from))
    })
    .await?
}

/// 一轮展开后的中间回复：用户消息（`after_ordinal`）与最终回复（`before_ordinal`）
/// 之间的全部消息，旧→新。中间回复块展开时取。
#[tauri::command]
pub fn get_turn_intermediates(
    state: State<AppState>,
    session_id: String,
    after_ordinal: i64,
    before_ordinal: i64,
) -> Result<TurnIntermediates> {
    with_db(&state, |db| {
        let (messages, truncated) = db.turn_intermediates(
            &session_id,
            after_ordinal,
            before_ordinal,
            TURN_INTERMEDIATES_MAX,
        )?;
        Ok(TurnIntermediates {
            messages: messages
                .into_iter()
                .map(SessionWindowMessage::from)
                .collect(),
            truncated,
        })
    })
}

/// Where the USER messages sit in the CURRENT conversation, in order: what the
/// navigation rail draws and jumps to.
#[tauri::command]
pub fn get_session_user_message_marks(
    state: State<AppState>,
    session_id: String,
) -> Result<Vec<SessionMessageMark>> {
    with_db(&state, |db| {
        Ok(db
            .user_message_marks(&session_id)?
            .into_iter()
            .map(|mark| SessionMessageMark {
                ordinal: mark.ordinal,
                preview: mark.preview,
            })
            .collect())
    })
}
