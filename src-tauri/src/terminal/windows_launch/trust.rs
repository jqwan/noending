//! A grant belongs to one physical cwd. Use only saved, positive native
//! decisions. A parent, a launch, and an existing session are not grants.
use super::super::windows_native::same_path;
use super::{other, pin, AgentTool, Result};
use crate::{
    adapters::AgentToolCommand,
    skills::Roots,
    workspace::{is_within, normalize_path},
};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

pub(super) fn config(path: &Path) -> Option<Value> {
    let file = match pin(path, false) {
        Ok(f) => f,
        Err(_)
            if path
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Some(json!({}))
        }
        _ => return None,
    };
    if file.metadata().ok()?.len() > 8 * 1024 * 1024 {
        return None;
    }
    let mut bytes = String::new();
    file.take(8 * 1024 * 1024 + 1)
        .read_to_string(&mut bytes)
        .ok()?;
    let doc: Value = if path.extension()?.to_str()? == "toml" {
        toml_edit::de::from_str(&bytes).ok()?
    } else {
        serde_json::from_str(&bytes).ok()?
    };
    doc.is_object().then_some(doc)
}

fn prefs(roots: &Roots) -> std::path::PathBuf {
    roots.claude.join(".claude.json")
}

pub(in crate::terminal) fn native_trust(
    agent: AgentTool,
    roots: &Roots,
    cwd: &Path,
) -> Result<Option<bool>> {
    read_decision(roots, cwd, agent).ok_or_else(|| other("无法核对运行工具的目录信任配置。"))
}

fn read_decision(roots: &Roots, cwd: &Path, target: AgentTool) -> Option<Option<bool>> {
    use AgentTool::*;
    let current = cwd.to_str()?;
    if !cwd.is_absolute() || cwd.parent().is_none() {
        return None;
    }
    let mut grant = false;
    let born = cwd.metadata().ok()?.created().ok()?;
    let exact = |raw: &str, path: &Path| {
        // Do not follow config-supplied paths. No sibling, inherited or stale
        // pre-replacement approval becomes a cross-tool grant.
        raw.trim() == raw
            && !raw.split(['/', '\\']).any(|p| matches!(p, "." | ".."))
            && normalize_path(raw) == normalize_path(current)
            && path
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|updated| updated >= born)
    };
    for (tool, path) in [
        (Pi, roots.pi.join("trust.json")),
        (ClaudeCode, prefs(roots)),
        (ClaudeCode, roots.home.join(".claude.json")),
        (Codex, roots.codex.join("config.toml")),
        (
            Antigravity,
            roots.home.join(".gemini/antigravity-cli/settings.json"),
        ),
    ] {
        if tool != target {
            continue;
        }
        let doc = config(&path)?;
        if tool == Antigravity {
            if let Some(list) = doc.get("trustedWorkspaces").filter(|v| !v.is_null()) {
                for raw in list.as_array()? {
                    if exact(raw.as_str()?, &path) {
                        grant = true;
                    }
                }
            }
            continue;
        }
        let entries = if tool == Pi {
            &doc
        } else if let Some(p) = doc.get("projects") {
            p
        } else {
            continue;
        };
        for (raw, val) in entries.as_object()? {
            if !is_within(current, raw) {
                continue;
            }
            // Claude dialog state is local to the named project, even
            // when its home entry is false. Other tools retain their rules.
            if tool == ClaudeCode && !same_path(cwd, Path::new(raw)) {
                continue;
            }
            let decision = match tool {
                Pi if val.is_null() => continue,
                Pi => val.as_bool()?,
                ClaudeCode => match val.get("hasTrustDialogAccepted") {
                    None => continue,
                    Some(v) => v.as_bool()?,
                },
                Codex => match val.get("trust_level").and_then(Value::as_str) {
                    Some("trusted") => true,
                    Some("untrusted") => false,
                    None if val.get("trust_level").is_none() => continue,
                    _ => return None,
                },
                _ => unreachable!(),
            };
            if !decision {
                return Some(Some(false));
            }
            if exact(raw, &path) {
                grant = true;
            }
        }
    }
    if target == Pi && !grant {
        let settings = config(&roots.pi.join("settings.json"))?;
        if settings["defaultProjectTrust"] == "never" {
            return Some(Some(false));
        }
    }
    Some(grant.then_some(true))
}

// Keep per-launch files alive for the same lifetime as the Windows binding.
pub(super) struct Projection {
    _cwd: fs::File,
    pub(super) temp: Option<tempfile::TempDir>,
}

