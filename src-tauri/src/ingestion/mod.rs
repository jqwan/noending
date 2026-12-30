//! Session ingestion: discover sources → ensure Sessions → ingest changed
//! sources.
//!
//! Only facts, source cursors, message order and fact generation are persisted.
//!
//! Invariants:
//! - raw agent sources are never modified;
//! - complete snapshots remove retired messages; unavailable or incomplete
//!   sources preserve the last reliable conversation and cursor;
//! - messages, the cursor and the activity stamps advance only in the ONE
//!   transaction inside `Db::commit_ingest`, which re-checks the session's
//!   lifecycle first.
//!
//! A session IS its root source. Child/side sources an agent tool spawns alongside
//! (subagent transcripts, sidechains, derived pages) are recognized at
//! discovery and skipped silently — recognition is what keeps e.g. codex
//! subagent rollouts from becoming fake sessions. Concurrency is the storage
//! layer's (`Db` = one writer + a WAL reader), so ingestion just reads files
//! and calls the store.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::adapters::{
    AgentAdapter, DiscoveredMember, DiscoveredMemberKind, DiscoveryBatch, PreparedRead,
};
use crate::domain::{AgentTool, Session, SourceAvailability};
use crate::error::{other, Result};
use crate::storage::Db;

/// A Session's display title, in two tiers: the root's NATIVE title (the agent tool
/// app's own name — it may appear or be renamed as the conversation moves on,
/// so each ingest writes it through) and a text-derived FALLBACK (the first
/// real user text, then the first visible assistant text — fixed at the
/// conversation's beginning, so it only ever fills an EMPTY slot). Child /
/// side members can never rename a Logical Session because they never reach
/// this function, and the split lives here and only here: adapters report the
/// sources, they do not decide between them.
pub fn session_title_sources(d: &DiscoveredMember) -> (Option<String>, Option<String>) {
    // A native name can be longer than a prose excerpt, or start with
    // punctuation such as "[project]". Never truncate it during a refresh.
    let native = d.native_title.as_deref().and_then(|name| match d.agent {
        AgentTool::Codex | AgentTool::ClaudeCode | AgentTool::Pi | AgentTool::Antigravity => {
            Some(name.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        }
        _ => crate::adapters::title_from_text(name),
    });
    let fallback = d
        .first_user_text
        .as_deref()
        .or(d.first_agent_text.as_deref())
        .and_then(crate::adapters::title_from_text);
    (native, fallback)
}

/// Ensure the Logical Session row for a Root/ForkRoot discovery: create or refresh
/// keyed by the root's Resume identity, and attach its WorkspacePath through the
/// app-wide seam.
///
/// The attach is discovery's only piece of workspace work, and deliberately not
/// per-message: `workspace_path_id` is re-resolved only when the row is created or
/// its cwd moved.
/// `Ok(None)`：这是一条还不该入库的新会话——源文件里没有任何消息。
/// TUI 启动即落盘的空源文件（codex 的 rollout 在首条消息前只有 meta 行）
/// 不建行，等下一轮消息出现后再进库；已存在的会话永远照常走更新路径。
pub(crate) fn ensure_logical_session(
    db: &Db,
    d: &DiscoveredMember,
    attacher: &dyn crate::workspace::WorkspaceAttaching,
) -> Result<Option<(Session, bool)>> {
    let (native_title, fallback_title) = session_title_sources(d);
    let raw_path = d.source_path.to_string_lossy().to_string();
    let mapped = crate::workspace::home::relocation::historical_cwd(
        db,
        d.agent,
        &d.source_member_id,
        &d.source_path,
        d.cwd.as_deref(),
    )?;
    let cwd = mapped.as_deref().or(d.cwd.as_deref());
    let observed_cwd = cwd.map(str::trim).filter(|p| !p.is_empty());

    #[cfg(target_os = "macos")]
    let isolated = match crate::storage::isolated_ingest_root(&db.read())
        .and_then(|root| crate::terminal::isolated_transcript(&root, &d.source_path))
    {
        Some(Ok(admission)) if admission.accepts(d.agent, &d.source_member_id, observed_cwd) => {
            Some(admission)
        }
        Some(_) => return Ok(None),
        None => None,
    };
    #[cfg(target_os = "macos")]
    if let Some(admission) = &isolated {
        if db
            .find_session_by_root_native_id(d.agent, &d.source_member_id)?
            .is_some_and(|old| !admission.permits_previous(&old.id, &old.source_path))
        {
            return Ok(None);
        }
    }

    // 新会话必须有消息才入库（空 TUI 壳不占看板，也空出匹配窗口）。
    if db
        .find_session_by_root_native_id(d.agent, &d.source_member_id)?
        .is_none()
        && d.first_user_text.is_none()
        && d.first_agent_text.is_none()
    {
        return Ok(None);
    }

    #[cfg(target_os = "macos")]
    let canonicalize_codex = isolated.is_none();
    #[cfg(not(target_os = "macos"))]
    let canonicalize_codex = true;
    if d.agent == AgentTool::Codex && canonicalize_codex {
        db.canonicalize_codex_identity(&d.source_member_id, &d.metadata)?;
    }
    let path_id =
        crate::workspace::session::resolve_session_path(&db.write(), attacher, observed_cwd)?;

    #[cfg(target_os = "macos")]
    if let Some(admission) = &isolated {
        let Some(path_id) = path_id.as_deref() else {
            return Ok(None);
        };
        let conn = db.read();
        let project: String = conn.query_row(
            "SELECT project_id FROM workspace_paths WHERE id = ?1",
            [path_id],
            |row| row.get(0),
        )?;
        if project != admission.project {
            return Ok(None);
        }
    }

    let (session_id, is_new) = db.upsert_logical_session(
        d.agent,
        &d.source_member_id,
        native_title.as_deref(),
        fallback_title.as_deref(),
        cwd,
        path_id.as_deref(),
        None, // fork provenance is resolved separately, below
        d.started_at.as_deref(),
        d.last_activity_at.as_deref(),
        &d.source_kind,
        &raw_path,
        &d.metadata,
    )?;

    let mut stored = db
        .get_session(&session_id)?
        .unwrap_or_else(|| unreachable!());

    // A topology refresh may have moved the root's cwd: the attachment moves
    // in the one transaction below, so an interrupted pass can never leave the
    // row claiming a path it no longer has.
    if !is_new {
        if let Some(new_path) = path_id {
            if stored.workspace_path_id.as_deref() != Some(new_path.as_str()) {
                db.tx(|tx| {
                    crate::workspace::session::move_session_to_path_conn(tx, &session_id, &new_path)
                })?;
                stored = db
                    .get_session(&session_id)?
                    .unwrap_or_else(|| unreachable!());
            }
        }
    }
    Ok(Some((stored, is_new)))
}

/// The "source is unchanged since its last ingest" predicate discovery uses to
/// skip re-parsing sources whose facts are already stored. A source is unchanged
/// when its stored cursor identity, size and mtime all still match the file on
/// disk; anything else (new, grown, touched, replaced) gets parsed. Only TITLED
/// sessions are listed: an untitled row may just predate a title source, and
/// re-parsing its unchanged file is what heals it.
fn unchanged_since_cursor(
    db: &Db,
    sessions: &[Session],
) -> Result<impl Fn(&std::path::Path) -> bool> {
    let mut skipset = db.session_source_skipset()?;
    // Older refreshes could advance past title entries without reading them.
    // Rediscover those transcripts once, then resume the normal stat fast path.
    for session in sessions {
        if matches!(session.agent, AgentTool::ClaudeCode | AgentTool::Pi)
            && session.metadata["native_name_checked"] != true
        {
            skipset.remove(&session.source_path);
        }
    }
    Ok(move |path: &std::path::Path| {
        let Some((identity, size, mtime)) = skipset.get(&path.to_string_lossy().to_string()) else {
            return false;
        };
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => return false,
        };
        if *size != meta.len() as i64 {
            return false;
        }
        let Some(stored) = mtime else { return false };
        let same_mtime = match crate::adapters::mtime_secs(&meta) {
            // Same 1e-6 tolerance the delta reader uses: a touch without a
            // byte change must not force a full re-parse.
            Some(observed) => (observed - stored).abs() <= 1e-6,
            None => false,
        };
        same_mtime && crate::adapters::file_identity(path) == *identity
    })
}
/// One full discovery→resolve→attach pass for one agent's batch. Roots
/// first, children/sides second — so a parent discovered later in the same
/// batch is still found, and scan order never decides identity.
struct ResolvedBatch {
    touched_session_ids: BTreeSet<String>,
    prepared: std::collections::HashMap<PathBuf, PreparedRead>,
}

