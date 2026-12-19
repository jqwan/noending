//! A directory decision never grants file access or changes command approval.
//! Only the local desktop can persist a cross-tool confirmation. Never import
//! decisions from a terminal's writable staging directory.
use super::isolation::FileScope;
use crate::{
    domain::AgentTool,
    error::{other, Result},
    skills::Roots,
    storage::Db,
};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Mutex};

#[cfg(target_os = "macos")]
use super::isolation::macos::native_directory_decision as native;

#[cfg(windows)]
fn native(agent: AgentTool, roots: &Roots, cwd: &Path) -> Result<Decision> {
    Ok(match super::windows_acl::native_trust(agent, roots, cwd)? {
        Some(true) => Decision::Approved,
        Some(false) => Decision::Refused,
        None => Decision::Ask,
    })
}

fn key(cwd: &Path) -> Result<String> {
    let cwd = cwd.canonicalize()?;
    if !cwd.is_dir() || cwd.parent().is_none() {
        return Err(other("无效的工作目录。"));
    }
    #[cfg(target_os = "macos")]
    use std::os::unix::fs::MetadataExt;
    #[cfg(target_os = "macos")]
    let meta = cwd.metadata()?;
    #[cfg(windows)]
    use cap_fs_ext::MetadataExt;
    #[cfg(windows)]
    let meta = cap_std::fs::File::from_std(super::windows_acl::pin(&cwd, true)?).metadata()?;
    let mut hash = Sha256::new();
    hash.update(cwd.as_os_str().as_encoded_bytes());
    hash.update(meta.dev().to_le_bytes());
    hash.update(meta.ino().to_le_bytes());
    Ok(format!("terminal.directory.{:x}", hash.finalize()))
}

static PROMPT: Mutex<()> = Mutex::new(());