impl Projection {
    pub(super) fn apply(
        db: &crate::storage::Db,
        roots: &Roots,
        cwd: &Path,
        agent: AgentTool,
        cmd: &mut AgentToolCommand,
        env: &mut [(String, String)],
    ) -> Result<Option<Self>> {
        use AgentTool::*;
        // Keep the checked directory pinned across the decision and launch.
        let handle = pin(cwd, true)?;
        let requested = cmd
            .cwd
            .as_ref()
            .ok_or_else(|| other("缺少终端工作目录。"))?;
        if requested.canonicalize()? != cwd || cwd.canonicalize()? != cwd {
            return Err(other("目录已改变，请重新打开终端。"));
        }
        if !super::super::directory_confirmation::approved(db, roots, agent, cwd)? {
            if agent == Pi {
                cmd.args.insert(0, "--no-approve".into());
                return Ok(None);
            }
            return Err(crate::error::AppError::DirectoryRefused);
        }
        let status = (agent == Antigravity)
            .then(|| {
                let saved = config(&roots.home.join(".gemini/antigravity-cli/settings.json"))?;
                super::super::identity::antigravity::status_line(
                    &crate::cli::executable().ok()?,
                    &saved,
                )
            })
            .flatten();
        let trusted = native_trust(agent, roots, cwd)?;
        match trusted {
            Some(true) if status.is_none() => return Ok(None),
            Some(true) => {}
            Some(false) => return Err(crate::error::AppError::DirectoryRefused),
            None => {}
        }
        let dir = cwd
            .to_str()
            .and_then(normalize_path)
            .ok_or_else(|| other("工作目录编码无效。"))?;
        let mut projection = Self {
            _cwd: handle,
            temp: None,
        };
        let flags = match agent {
            Pi => vec!["--approve".into()],
            Codex => {
                if dir.contains(['\'', '\r', '\n']) {
                    return Ok(None);
                }
                vec![
                    "-c".into(),
                    format!("projects={{'{dir}'={{trust_level='trusted'}}}}"),
                ]
            }
            Antigravity => {
                // Windows PowerShell does not preserve inline JSON quotes.
                let temp = tempfile::tempdir()?;
                let path = temp.path().join("settings.json");
                let mut settings = json!({});
                if trusted.is_none() {
                    settings["trustedWorkspaces"] = json!([dir]);
                }
                if let Some(status) = status {
                    settings["statusLine"] = status;
                }
                fs::write(&path, serde_json::to_vec(&settings)?)?;
                projection.temp = Some(temp);
                vec!["--settings".into(), path.to_string_lossy().into_owned()]
            }
            ClaudeCode => {
                let Some((_, root)) = env.iter_mut().find(|(k, _)| k == "CLAUDE_CONFIG_DIR") else {
                    return Ok(None);
                };
                if !same_path(Path::new(root), &roots.claude) {
                    return Ok(None);
                }
                let Some(temp) = claude(roots, &dir)? else {
                    return Ok(None);
                };
                *root = temp
                    .path()
                    .to_str()
                    .ok_or_else(|| other("Claude 临时路径编码无效"))?
                    .into();
                projection.temp = Some(temp);
                vec![]
            }
            _ => return Ok(None),
        };
        cmd.args.splice(0..0, flags);
        Ok(Some(projection))
    }

    pub(super) fn transcript(&self, source: &Path, root: &Path) -> Option<std::path::PathBuf> {
        let alias = self.temp.as_ref()?.path().join("projects");
        let relative = source.strip_prefix(alias).ok()?;
        Some(root.join("projects").join(relative))
    }
}

