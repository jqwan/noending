//! Fresh, advisory terminal-resume checks. No prepared launch or process is created.

use std::collections::HashMap;

use serde::Serialize;

use crate::domain::{Session, SourceAvailability};
use crate::error::{other, Result};
use crate::storage::Db;

/// Older sessions may have a working directory before the registry has attached it.
pub(crate) fn system_session(
    db: &Db,
    home: &crate::workspace::home::NoEndingHome,
    session: &Session,
) -> Result<bool> {
    if session.project_id.as_deref() == Some(crate::workspace::project::SYSTEM_PROJECT_ID) {
        return Ok(true);
    }
    match session.cwd.as_deref().filter(|cwd| !cwd.trim().is_empty()) {
        Some(cwd) => crate::workspace::system_project::owns_path(db, home, cwd),
        None => Ok(false),
    }
}

/// Shared by the real resume preparation and the UI's availability projection.
pub(crate) fn validate_resume_session(session: &Session) -> Result<()> {
    if session.is_archived() {
        return Err(other("已归档的会话不能继续，请先取消归档"));
    }
    match crate::lifecycle::root_source_status(session)? {
        Some(SourceAvailability::Present) => {}
        Some(SourceAvailability::Missing) => return Err(other("源会话已不存在，无法继续该会话")),
        _ => {
            return Err(other(
                "无法确认源会话当前可用（可能无权限或源不可读），已拒绝继续",
            ))
        }
    }
    Ok(())
}

#[derive(Clone, Serialize)]
pub struct TerminalResumeState {
    pub available: bool,
    pub reason: Option<String>,
}

/// Resolve each agent tool installation at most once per batch, including failed lookups.
/// This checks prerequisites only: credentials, networking and process startup can
/// still fail later. Launch always revalidates current state.
pub fn terminal_resume_states(
    db: &Db,
    ids: &[String],
) -> Result<HashMap<String, TerminalResumeState>> {
    let mut installations: HashMap<&str, std::result::Result<(), String>> = HashMap::new();
    let mut states = HashMap::new();
    for id in ids {
        if states.contains_key(id) {
            continue;
        }
        let check = (|| -> Result<()> {
            let session = db.get_session(id)?.ok_or_else(|| other("会话不存在"))?;
            let adapter = crate::adapters::adapter_for(session.agent);
            if !adapter.has_terminal_cli()
                || !matches!(
                    adapter.continue_route(&session),
                    crate::adapters::ResumeRoute::Terminal
                )
            {
                return Err(other("该会话格式不支持在终端中继续"));
            }
            validate_resume_session(&session)?;
            super::resolve_resume_cwd(&session)?;
            let install = installations
                .entry(session.agent.as_str())
                .or_insert_with(|| {
                    super::resolve_install(db, session.agent)
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                });
            install.as_ref().map_err(|reason| other(reason.clone()))?;
            crate::agent_runtime::runtime_overrides_for_launch(db, session.agent)?;
            Ok(())
        })();
        states.insert(
            id.clone(),
            TerminalResumeState {
                available: check.is_ok(),
                reason: check.err().map(|e| e.to_string()),
            },
        );
    }
    Ok(states)
}

#[cfg(test)]
mod system_session_tests {
    use super::*;

    #[test]
    fn background_launch_rechecks_cwd_before_or_after_project_registration() {
        let root = std::env::temp_dir().join(format!("ne-background-{}", uuid::Uuid::new_v4()));
        let home =
            crate::workspace::home::NoEndingHome::new(root.join("home").to_str().unwrap(), None)
                .unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES ('old','codex','native','jsonl','/old')", []).unwrap();
        let mut session = db.get_session("old").unwrap().unwrap();
        session.cwd = Some(home.data_dir.to_string_lossy().into_owned());
        assert!(system_session(&db, &home, &session).unwrap());
        session.cwd = Some(root.to_string_lossy().into_owned());
        assert!(!system_session(&db, &home, &session).unwrap());
        session.project_id = Some(crate::workspace::project::SYSTEM_PROJECT_ID.into());
        assert!(system_session(&db, &home, &session).unwrap());
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
