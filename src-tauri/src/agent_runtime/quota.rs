//! Read-only native usage snapshots. No profile, token or conversation access.
mod cli;

use crate::{
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// One bounded pass for the scheduler's ordered Pi choices. Unknown never
/// excludes a candidate; only a conclusive missing-credentials result does.
pub(crate) fn pi_readiness(db: &Db, choices: &[super::AgentRuntimeOverrides]) -> Vec<Option<bool>> {
    fn safe_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 160
            && !id.starts_with('-')
            && !id.chars().any(char::is_whitespace)
            && !id.chars().any(char::is_control)
    }
    let mut results = vec![None; choices.len()];
    if choices.is_empty()
        || !super::store::launch_enabled(db, AgentTool::Pi).unwrap_or(false)
        || !crate::packages::official::enabled(db, AgentTool::Pi)
    {
        return results;
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    let remaining = || deadline.saturating_duration_since(Instant::now()).as_secs();
    let default = if choices
        .iter()
        .any(|r| r.model.as_deref().is_none_or(|m| m.trim().is_empty()))
    {
        cli::pi_default_model(db, Duration::from_secs(remaining().min(8)))
    } else {
        None
    };
    if remaining() == 0 {
        return results;
    }
    let Some((catalog, code)) = cli::pi_probe(db, &["--list-models"], remaining().min(8)) else {
        return results;
    };
    if code != 0 {
        return results;
    }
    // Older CLIs can interpret unrecognised subcommands as prompts.
    if remaining() == 0
        || !cli::pi_probe(db, &["auth", "--help"], remaining().min(4)).is_some_and(
            |(help, code)| {
                code == 0 && help.contains("auth check") && help.contains("--no-refresh")
            },
        )
    {
        return results;
    }
    let catalog = super::discovery::pi::parse(&catalog);
    let mut checked = HashMap::new();
    for (choice, result) in choices.iter().zip(&mut results) {
        let runtime = choice.normalized();
        let model = runtime
            .model
            .as_deref()
            .or(default.as_ref().map(|(_, model)| model.as_str()));
        let provider = runtime.provider.as_deref().or_else(|| {
            if runtime.model.is_none() {
                default.as_ref().map(|(provider, _)| provider.as_str())
            } else {
                None
            }
        });
        let Some(model) = model.filter(|m| safe_id(m)) else {
            continue;
        };
        if provider.is_some_and(|p| !safe_id(p)) {
            continue;
        }
        let Some(provider) = pi_catalog_provider(&catalog, provider, model).filter(|p| safe_id(p))
        else {
            continue;
        };
        let key = (provider.clone(), model.to_owned());
        if let Some(ready) = checked.get(&key) {
            *result = *ready;
            continue;
        }
        let seconds = remaining();
        if seconds == 0 {
            break;
        }
        let ready = cli::pi_probe(
            db,
            &[
                "auth",
                "check",
                "--provider",
                &provider,
                "--model",
                model,
                "--no-refresh",
                "--json",
            ],
            seconds.min(8),
        )
        .and_then(|(auth, code)| pi_auth_result(&auth, code, &provider, model));
        checked.insert(key, ready);
        *result = ready;
    }
    results
}

fn pi_catalog_provider(
    catalog: &[super::ModelOption],
    requested: Option<&str>,
    model: &str,
) -> Option<String> {
    let mut matches = catalog
        .iter()
        .filter(|m| m.id == model)
        .filter_map(|m| m.provider.as_deref())
        .filter(|p| requested.is_none_or(|r| r == *p));
    let provider = matches.next()?;
    matches.all(|p| p == provider).then(|| provider.into())
}

fn pi_auth_result(raw: &str, code: i32, provider: &str, model: &str) -> Option<bool> {
    let value: Value = serde_json::from_str(raw).ok()?;
    if value.get("provider")?.as_str()? != provider
        || value
            .get("model")
            .is_some_and(|v| v.as_str() != Some(model))
        || value.get("credentials").is_some()
    {
        return None;
    }
    match (code, value.get("status")?.as_str()?) {
        (0, "ready") => Some(true),
        (1, "not_ready") if value.get("reason")?.as_str()? == "credentials_not_configured" => {
            Some(false)
        }
        _ => None,
    }
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub(crate) struct Quota {
    pub(crate) group: String,
    pub(crate) window: String,
    pub(crate) remaining_percent: Option<f64>,
    pub(crate) remaining_count: Option<u64>,
    pub(crate) reset_at: Option<i64>,
    pub(crate) model: Option<String>,
    pub(crate) allowed: Option<bool>,
}

pub(crate) fn read(db: &Db, agent: AgentTool) -> Result<Vec<Quota>> {
    if !matches!(agent, AgentTool::Codex | AgentTool::Antigravity)
        || !super::store::launch_enabled(db, agent)?
        || !crate::packages::official::enabled(db, agent)
    {
        return Ok(Vec::new());
    }
    let result = cli::probe(db, agent)?;
    if agent == AgentTool::Codex {
        codex(&result)
    } else {
        agy(&result)
    }
}

fn label(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 160 && !s.chars().any(char::is_control))
}

fn model_id(value: &Value) -> Option<String> {
    label(value)
        .filter(|s| !s.chars().any(char::is_whitespace))
        .map(str::to_owned)
}

fn timestamp(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(value.as_str()?)
                .ok()
                .map(|at| at.timestamp())
        })
        .filter(|at| (1..=253_402_300_799).contains(at))
}