fn resolve_batch(
    db: &Db,
    adapter: &dyn AgentAdapter,
    discovered: DiscoveryBatch,
) -> Result<ResolvedBatch> {
    let agent = adapter.tool();
    let attacher = crate::workspace::session::workspace_attacher();
    let mut touched_session_ids = BTreeSet::new();

    for d in &discovered.members {
        if !d.kind.is_logical_root() {
            continue;
        }
        match ensure_logical_session(db, d, attacher.as_ref()) {
            Ok(Some((s, _))) => {
                touched_session_ids.insert(s.id.clone());
            }
            Ok(None) => {}

            Err(e) => eprintln!("[ingest] root {} failed: {}", d.source_member_id, e),
        }
    }

    for d in &discovered.members {
        if d.kind != DiscoveredMemberKind::ForkRoot {
            continue;
        }
        #[cfg(target_os = "macos")]
        if crate::storage::isolated_ingest_root(&db.read())
            .and_then(|root| crate::terminal::isolated_transcript(&root, &d.source_path))
            .is_some()
        {
            // The private transcript cannot assert provenance of any other
            // stored session. Ordinary native discovery still records forks.
            continue;
        }
        let Some(parent_id) = d.parent_source_member_id.as_deref() else {
            continue;
        };
        let Ok(Some(parent_session)) = db.find_session_by_root_native_id(agent, parent_id) else {
            continue;
        };
        let Ok(Some(fork_session)) = db.find_session_by_root_native_id(agent, &d.source_member_id)
        else {
            continue;
        };
        if fork_session.forked_from_session_id.is_none() && parent_session.id != fork_session.id {
            let _ = db.tx(|tx| {
                tx.execute(
                    "UPDATE sessions SET forked_from_session_id = ?2
                     WHERE id = ?1 AND forked_from_session_id IS NULL",
                    rusqlite::params![fork_session.id, parent_session.id],
                )?;
                Ok(())
            });
        }
    }

    Ok(ResolvedBatch {
        touched_session_ids,
        prepared: discovered.prepared,
    })
}