pub(super) fn shared(db: &Db, cwd: &Path) -> Result<Option<bool>> {
    Ok(match db.get_setting(&key(cwd)?)?.as_deref() {
        Some("confirmed") => Some(true),
        Some("reset") => Some(false),
        None => None,
        _ => return Err(other("目录确认记录无效。")),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    Ask,
    Approved,
    Refused,
}

fn decision(db: &Db, roots: &Roots, agent: AgentTool, cwd: &Path) -> Result<Decision> {
    let own = native(agent, roots, cwd)?;
    if own == Decision::Refused {
        return Ok(own);
    }
    if let Some(accepted) = shared(db, cwd)? {
        return Ok(if accepted {
            Decision::Approved
        } else {
            Decision::Ask
        });
    }
    if own == Decision::Approved {
        return Ok(own);
    }
    for tool in [
        AgentTool::Codex,
        AgentTool::ClaudeCode,
        AgentTool::Antigravity,
        AgentTool::Pi,
    ] {
        if tool != agent && matches!(native(tool, roots, cwd), Ok(Decision::Approved)) {
            return Ok(Decision::Approved);
        }
    }
    Ok(Decision::Ask)
}

pub(super) fn approved(db: &Db, roots: &Roots, agent: AgentTool, cwd: &Path) -> Result<bool> {
    match decision(db, roots, agent, cwd)? {
        Decision::Approved => Ok(true),
        Decision::Refused => Ok(false),
        Decision::Ask => Err(other(
            "请先在本机 NoEnding 打开此目录的内嵌终端并确认信任。",
        )),
    }
}

pub(crate) fn reset(db: &Db, path_id: &str) -> Result<()> {
    let _lock = PROMPT.try_lock().map_err(|_| other("目录确认暂不可用。"))?;
    let row = db
        .get_workspace_path(path_id)?
        .ok_or_else(|| other("工作目录已变化。"))?;
    db.set_setting(&key(Path::new(&row.canonical_path))?, "reset")
}

pub(crate) fn confirm_desktop(
    app: &tauri::AppHandle,
    db: &Db,
    prepared: &crate::launcher::PreparedLaunch,
) -> Result<()> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let Some(path) = prepared.cwd.as_deref() else {
        return Ok(());
    };
    let home = crate::commands::noending_home(app).ok_or_else(|| other("缺少 NoEnding Home。"))?;
    let scope = FileScope::resolve(
        db,
        &home,
        Path::new(path),
        prepared.session_id.as_deref(),
        true,
    )?;
    let cwd = &scope.cwd;
    let roots = Roots::current()?;
    let _lock = PROMPT.lock().map_err(|_| other("目录确认暂不可用。"))?;
    let id = key(cwd)?;
    if decision(db, &roots, prepared.agent, cwd)? != Decision::Ask {
        return Ok(());
    }
    let message = format!(
        "{}\n\n允许 Codex、Claude Code、Pi 和 Antigravity 在内嵌终端中加载此目录的配置和扩展。各工具明确拒绝的目录仍按原设置处理。",
        cwd.display()
    );
    let accepted = app
        .dialog()
        .message(message)
        .title("信任此工作目录？")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "信任目录".into(),
            "取消".into(),
        ))
        .blocking_show();
    if !accepted {
        return Err(other("已取消启动，未信任工作目录。"));
    }
    if key(cwd)? != id || Path::new(path).canonicalize()? != *cwd {
        return Err(other("工作目录已变化，请重试。"));
    }
    db.set_setting(&id, "confirmed")
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn four_tools_share_exact_decisions_but_never_override_a_refusal() {
        use AgentTool::*;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let roots = Roots {
            codex: home.join(".codex"),
            claude: home.join(".claude"),
            pi: home.join(".pi/agent"),
            dsh: home.join(".dsh"),
            home: home.clone(),
        };
        let cwd = home.join("work");
        let child = cwd.join("nested");
        let agy = home.join(".gemini/antigravity-cli");
        for d in [&roots.codex, &roots.claude, &roots.pi, &agy, &child] {
            fs::create_dir_all(d).unwrap();
        }
        let db = Db::open(&home.join("fixture.sqlite")).unwrap();
        let dir = cwd.to_str().unwrap();
        let native_files = [
            (
                roots.codex.join("config.toml"),
                format!("[projects.'{dir}']\ntrust_level='trusted'"),
            ),
            (
                home.join(".claude.json"),
                json!({"projects":{(dir):{"hasTrustDialogAccepted":true}}}).to_string(),
            ),
            (roots.pi.join("trust.json"), json!({(dir):true}).to_string()),
            (
                agy.join("settings.json"),
                json!({"trustedWorkspaces":[dir]}).to_string(),
            ),
        ];
        let tools = [Codex, ClaudeCode, Pi, Antigravity];
        for (file, text) in &native_files {
            fs::write(file, text).unwrap();
            for tool in tools {
                assert_eq!(
                    decision(&db, &roots, tool, &cwd).unwrap(),
                    Decision::Approved
                );
                assert_eq!(decision(&db, &roots, tool, &child).unwrap(), Decision::Ask);
            }
            assert_eq!(fs::read_to_string(file).unwrap(), *text);
            fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
            for tool in tools {
                assert!(approved(&db, &roots, tool, &cwd).is_err());
            }
            fs::remove_file(file).unwrap();
            for tool in tools {
                assert!(approved(&db, &roots, tool, &cwd).is_err());
            }
        }
        // A home entry is common even for users who only trusted a project.
        // It must neither veto a child nor approve any other directory.
        let claude = home.join(".claude.json");
        let saved = json!({"projects":{
            (home.to_str().unwrap()):{"hasTrustDialogAccepted":false},
            (child.to_str().unwrap()):{"hasTrustDialogAccepted":false}
        }})
        .to_string();
        fs::write(&claude, &saved).unwrap();
        assert_eq!(
            decision(&db, &roots, ClaudeCode, &cwd).unwrap(),
            Decision::Ask
        );
        fs::write(&native_files[0].0, &native_files[0].1).unwrap();
        assert!(approved(&db, &roots, ClaudeCode, &cwd).unwrap());
        fs::remove_file(&native_files[0].0).unwrap();
        let k = key(&cwd).unwrap();
        db.set_setting(&k, "confirmed").unwrap();
        assert!(approved(&db, &roots, ClaudeCode, &cwd).unwrap());
        assert!(!approved(&db, &roots, ClaudeCode, &child).unwrap());
        assert_eq!(fs::read_to_string(&claude).unwrap(), saved);
        fs::remove_file(claude).unwrap();
        for tool in tools {
            assert!(approved(&db, &roots, tool, &cwd).unwrap());
        }
        for (tool, path, text) in [
            (
                Codex,
                roots.codex.join("config.toml"),
                format!("[projects.'{dir}']\ntrust_level='untrusted'"),
            ),
            (
                ClaudeCode,
                home.join(".claude.json"),
                json!({"projects":{(dir):{"hasTrustDialogAccepted":false}}}).to_string(),
            ),
            (
                Pi,
                roots.pi.join("trust.json"),
                json!({(dir):false}).to_string(),
            ),
        ] {
            fs::write(&path, text).unwrap();
            assert!(!approved(&db, &roots, tool, &cwd).unwrap());
            assert!(approved(&db, &roots, Antigravity, &cwd).unwrap());
            fs::remove_file(path).unwrap();
        }
        fs::write(&native_files[3].0, "not-json").unwrap();
        assert!(approved(&db, &roots, Antigravity, &cwd).is_err());
        fs::remove_file(&native_files[3].0).unwrap();
        db.set_setting(&k, "reset").unwrap();
        for tool in tools {
            assert!(approved(&db, &roots, tool, &cwd).is_err());
        }
        db.set_setting(&k, "confirmed").unwrap();
        fs::rename(&cwd, home.join("moved")).unwrap();
        fs::create_dir(&cwd).unwrap();
        assert_eq!(shared(&db, &cwd).unwrap(), None);
    }
}