fn duration(minutes: Option<u64>, fallback: &str) -> String {
    match minutes {
        Some(n) if n > 0 && n % 1440 == 0 => format!("{} 天", n / 1440),
        Some(n) if n > 0 && n % 60 == 0 => format!("{} 小时", n / 60),
        Some(n) if n > 0 => format!("{n} 分钟"),
        _ => fallback.to_owned(),
    }
}

fn codex(result: &Value) -> Result<Vec<Quota>> {
    let mut rows = Vec::new();
    // The compatibility snapshot mirrors the default bucket. Do not count
    // it twice, or transfer the ordinary permission to a different bucket.
    let default = &result["rateLimits"];
    let default_id = label(&default["limitId"]).unwrap_or("codex");
    let buckets = result["rateLimitsByLimitId"].as_object();
    let ordinary = result["ordinaryUsageAllowed"].as_bool();
    let mut append = |id: &str, snapshot: &Value| {
        let group =
            label(&snapshot["limitName"]).unwrap_or(if id == "codex" { "Codex" } else { id });
        // The ordinary account signal does not authorize a model alias.
        let base = Quota {
            group: group.to_owned(),
            model: if id == "codex" {
                None
            } else {
                model_id(&snapshot["normalModelSlug"])
            },
            ..Default::default()
        };
        let allowed = if id == "codex" { ordinary } else { None };
        let start = rows.len();
        for (kind, fallback) in [("primary", "主要窗口"), ("secondary", "次要窗口")] {
            let window = &snapshot[kind];
            let Some(used) = window["usedPercent"].as_f64().filter(|n| *n >= 0.0) else {
                continue;
            };
            rows.push(Quota {
                window: duration(window["windowDurationMins"].as_u64(), fallback),
                remaining_percent: Some((100.0 - used).max(0.0)),
                reset_at: timestamp(&window["resetsAt"]),
                allowed,
                ..base.clone()
            });
        }
        if start == rows.len() && allowed.is_some() {
            rows.push(Quota {
                window: "常规用量".into(),
                allowed,
                ..base.clone()
            });
        }
        let spend = &snapshot["individualLimit"];
        if let Some(percent) = spend["remainingPercent"]
            .as_f64()
            .filter(|n| (0.0..=100.0).contains(n) && spend["limit"] != "unlimited")
        {
            rows.push(Quota {
                window: "个人限额".into(),
                remaining_percent: Some(percent),
                reset_at: timestamp(&spend["resetsAt"]),
                ..base
            });
        }
    };
    if !default.is_object() && buckets.is_none() {
        return Err(other("Codex 未返回额度信息"));
    }
    if default.is_object() && !buckets.is_some_and(|m| m.contains_key(default_id)) {
        append(default_id, default);
    }
    if let Some(buckets) = buckets {
        for (id, snapshot) in buckets {
            if !id.is_empty()
                && id.len() <= 160
                && !id.chars().any(char::is_control)
                && snapshot.is_object()
            {
                append(id, snapshot);
            }
        }
    }
    if let Some(count) = result["rateLimitResetCredits"]["availableCount"].as_u64() {
        rows.push(Quota {
            group: "Codex".into(),
            window: "额度重置次数".into(),
            remaining_count: Some(count),
            ..Default::default()
        });
    }
    Ok(rows)
}