/// Ingest ONE logical session: read every changed member's delta and commit each
/// atomically. Shared by interactive single-session flows (resume) and the
/// reconcile pass alike — source parsing needs no database lock, and the storage
/// layer serializes the writes itself.
///
/// Writes messages, cursors, projections and fact generations. Verified Codex
/// rollout aliases are consolidated while retaining their app-owned content.
/// Does not invoke AI or generate summaries.
/// Returns the number of newly stored messages.
pub fn ingest_session(db: &Db, session: &Session) -> Result<i64> {
    ingest_session_mode(db, session, false, None)
}

fn ingest_session_mode(
    db: &Db,
    session: &Session,
    force_full: bool,
    prepared: Option<PreparedRead>,
) -> Result<i64> {
    let started = crate::storage::now();
    let Some(observed) = db.get_session(&session.id)? else {
        return Ok(0);
    };
    let session = &observed;
    #[cfg(target_os = "macos")]
    if let Some(admission) = crate::storage::isolated_ingest_root(&db.read()).and_then(|root| {
        crate::terminal::isolated_transcript(&root, std::path::Path::new(&session.source_path))
    }) {
        let admission = admission?;
        if !admission.accepts(
            session.agent,
            &session.root_native_session_id,
            session.cwd.as_deref(),
        ) {
            return Err(other("隔离终端的历史来源已变化。"));
        }
    }
    let result = ingest_session_inner(db, session, force_full, prepared);
    let outcome = if crate::platform::cancellation::requested() {
        "cancelled"
    } else if result.is_err() {
        "failed"
    } else if matches!(
        crate::adapters::adapter_for(session.agent).inspect_session_source(session),
        Ok(SourceAvailability::Missing)
    ) {
        "missing"
    } else {
        "success"
    };
    if result.is_ok() && outcome == "success" {
        if let Some(current) = db.get_session(&session.id)? {
            if current.agent == AgentTool::Codex
                && crate::adapters::adapter_for(current.agent)
                    .source_matches_cursor(&current, &current.source_cursor())?
            {
                db.reconcile_codex_rollouts(&current)?;
            }
        }
    }
    db.tx(|tx| {
        let same_source: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND source_path=?2 AND source_kind=?3)",
            rusqlite::params![session.id, session.source_path, session.source_kind],
            |r| r.get(0),
        )?;
        if same_source {
            crate::storage::freshness::record(tx, "session", &session.id, &started, outcome)?;
        }
        Ok(())
    })?;
    result
}

