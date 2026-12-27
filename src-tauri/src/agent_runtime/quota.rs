//! Read-only native usage snapshots. No profile, token or conversation access.
mod cli;

use crate::{
    domain::AgentTool,
    error::{other, Result},
    storage::Db,
};
use serde_json::Value;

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