fn agy(result: &Value) -> Result<Vec<Quota>> {
    let command = &result["command"];
    let groups = command["data"]["groups"]
        .as_array()
        .filter(|_| command["name"] == "usage" && result.get("num_turns").is_none_or(|n| n == 0))
        .ok_or_else(|| other("AGY 未返回额度信息"))?;
    let mut rows = Vec::new();
    for group in groups {
        let Some(buckets) = group["buckets"].as_array() else {
            continue;
        };
        for bucket in buckets {
            let remaining_percent = bucket["remaining_fraction"]
                .as_f64()
                .filter(|n| (0.0..=1.0).contains(n))
                .map(|n| n * 100.0);
            let remaining_count = bucket["remaining_count"].as_u64();
            let allowed = bucket["allowed"].as_bool();
            if remaining_percent.is_none() && remaining_count.is_none() && allowed.is_none() {
                continue;
            }
            let window = match label(&bucket["window"]) {
                Some("daily") => "每日",
                Some("weekly") => "每周",
                Some("monthly") => "每月",
                other => other.unwrap_or("用量"),
            };
            let name = match (label(&group["name"]), label(&bucket["name"])) {
                (Some(g), Some(b)) if g != b => format!("{g} · {b}"),
                (group, bucket) => bucket.or(group).unwrap_or("AGY").to_owned(),
            };
            rows.push(Quota {
                group: name,
                window: window.to_owned(),
                remaining_percent,
                remaining_count,
                reset_at: timestamp(&bucket["reset_time"]),
                // A bucket ID groups multiple models and is not a model ID.
                model: model_id(&bucket["model_id"]),
                allowed,
            });
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pi_readiness_requires_an_exact_catalog_pair_and_explicit_auth_result() {
        let catalog = "provider model context max-out thinking images\nopenai gpt-x 100K 10K yes no\nother gpt-x 100K 10K yes no\nlocal qwen/y 100K 10K no no\n";
        let catalog = super::super::discovery::pi::parse(catalog);
        assert_eq!(
            pi_catalog_provider(&catalog, Some("openai"), "gpt-x"),
            Some("openai".into())
        );
        assert_eq!(pi_catalog_provider(&catalog, None, "gpt-x"), None);
        assert_eq!(pi_catalog_provider(&catalog, Some("openai"), "gpt"), None);
        assert_eq!(
            pi_catalog_provider(&catalog, None, "qwen/y"),
            Some("local".into())
        );
        for (code, response, expected) in [
            (0, json!({"status":"ready","provider":"openai"}), Some(true)),
            (
                1,
                json!({"status":"not_ready","provider":"openai","reason":"credentials_not_configured"}),
                Some(false),
            ),
            (
                1,
                json!({"status":"not_ready","provider":"openai","reason":"credential_expired"}),
                None,
            ),
            (2, json!({"status":"invalid","provider":"openai"}), None),
            (0, json!({"status":"ready","provider":"other"}), None),
            (
                0,
                json!({"status":"ready","provider":"openai","credentials":"private"}),
                None,
            ),
        ] {
            assert_eq!(
                pi_auth_result(&response.to_string(), code, "openai", "gpt-x"),
                expected
            );
        }
    }

    #[test]
    #[ignore = "requires a local Pi CLI with an authenticated default model"]
    fn installed_pi_preflight_without_a_turn() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("fixture.db")).unwrap();
        let catalog = super::super::discover_runtime_options(AgentTool::Pi);
        assert_eq!(catalog.model_source, "dynamic");
        assert!(!catalog.models.is_empty());
        eprintln!("Pi catalog: {} models", catalog.models.len());
        let absent = super::super::AgentRuntimeOverrides {
            model: Some("noending-nonexistent-model".into()),
            ..Default::default()
        };
        assert_eq!(
            pi_readiness(&db, &[Default::default(), absent]),
            [Some(true), None]
        );
    }

    #[cfg(unix)]
    fn executable(path: &std::path::Path, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(unix)]
    fn mock_pi(program: &std::path::Path, shebang: &str) {
        const SCRIPT: &str = r#"if [ "$1" = "--version" ] && [ "$#" = 1 ]; then
  echo 'pi-test 1.2.3'
elif [ "$1" = "--list-models" ] && [ "$#" = 1 ]; then
  printf 'provider model context max-out thinking images\nopenai gpt-x 100K 10K yes no\nopenai gpt-y 100K 10K yes no\n'
elif [ "$1" = --offline ] && [ "$2" = --no-session ] &&
     [ "$3" = --no-tools ] && [ "$4" = --no-extensions ] &&
     [ "$5" = --no-mcp ] && [ "$6" = --no-context-files ] &&
     [ "$7" = --no-approve ] && [ "$8" = --mode ] &&
     [ "$9" = rpc ] && [ "$#" = 9 ]; then
  read request
  case "$request" in
    *get_state*) printf '{"id":"noending","type":"response","command":"get_state","success":true,"data":{"model":{"provider":"openai","id":"gpt-x"}}}\n' ;;
    *) exit 9 ;;
  esac