fn ingest_session_inner(
    db: &Db,
    session: &Session,
    force_full: bool,
    prepared: Option<PreparedRead>,
) -> Result<i64> {
    crate::platform::cancellation::check()?;
    // A purge that raced this pass leaves nothing to attach the facts to.
    let Some(current) = db.get_session(&session.id)? else {
        return Ok(0);
    };
    // Public refresh callers may hold an older Session value. Capture the
    // current cursor immediately before reading; the commit guards this value.
    let session = &current;
    let adapter = crate::adapters::adapter_for(session.agent);
    let original_cursor = session.source_cursor();
    let mut cursor = original_cursor.clone();
    if force_full {
        cursor.byte_offset = 0;
        cursor.last_seen_size = 0;
        cursor.prefix_hash.clear();
        cursor.identity_tail_hash.clear();
    }
    // The source may have vanished since discovery; keep the facts and cursor
    // intact so a later discovery can resume it if the file returns.
    if matches!(
        adapter.inspect_session_source(session),
        Ok(SourceAvailability::Missing)
    ) {
        return Ok(0);
    }
    let read = (|| {
        if let Some(prepared) =
            prepared.filter(|p| p.base.as_ref().is_none_or(|base| base == &original_cursor))
        {
            let mut prepared = prepared.delta;
            if let Some(source) = prepared.source.as_mut() {
                let expected = crate::domain::SourceCursor {
                    source_file_identity: source.file_identity.clone(),
                    last_seen_size: source.last_seen_size,
                    mtime: source.mtime,
                    prefix_hash: source.prefix_hash.clone(),
                    ..Default::default()
                };
                if adapter.source_matches_cursor(session, &expected)? {
                    source.generation = if original_cursor.source_file_identity.is_empty() {
                        0
                    } else if source.file_identity != original_cursor.source_file_identity
                        || source.last_seen_size < original_cursor.last_seen_size
                    {
                        original_cursor.generation + 1
                    } else {
                        original_cursor.generation
                    };
                    return Ok(prepared);
                }
            }
        }
        adapter.read_session_delta(session, &cursor)
    })();
    let delta = match read {
        Ok(d) => d,
        Err(e) => {
            // The source can disappear between inspection and reading;
            // adapters wrap read errors differently, so confirm the current
            // source verdict instead of matching error text.
            if matches!(
                adapter.inspect_session_source(session),
                Ok(SourceAvailability::Missing)
            ) {
                return Ok(0);
            }
            return Err(other(format!(
                "session {} source read failed: {e}",
                session.root_native_session_id
            )));
        }
    };
    let Some(mut source) = delta.source else {
        return Ok(0);
    };
    // Forcing the reader past its metadata fast path is not a source rewrite.
    if force_full
        && source.file_identity == original_cursor.source_file_identity
        && source.byte_offset == original_cursor.byte_offset
        && source.last_seen_size == original_cursor.last_seen_size
        && source.prefix_hash == original_cursor.prefix_hash
    {
        source.generation = original_cursor.generation;
    }
    let mut failures = Vec::new();
    if !delta.complete_snapshot {
        failures.push("source contains an incomplete or invalid frame".to_string());
    }
    // The bytes frontier travels with the commit: same transaction, same
    // lifetime as the messages it covers. `complete_snapshot` tells the
    // projection maintenance whether a full re-scan is whole.
    crate::platform::cancellation::check()?;
    // A single-session refresh can consume a rename without discovery.
    // Cache it before advancing the cursor so a failure retries the same frames.
    if source.start_byte_offset > 0 || delta.complete_snapshot {
        if let Some(title) = delta
            .native_title
            .as_deref()
            .filter(|name| Some(*name) != session.title.as_deref())
        {
            db.cache_native_title(session, title)?;
        }
    }
    let stored = db.commit_ingest_guarded(
        &session.id,
        &delta.messages,
        &source,
        delta.complete_snapshot,
        Some(&original_cursor),
    )?;
    if !failures.is_empty() {
        return Err(other(format!(
            "Session {} ingestion incomplete: {}",
            session.id,
            failures.join("; ")
        )));
    }
    db.model_cache.synced(session, &source);
    Ok(stored.len() as i64)
}

