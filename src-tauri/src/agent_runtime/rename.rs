//! Rename the native session first. Never send terminal input or create a turn.
use super::cli;
use crate::{
    domain::{AgentTool, Session},
    error::{other, Result},
    platform::paths,
    storage::Db,
    terminal::TerminalRegistry,
};
use serde_json::{json, Value};
use std::{
    io::{BufReader, Read},
    path::Path,
    time::Duration,
};

// Serialize user edits with the one-shot name after Codex binds. No DB
// transaction or terminal lock spans the native round trip.
static EDIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn apply(
    db: &Db,
    registry: &TerminalRegistry,
    id: &str,
    title: Option<&str>,
) -> Result<()> {
    let _guard = EDIT.lock().map_err(|_| other("会话命名暂不可用"))?;
    let s = db.get_session(id)?.ok_or_else(|| other("会话不存在"))?;
    let auto = title.is_none();
    let name = match title {
        Some(text) => crate::storage::session_titles::validated(text)?.to_owned(),
        None if s.agent == AgentTool::Codex && !s.is_archived() => {
            db.random_session_name(s.cwd.as_deref())?
        }
        None => return Ok(()),
    };
    match s.agent {
        AgentTool::Codex => {
            if !codex(db, &s, &name, auto)? {
                return Ok(());
            }
        }
        #[cfg(any(target_os = "macos", windows))]
        AgentTool::Pi | AgentTool::ClaudeCode => {
            let _reservation = registry
                .reserve_resume(id)
                .map_err(|_| other("会话正在运行，请在原生工具中改名或关闭后重试"))?;
            crate::launcher::external::require_not_started(id)?;
            if crate::platform::work_presence::Writers::inspect(registry)?.busy(&s) {
                return Err(other(
                    "无法排除原生工具正在写入，请在原生工具中改名或关闭后重试",
                ));
            }
            crate::terminal::rename_idle_transcript(&s, &name)?;
        }
        _ => return Err(other("该运行工具不支持原生改名")),
    }
    db.cache_native_title(&s, &name)?;
    registry.update_session_title(id, &name);
    Ok(())
}

fn codex(db: &Db, s: &Session, name: &str, auto: bool) -> Result<bool> {
    let program = cli::program(db, AgentTool::Codex).ok_or_else(|| other("未找到 Codex CLI"))?;
    let cwd = tempfile::tempdir()?;
    let mut cmd = cli::command(&program, cwd.path());
    cmd.args(["app-server", "--listen", "stdio://", "--log-dir"])
        .arg(cwd.path());
    let path = crate::adapters::adapter_for(s.agent)
        .session_source_path(s)
        .canonicalize()?;
    let root = paths::resolve_agent_data_dir(s.agent)
        .ok_or_else(|| other("未找到 Codex 目录"))?
        .canonicalize()?;
    if !path.starts_with(&root)
        || !crate::terminal::codex_work_source(&path, &s.root_native_session_id)
    {
        return Err(other("无法确认 Codex 原生会话位置"));
    }
    let id = s.root_native_session_id.clone();
    let name = name.to_owned();
    cli::exchange_with(
        &mut cmd,
        Duration::from_secs(8),
        false,
        move |input, output| {
            let mut call = cli::codex_rpc(input, BufReader::new(output).take(4 * 1024 * 1024))?;
            rename_thread(&mut call, &id, &path, &name, auto)
        },
    )
}

fn rename_thread(
    call: &mut impl FnMut(&str, Value) -> Option<Value>,
    id: &str,
    path: &Path,
    name: &str,
    auto: bool,
) -> Option<bool> {
    let read = json!({"threadId":id,"includeTurns":false});
    let before = call("thread/read", read.clone())?;
    let thread = &before["thread"];
    if thread["id"] != id || Path::new(thread["path"].as_str()?).canonicalize().ok()? != path {
        return None;
    }
    // A user rename may have won the race with the initial binding.
    if auto
        && thread["name"]
            .as_str()
            .is_some_and(|n| !n.trim().is_empty() && n != thread["preview"].as_str().unwrap_or(""))
    {
        return Some(false);
    }
    call("thread/name/set", json!({"threadId":id,"name":name}))?;
    let after = call("thread/read", read)?;
    (after["thread"]["id"] == id && after["thread"]["name"] == name).then_some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_confirms_name_and_never_falls_back_to_a_different_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        for (matched, existing, automatic, expected) in [
            (false, "", false, None),
            (true, "手动", true, Some(false)),
            (true, "手动", false, Some(true)),
            (true, "", true, Some(true)),
        ] {
            let mut name = existing.to_owned();
            let mut call = |method: &str, p: Value| {
                assert_eq!(p["threadId"], "a");
                match method {
                    "thread/read" => Some(
                        json!({"thread":{"id":if matched{"a"}else{"b"},"name":name,"path":path}}),
                    ),
                    "thread/name/set" => {
                        name = p["name"].as_str()?.to_owned();
                        Some(json!({}))
                    }
                    _ => panic!("unexpected RPC: {method}"),
                }
            };
            assert_eq!(
                rename_thread(&mut call, "a", &path, "晨光", automatic),
                expected
            );
            assert_eq!(
                name,
                if expected == Some(true) {
                    "晨光"
                } else {
                    existing
                }
            );
        }
    }
}