elif [ "$1" = auth ] && [ "$2" = --help ] && [ "$#" = 2 ]; then
  echo 'pi auth check [--no-refresh]'
elif [ "$1" = auth ] && [ "$2" = check ] &&
     [ "$3" = --provider ] && [ "$4" = openai ] &&
     [ "$5" = --model ] &&
     [ "$7" = --no-refresh ] && [ "$8" = --json ] && [ "$#" = 8 ]; then
  if [ "$6" = gpt-y ]; then
    printf '{"status":"ready","provider":"openai","model":"gpt-y"}\n'
    exit 0
  fi
  [ "$6" = gpt-x ] || exit 9
  printf '{"status":"not_ready","provider":"openai","reason":"credentials_not_configured"}\n'
  exit 1
else
  exit 9
fi
"#;
        executable(program, &format!("{shebang}\n{SCRIPT}"));
    }

    #[cfg(unix)]
    fn check_pi_readiness(db: &Db) {
        use super::super::AgentRuntimeOverrides;
        let model = |id: &str| AgentRuntimeOverrides {
            model: Some(id.into()),
            provider: Some("openai".into()),
            effort: None,
        };
        let choices = [
            model("gpt-x"),
            model("gpt"),
            model("gpt-y"),
            Default::default(),
        ];
        assert_eq!(
            pi_readiness(db, &choices),
            [Some(false), None, Some(true), Some(false)]
        );
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn pi_probe_uses_only_catalog_and_read_only_auth_check() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("pi");
        mock_pi(&program, "#!/bin/sh");
        let db = Db::open(&dir.path().join("fixture.db")).unwrap();
        db.save_installation(&crate::platform::exec_resolver::AgentToolInstallation {
            agent: AgentTool::Pi,
            executable_path: program.to_string_lossy().into_owned(),
            version: None,
        })
        .unwrap();
        check_pi_readiness(&db);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn pi_desktop_probes_use_nvm_node_for_local_bin() {
        use crate::platform::exec_resolver;
        use std::path::PathBuf;

        const CHILD: &str = "NE_TEST_PI_DESKTOP_HOME";
        const PATH: &str = "/usr/bin:/bin";
        const PI: &str = ".local/bin/pi";
        const NODE: &str = ".nvm/versions/node/v22.14.0/bin/node";
        let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) else {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            mock_pi(&root.join(PI), "#!/usr/bin/env node");
            // Keep the bin directory containing the node symlink, not its target.
            let node = root.join(NODE);
            std::fs::create_dir_all(node.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink("/bin/sh", node).unwrap();
            // The test harness and concurrent tests keep their original environment.
            let test = std::thread::current();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test.name().unwrap(), "--nocapture"])
                .current_dir(&root)
                .env_clear()
                .env(CHILD, &root)
                .env("HOME", &root)
                .env("NOENDING_HOME", root.join("noending"))
                .env("TMPDIR", &root)
                .env("PATH", PATH)
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        };

        // Check the fixture paths before running any CLI, even on a developer machine.
        assert_eq!(std::env::current_dir().unwrap(), home);
        assert_eq!(std::env::var("PATH").unwrap(), PATH);
        let pi = home.join(PI);
        let node = home.join(NODE);
        assert_eq!(exec_resolver::resolve_executable("pi").as_ref(), Some(&pi));
        assert_eq!(exec_resolver::cli_node_bin(&pi).as_deref(), node.parent());
        assert_eq!(
            exec_resolver::cli_node_bin(&home.join(".local/bin/codex")),
            None
        );
        let install = exec_resolver::resolve(AgentTool::Pi).unwrap();
        assert_eq!(std::path::Path::new(&install.executable_path), pi);
        assert_eq!(install.version.as_deref(), Some("pi-test 1.2.3"));

        let catalog = super::super::discover_runtime_options(AgentTool::Pi);
        assert_eq!(catalog.model_source, "dynamic");
        let pairs: Vec<_> = catalog
            .models
            .iter()
            .map(|m| (m.provider.as_deref(), m.id.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [(Some("openai"), "gpt-x"), (Some("openai"), "gpt-y")]
        );

        let db = Db::open(&home.join("fixture.db")).unwrap();
        db.save_installation(&install).unwrap();
        check_pi_readiness(&db);
        let managed = home.join(".local/share/pi-node/current/bin/node");
        executable(&managed, "#!/bin/sh\nexit 9\n");
        assert_eq!(
            exec_resolver::cli_node_bin(&pi).as_deref(),
            managed.parent()
        );
        assert_eq!(std::env::var("PATH").unwrap(), PATH);
    }

    #[test]
    fn codex_deduplicates_the_default_bucket_and_keeps_permissions_scoped() {
        let primary = json!({"windowDurationMins":300,"usedPercent":100,"resetsAt":1700000000});
        let default = json!({"limitId":"codex","primary":primary,
            "secondary":{"windowDurationMins":10080,"usedPercent":12.5},
            "individualLimit":{"limit":"unlimited","remainingPercent":100}});
        let rows = codex(&json!({
            "accountId":"private", "ordinaryUsageAllowed":true, "rateLimits":default,
            "rateLimitsByLimitId":{"codex":default, "alias":{
                "limitName":"Special","normalModelSlug":"model-1","primary":primary
            }}
        }))
        .unwrap();
        assert_eq!(rows.len(), 3);
        let base = rows
            .iter()
            .find(|q| q.group == "Codex" && q.window == "5 小时")
            .unwrap();
        assert_eq!(
            (base.remaining_percent, base.reset_at, base.allowed),
            (Some(0.0), Some(1700000000), Some(true))
        );
        assert!(base.model.is_none());
        assert_eq!(
            rows.iter()
                .find(|q| q.window == "7 天")
                .unwrap()
                .remaining_percent,
            Some(87.5)
        );
        let special = rows.iter().find(|q| q.group == "Special").unwrap();
        assert_eq!(special.model.as_deref(), Some("model-1"));
        assert_eq!(special.allowed, None);
        assert!(!serde_json::to_string(&rows).unwrap().contains("private"));
        let denied = codex(&json!({"rateLimits":{},"ordinaryUsageAllowed":false,
            "rateLimitResetCredits":{"availableCount":2}}))
        .unwrap();
        assert_eq!(denied[0].allowed, Some(false));
        assert_eq!(denied[0].remaining_percent, None);
        assert_eq!(
            (denied[1].remaining_count, denied[1].allowed),
            (Some(2), None)
        );
    }

    #[test]
    fn agy_preserves_window_and_count_without_treating_a_bucket_as_a_model() {
        let mut response = json!({"num_turns":0,"response":"private","command":{"name":"usage","data":{"groups":[{
            "name":"Group","buckets":[
              {"id":"pool","name":"Shared","window":"weekly","remaining_fraction":0.125,"reset_time":"2025-01-01T08:00:00+08:00"},
              {"id":"units","window":"daily","remaining_count":0,"reset_time":"unknown"},
              {"remaining_fraction":2}
            ]
        }]}}});
        let rows = agy(&response).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].group, "Group · Shared");
        assert_eq!(rows[0].window, "每周");
        assert_eq!(rows[0].remaining_percent, Some(12.5));
        assert_eq!(rows[0].reset_at, Some(1735689600));
        assert_eq!(rows[1].remaining_count, Some(0));
        assert!(rows[1].reset_at.is_none());
        assert!(rows
            .iter()
            .all(|row| row.model.is_none() && row.allowed.is_none()));
        response["command"]["name"] = json!("other");
        assert!(agy(&response).is_err());
    }

    #[test]
    fn no_probe_for_unsupported_tools_or_relative_cached_paths() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("fixture.db")).unwrap();
        for agent in [AgentTool::ClaudeCode, AgentTool::Pi] {
            assert!(read(&db, agent).unwrap().is_empty());
        }
        db.save_installation(&crate::platform::exec_resolver::AgentToolInstallation {
            agent: AgentTool::Codex,
            executable_path: "./codex".into(),
            version: None,
        })
        .unwrap();
        assert!(read(&db, AgentTool::Codex).is_err());
    }

    #[test]
    #[ignore = "requires signed-in local Codex and AGY CLIs; reads account usage only"]
    fn installed_tools_report_usage_without_starting_a_turn() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("fixture.db")).unwrap();
        for agent in [AgentTool::Codex, AgentTool::Antigravity] {
            let rows = read(&db, agent).unwrap();
            assert!(!rows.is_empty(), "no usage for {agent:?}");
        }
    }
}