fn process_resolved_batch<F>(
    db: &Db,
    mut batch: ResolvedBatch,
    on_session: &F,
    reingest: bool,
    failures: &mut Vec<String>,
) -> Result<(i64, BTreeSet<String>)>
where
    F: Fn(&Session),
{
    let mut total_messages = 0;
    let mut processed = BTreeSet::new();
    for id in batch.touched_session_ids {
        let Some(session) = db.get_session(&id)? else {
            continue;
        };
        processed.insert(id.clone());
        let prepared = batch
            .prepared
            .remove(&crate::adapters::adapter_for(session.agent).session_source_path(&session));
        on_session(&session);
        match ingest_session_mode(db, &session, reingest, prepared) {
            Ok(messages) => total_messages += messages,
            Err(e) => {
                eprintln!(
                    "[{}] ingest {} failed: {}",
                    if reingest { "reingest" } else { "reconcile" },
                    session.id,
                    e
                );
                failures.push(format!("Session {} ingest failed: {e}", session.id));
            }
        }
    }
    Ok((total_messages, processed))
}

/// Discovery may skip a stored source that is missing, unreadable or no longer
/// recognized. Retry within the selected roots. Missing sources preserve the
/// cursor, while read errors remain visible in the reconciliation report.
fn retry_undiscovered_sessions<F>(
    db: &Db,
    sessions: &[Session],
    roots: &[PathBuf],
    processed: &BTreeSet<String>,
    skipped_paths: &BTreeSet<PathBuf>,
    force_full: bool,
    on_session: &F,
    failures: &mut Vec<String>,
) -> Result<i64>
where
    F: Fn(&Session),
{
    let mut messages = 0;
    for session in sessions {
        if processed.contains(&session.id)
            || skipped_paths.contains(&PathBuf::from(&session.source_path))
            || !roots.iter().any(|root| {
                crate::workspace::is_within(&session.source_path, &root.to_string_lossy())
            })
        {
            continue;
        }
        on_session(session);
        match ingest_session_mode(db, session, force_full, None) {
            Ok(count) => messages += count,
            Err(error) => failures.push(format!(
                "Session {} ingest retry failed: {error}",
                session.id
            )),
        }
    }
    Ok(messages)
}

/// Full reconcile over every agent's registered sources: discover members,
/// resolve the logical graph, then ingest each active session — facts only,
/// no AI. `on_session` observes each session being processed.
pub fn reconcile_all<F>(db: &Db, on_session: &F) -> Result<(usize, i64)>
where
    F: Fn(&Session),
{
    let report = reconcile_all_report(db, on_session)?;
    if !report.failures.is_empty() {
        return Err(other(format!(
            "部分来源摄入失败：{}",
            report.failures.join("; ")
        )));
    }
    Ok((report.discovered, report.messages))
}

/// Detailed result for the background coordinator. A pass is considered
/// successful for freshness only when every registered source and Session was
/// discovered, resolved, and ingested without a partial failure.
pub struct ReconcileReport {
    pub discovered: usize,
    pub messages: i64,
    pub failures: Vec<String>,
}