// Claude reads project trust from its preferences, not --settings. Keep
// preferences private to this launch and transcripts in the original store.
fn claude(roots: &Roots, dir: &str) -> Result<Option<tempfile::TempDir>> {
    let root = &roots.claude;
    let mut path = prefs(roots);
    if !path.try_exists()? && root == &roots.home.join(".claude") {
        path = roots.home.join(".claude.json")
    }
    let Some(mut doc) = config(&path) else {
        return Ok(None);
    };
    let projects = doc
        .as_object_mut()
        .ok_or_else(|| other("Claude 配置格式无效。"))?
        .entry("projects")
        .or_insert_with(|| json!({}));
    let Some(projects) = projects.as_object_mut() else {
        return Ok(None);
    };
    let entry = projects
        .entry(dir.replace('\\', "/"))
        .or_insert_with(|| json!({}));
    let Some(entry) = entry.as_object_mut() else {
        return Ok(None);
    };
    if entry.contains_key("hasTrustDialogAccepted") {
        return Ok(None);
    }
    entry.insert("hasTrustDialogAccepted".into(), Value::Bool(true));
    let temp = tempfile::Builder::new().prefix(".ne-").tempdir_in(root)?;
    let base = temp.path();
    fs::write(base.join(".claude.json"), serde_json::to_vec(&doc)?)?;
    fs::create_dir_all(root.join("projects"))?;
    for name in [
        "projects",
        "skills",
        "commands",
        "agents",
        "plugins",
        "rules",
        "hooks",
        "plans",
        "todos",
        "tasks",
        "file-history",
        "session-env",
    ] {
        let src = root.join(name);
        if src.is_dir() {
            junction::create(&src, base.join(name))?
        }
    }
    // Do not copy login material. Use links only within this tool's own
    // profile, never in a shared temporary directory.
    for name in [".credentials.json", "settings.json", "settings.local.json"] {
        let src = root.join(name);
        if src.is_file() {
            fs::hard_link(src, base.join(name))?
        }
    }
    // Guide edits publish by replacing a file. A hard link would leave the
    // editor seeing multiple links for the duration of an embedded session.
    for name in ["CLAUDE.md", "CLAUDE.local.md"] {
        let src = root.join(name);
        if src.symlink_metadata().is_ok_and(|m| m.is_file()) {
            fs::copy(src, base.join(name))?;
        }
    }
    Ok(Some(temp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentTool::*;
    // Match a native tool's long path even when TEMP uses an 8.3 profile alias.
    fn physical_tempdir() -> tempfile::TempDir {
        let parent = std::env::temp_dir().canonicalize().unwrap();
        tempfile::tempdir_in(crate::platform::paths::normalize_external_path(&parent)).unwrap()
    }

    fn roots(home: &Path) -> Roots {
        let r = Roots {
            home: home.into(),
            claude: home.join(".claude"),
            codex: home.join(".codex"),
            pi: home.join(".pi/agent"),
            dsh: home.join(".dsh"),
        };
        for d in [
            &r.claude,
            &r.codex,
            &r.pi,
            &home.join(".gemini/antigravity-cli"),
        ] {
            fs::create_dir_all(d).unwrap();
        }
        r
    }

    fn command(cwd: &Path) -> AgentToolCommand {
        AgentToolCommand {
            program: "fixture".into(),
            args: vec!["--".into(), "prompt".into()],
            cwd: Some(cwd.into()),
        }
    }

    // The shared directory_confirmation tests cover the source/target matrix.
    // Here we check what actually reaches the Windows command line.
    #[test]
    fn shared_trust_preserves_the_prompt_and_applies_tool_specific_flags() {
        let t = physical_tempdir();
        let r = roots(t.path());
        let db = crate::storage::Db::open(&r.home.join("test.sqlite")).unwrap();
        let cwd = t.path().join("项目 with spaces");
        fs::create_dir(&cwd).unwrap();
        let dir = normalize_path(cwd.to_str().unwrap()).unwrap();
        let selected = cwd.canonicalize().unwrap();
        fs::write(
            prefs(&r),
            json!({"projects":{(dir.replace('\\', "/")):{
                "hasTrustDialogAccepted":true
            }}})
            .to_string(),
        )
        .unwrap();

        for target in [Codex, Pi, Antigravity] {
            let mut cmd = command(&cwd);
            let projection =
                Projection::apply(&db, &r, &selected, target, &mut cmd, &mut []).unwrap();
            assert!(projection.is_some());
            assert!(cmd.args.ends_with(&["--".into(), "prompt".into()]));
            match target {
                Pi => assert_eq!(cmd.args[0], "--approve"),
                Codex => {
                    assert_eq!(cmd.args[0], "-c");
                    let config: Value = toml_edit::de::from_str(&cmd.args[1]).unwrap();
                    assert_eq!(config["projects"][&dir]["trust_level"], "trusted");
                }
                Antigravity => {
                    assert_eq!(cmd.args[0], "--settings");
                    assert_eq!(
                        config(Path::new(&cmd.args[1])).unwrap()["trustedWorkspaces"],
                        json!([dir])
                    );
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn claude_keeps_preferences_private_and_history_native() {
        let t = physical_tempdir();
        let r = roots(t.path());
        let db = crate::storage::Db::open(&r.home.join("test.sqlite")).unwrap();
        let cwd = t.path().join("项目 with spaces");
        fs::create_dir(&cwd).unwrap();
        fs::write(
            r.pi.join("trust.json"),
            json!({(cwd.to_str().unwrap()):true}).to_string(),
        )
        .unwrap();
        fs::write(r.claude.join("CLAUDE.md"), "my global instructions").unwrap();
        fs::write(r.claude.join("settings.json"), "{}").unwrap();
        let mut cmd = command(&cwd);
        let mut env = [(
            "CLAUDE_CONFIG_DIR".into(),
            r.claude.to_string_lossy().into_owned(),
        )];
        let projection = Projection::apply(
            &db,
            &r,
            &cwd.canonicalize().unwrap(),
            ClaudeCode,
            &mut cmd,
            &mut env,
        )
        .unwrap()
        .unwrap();
        let shadow = Path::new(&env[0].1);
        let key = cwd.to_str().unwrap().replace('\\', "/");
        assert_eq!(
            config(&shadow.join(".claude.json")).unwrap()["projects"][key]
                ["hasTrustDialogAccepted"],
            true
        );
        assert_eq!(cmd.args, ["--", "prompt"]);
        assert_eq!(
            fs::read_to_string(shadow.join("settings.json")).unwrap(),
            "{}"
        );
        let guide = shadow.join("CLAUDE.md");
        assert_eq!(
            fs::read_to_string(&guide).unwrap(),
            "my global instructions"
        );
        fs::write(&guide, "session-only change").unwrap();
        assert_eq!(
            fs::read_to_string(r.claude.join("CLAUDE.md")).unwrap(),
            "my global instructions"
        );
        let page = shadow.join("projects/page");
        fs::write(&page, "fixture").unwrap();
        let native = projection.transcript(&page, &r.claude).unwrap();
        drop(projection);
        assert_eq!(fs::read_to_string(native).unwrap(), "fixture");
        assert!(!prefs(&r).exists());
    }

    #[test]
    fn pi_defaults_can_refuse_but_cannot_grant_directory_trust() {
        let t = physical_tempdir();
        let r = roots(t.path());
        let cwd = t.path().join("fixture");
        fs::create_dir(&cwd).unwrap();
        let db = crate::storage::Db::open(&r.home.join("test.sqlite")).unwrap();
        let selected = cwd.canonicalize().unwrap();
        let settings = r.pi.join("settings.json");
        fs::write(&settings, r#"{"defaultProjectTrust":"always"}"#).unwrap();
        assert_eq!(native_trust(Pi, &r, &cwd).unwrap(), None);
        fs::write(settings, r#"{"defaultProjectTrust":"never"}"#).unwrap();
        let mut cmd = command(&cwd);
        assert!(Projection::apply(&db, &r, &selected, Pi, &mut cmd, &mut [])
            .unwrap()
            .is_none());
        assert_eq!(cmd.args, ["--no-approve", "--", "prompt"]);

        fs::write(
            r.pi.join("trust.json"),
            json!({(cwd.to_str().unwrap()):true}).to_string(),
        )
        .unwrap();
        let mut cmd = command(&cwd);
        assert!(Projection::apply(&db, &r, &selected, Pi, &mut cmd, &mut [])
            .unwrap()
            .is_none());
        assert_eq!(cmd.args, ["--", "prompt"]);
    }

    #[test]
    fn refusal_or_broken_preferences_prevent_override() {
        let t = physical_tempdir();
        let r = roots(t.path());
        let dir = t.path().join("target");
        fs::create_dir(&dir).unwrap();
        for (tool, file, v) in [
            (
                Pi,
                r.pi.join("trust.json"),
                json!({(dir.to_str().unwrap()):false}).to_string(),
            ),
            (
                Codex,
                r.codex.join("config.toml"),
                format!("[projects.'{}']\ntrust_level='untrusted'", dir.display()),
            ),
            (
                ClaudeCode,
                prefs(&r),
                json!({"projects":{(dir.to_str().unwrap()):{"hasTrustDialogAccepted":false}}})
                    .to_string(),
            ),
        ] {
            assert_eq!(native_trust(tool, &r, &dir).unwrap(), None);
            fs::write(&file, v).unwrap();
            assert_eq!(native_trust(tool, &r, &dir).unwrap(), Some(false));
            fs::write(&file, "{").unwrap();
            assert!(native_trust(tool, &r, &dir).is_err());
            fs::remove_file(file).unwrap();
        }
    }
}