pub fn reconcile_all_report<F>(db: &Db, on_session: &F) -> Result<ReconcileReport>
where
    F: Fn(&Session),
{
    let _activity = crate::operations::Operation::start(
        db,
        crate::operations::OperationStatus::sync("all", "", None),
    )?;
    let started = crate::storage::now();
    let before: Vec<_> = db
        .list_ingest_sources()?
        .into_iter()
        .map(|s| (s.id, s.agent.as_str().to_owned(), s.path, s.origin))
        .collect();
    let result = reconcile_all_inner(db, on_session);
    db.tx(|tx| {
        let mut stmt = tx.prepare("SELECT id,agent_tool,path,origin FROM ingest_sources ORDER BY agent_tool,path")?;
        let after = stmt.query_map([], |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?)))?.collect::<std::result::Result<Vec<_>,_>>()?;
        let unavailable: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM ingest_sources s LEFT JOIN sync_checks c ON c.scope='source' AND c.target_id=s.id WHERE c.outcome IS NULL OR c.outcome!='success' OR c.started_at<?1)", [&started], |r|r.get(0))?;
        let outcome = if crate::platform::cancellation::requested() { "cancelled" }
            else if let Ok(report) = &result {
                if report.failures.is_empty() && !unavailable && after==before { "success" } else { "partial" }
            } else { "failed" };
        crate::storage::freshness::record(tx, "all", "", &started, outcome)
    })?;
    result
}

fn reconcile_all_inner<F: Fn(&Session)>(db: &Db, on_session: &F) -> Result<ReconcileReport> {
    let mut total_discovered = 0;
    let mut total_messages = 0;
    let mut failures = Vec::new();
    for source in db.list_ingest_sources()? {
        crate::platform::cancellation::check()?;
        match reconcile_source(db, &source, on_session) {
            Ok((discovered, messages)) => {
                total_discovered += discovered;
                total_messages += messages;
            }
            Err(error) => failures.push(format!("Source {} sync failed: {error}", source.id)),
        }
    }

    // The one piece of workspace work a skipped Session still owes. It runs
    // AFTER the loop so a path first registered by this very pass is already
    // visible to it, and it never observes a path (the identity is stored),
    // so a pass over frozen files stays as cheap as it looks.
    match crate::workspace::session::attach_sessions_to_registered_paths(db) {
        Ok(0) => {}
        Ok(n) => eprintln!("[reconcile] 补绑 {} 个会话到已注册的 workspace 路径", n),
        Err(e) => {
            eprintln!("[reconcile] workspace 补绑失败: {e}");
            failures.push(format!("workspace path attach failed: {e}"));
        }
    }
    Ok(ReconcileReport {
        discovered: total_discovered,
        messages: total_messages,
        failures,
    })
}

/// agent tool lifecycle notifications sync only the reported native root. This is
/// scoped to the reported identity so neighboring histories cannot bind to
/// an owned terminal.
pub fn reconcile_native<F>(
    db: &Db,
    agent: AgentTool,
    native_id: &str,
    source_path: Option<&str>,
    on_session: &F,
) -> Result<(usize, i64)>
where
    F: Fn(&Session),
{
    let _activity = crate::operations::Operation::start(
        db,
        crate::operations::OperationStatus::native(db, agent, native_id)?,
    )?;
    let existing = db.find_session_by_root_native_id(agent, native_id)?;
    let source_path = source_path.or_else(|| existing.as_ref().map(|s| s.source_path.as_str()));
    let adapter = crate::adapters::adapter_for(agent);
    let mut roots = Vec::new();
    if let Some(path) = source_path {
        let path = PathBuf::from(path);
        if agent == AgentTool::Antigravity && path.extension().is_some_and(|e| e == "db") {
            roots.push(path);
        } else if agent == AgentTool::Antigravity {
            // agy reports its exported transcript, but the adapter reads the
            // native conversation DB beside brain/ (the CLI store only).
            if let Some(brain) = path
                .ancestors()
                .find(|p| p.file_name().is_some_and(|n| n == "brain"))
            {
                if let Some(store) = brain.parent() {
                    roots.push(store.join("conversations").join(format!("{native_id}.db")));
                }
            }
        } else if let Some(parent) = path.parent() {
            // JSONL adapters discover within directories; filtering below
            // prevents neighboring histories from entering the database.
            roots.push(parent.to_path_buf());
        }
    }
    // A session switch can report an ID before it knows the new transcript.
    // Discover metadata under registered roots, but
    // only the exact native root below is ever written to NoEnding.
    if roots.is_empty() {
        roots = db
            .list_ingest_sources()?
            .into_iter()
            .filter(|s| s.agent == agent)
            .flat_map(|source| crate::adapters::source_discovery_roots(&source))
            .collect();
    }
    let discovered = if agent == AgentTool::Codex {
        crate::adapters::codex::CodexAdapter::discover_native_batch(
            &roots,
            native_id,
            existing.as_slice(),
        )?
    } else {
        // A known Pi/Claude transcript shares its directory with unrelated
        // histories. Keep discovery fallback for a missing or switched file.
        let target = existing
            .as_ref()
            .filter(|s| {
                matches!(agent, AgentTool::Pi | AgentTool::ClaudeCode)
                    && Some(s.source_path.as_str()) == source_path
            })
            .map(|s| std::path::Path::new(&s.source_path))
            .filter(|p| p.is_file());
        adapter.discover_batch_for_sessions(
            &roots,
            &|path| target.is_some_and(|file| path != file),
            existing.as_slice(),
        )?
    };
    let matching: Vec<_> = discovered
        .members
        .into_iter()
        .filter(|d| d.kind.is_logical_root() && d.source_member_id == native_id)
        .collect();
    if matching.is_empty() {
        if let Some(session) = existing {
            return ingest_session(db, &session).map(|n| (0, n));
        }
    }
    let count = matching.len();
    let resolved = resolve_batch(
        db,
        adapter,
        DiscoveryBatch {
            members: matching,
            prepared: discovered.prepared,
        },
    )?;
    let mut failures = Vec::new();
    let (messages, _) = process_resolved_batch(db, resolved, on_session, false, &mut failures)?;
    if !failures.is_empty() {
        return Err(other(failures.join("; ")));
    }
    Ok((count, messages))
}

/// Ingest one specific ingest source: discover members under that source's own
/// path only, resolve + ingest them.
pub fn reconcile_source<F>(
    db: &Db,
    source: &crate::domain::IngestSource,
    on_session: &F,
) -> Result<(usize, i64)>
where
    F: Fn(&Session),
{
    let _activity = crate::operations::Operation::start(
        db,
        crate::operations::OperationStatus::source(db, &source.id, Some(source.agent))?,
    )?;
    let started = crate::storage::now();
    let result = reconcile_source_inner(db, source, on_session);
    finish_source_check(db, source, &started, result.is_err())?;
    result
}

fn finish_source_check(
    db: &Db,
    source: &crate::domain::IngestSource,
    started: &str,
    failed: bool,
) -> Result<()> {
    let roots = crate::adapters::source_discovery_roots(source);
    let (mut succeeded, mut incomplete) = (false, false);
    {
        let conn = db.read();
        let mut stmt = conn.prepare("SELECT s.source_path,c.outcome FROM sessions s JOIN sync_checks c ON c.scope='session' AND c.target_id=s.id WHERE s.agent_tool=?1 AND c.started_at>=?2")?;
        let rows = stmt.query_map(rusqlite::params![source.agent.as_str(), started], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (path, outcome) = row?;
            if roots
                .iter()
                .any(|root| crate::workspace::is_within(&path, &root.to_string_lossy()))
            {
                if outcome == "success" {
                    succeeded = true;
                } else {
                    incomplete = true;
                }
            }
        }
    }
    let outcome = if crate::platform::cancellation::requested() {
        "cancelled"
    } else if failed {
        if succeeded {
            "partial"
        } else {
            "failed"
        }
    } else if !roots.iter().any(|p| p.exists()) {
        "missing"
    } else if incomplete {
        "partial"
    } else {
        "success"
    };
    db.tx(|tx| {
        let unchanged: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM ingest_sources WHERE id=?1 AND agent_tool=?2 AND path=?3 AND origin=?4)",rusqlite::params![source.id,source.agent.as_str(),source.path,source.origin],|r|r.get(0))?;
        if unchanged { crate::storage::freshness::record(tx, "source", &source.id, started, outcome)?; }
        Ok(())
    })
}

fn reconcile_source_inner<F: Fn(&Session)>(
    db: &Db,
    source: &crate::domain::IngestSource,
    on_session: &F,
) -> Result<(usize, i64)> {
    let checked_at = crate::storage::now();
    let adapter = crate::adapters::adapter_for(source.agent);
    let sessions = db.sessions_for_ingestion(source.agent)?;
    let file_unchanged = unchanged_since_cursor(db, &sessions)?;
    let skipped_paths = std::cell::RefCell::new(BTreeSet::new());
    let unchanged = |path: &std::path::Path| {
        let same = file_unchanged(path);
        if same {
            skipped_paths.borrow_mut().insert(path.to_path_buf());
        }
        same
    };
    let roots = crate::adapters::source_discovery_roots(source);
    let discovered = adapter.discover_batch_for_sessions(&roots, &unchanged, &sessions)?;
    let discovered_count = discovered.members.len();
    let mut total_messages = 0i64;
    let mut failures = Vec::new();
    let resolved = resolve_batch(db, adapter, discovered)?;
    let (messages, processed) =
        process_resolved_batch(db, resolved, on_session, false, &mut failures)?;
    total_messages += messages;
    total_messages += retry_undiscovered_sessions(
        db,
        &sessions,
        &roots,
        &processed,
        &skipped_paths.borrow(),
        false,
        on_session,
        &mut failures,
    )?;
    db.tx(|tx| {
        for session in &sessions {
            if skipped_paths
                .borrow()
                .contains(&PathBuf::from(&session.source_path))
            {
                crate::storage::freshness::record(
                    tx,
                    "session",
                    &session.id,
                    &checked_at,
                    "success",
                )?;
            }
        }
        Ok(())
    })?;
    if !failures.is_empty() {
        return Err(other(format!("部分来源摄入失败：{}", failures.join("; "))));
    }
    Ok((discovered_count, total_messages))
}

/// Re-ingest one source: read every session under its path from the beginning
/// without changing persisted cursors before a successful commit. Unchanged messages keep their ids;
/// a complete snapshot removes retired messages. Failed reads keep the old
/// messages and cursor. Rewriting, truncating or reordering a conversation
/// advances its fact generation through the projection.
///
/// Deliberately passes the all-false "unchanged" predicate: a re-ingest WANTS to
/// re-read every source, cursor match or not.
pub fn reingest_source<F>(
    db: &Db,
    source: &crate::domain::IngestSource,
    on_session: &F,
) -> Result<(usize, i64)>
where
    F: Fn(&Session),
{
    let _activity = crate::operations::Operation::start(
        db,
        crate::operations::OperationStatus::source(db, &source.id, Some(source.agent))?,
    )?;
    let started = crate::storage::now();
    let result = reingest_source_inner(db, source, on_session);
    finish_source_check(db, source, &started, result.is_err())?;
    result
}

fn reingest_source_inner<F: Fn(&Session)>(
    db: &Db,
    source: &crate::domain::IngestSource,
    on_session: &F,
) -> Result<(usize, i64)> {
    let adapter = crate::adapters::adapter_for(source.agent);
    let roots = crate::adapters::source_discovery_roots(source);
    let discovered = adapter.discover_batch(&roots, &|_| false)?;
    let discovered_count = discovered.members.len();
    let mut total_messages = 0i64;
    let mut failures = Vec::new();
    let resolved = resolve_batch(db, adapter, discovered)?;
    let (messages, processed) =
        process_resolved_batch(db, resolved, on_session, true, &mut failures)?;
    total_messages += messages;
    let sessions = db.sessions_for_ingestion(source.agent)?;
    total_messages += retry_undiscovered_sessions(
        db,
        &sessions,
        &roots,
        &processed,
        &BTreeSet::new(),
        true,
        on_session,
        &mut failures,
    )?;
    if !failures.is_empty() {
        return Err(other(format!("部分来源重扫失败：{}", failures.join("; "))));
    }
    Ok((discovered_count, total_messages))
}

/// Refresh one Session's already-registered members incrementally. Used by the
/// Resume-success trigger: only this Session is read, never a full Source scan.
pub fn refresh_session(db: &Db, session_id: &str) -> Result<i64> {
    let _activity = crate::operations::Operation::start(
        db,
        crate::operations::OperationStatus::sync("session", session_id, None),
    )?;
    let Some(session) = db.get_session(session_id)? else {
        return Ok(0);
    };
    // The name can change in a side index while the transcript is unchanged.
    if matches!(session.agent, AgentTool::Codex | AgentTool::Antigravity) {
        return reconcile_native(
            db,
            session.agent,
            &session.root_native_session_id,
            Some(&session.source_path),
            &|_| {},
        )
        .map(|(_, n)| n);
    }
    ingest_session(db, &session)
}
