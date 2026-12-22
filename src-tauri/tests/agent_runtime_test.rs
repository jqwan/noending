//! AgentTool Runtime Configuration — override semantics.
//!
//! Invariant under test: NoEnding stores explicit overrides only. `None`
//! means *AgentTool default* and must survive persistence as "no argument",
//! never as a value NoEnding invented.

use noending::agent_runtime::{
    capabilities_of, get_runtime_overrides, runtime_exec_options, set_runtime_overrides,
    validate_runtime_overrides, AgentRuntimeOverrides,
};
use noending::domain::AgentTool;
use noending::storage::{new_id, Db};
use noending_lib as noending;

fn temp_db() -> Db {
    let dir = std::env::temp_dir().join(format!("noending-runtime-test-{}", new_id()));
    Db::open(&dir.join("test.db")).expect("temp db")
}

fn overrides(
    model: Option<&str>,
    provider: Option<&str>,
    effort: Option<&str>,
) -> AgentRuntimeOverrides {
    AgentRuntimeOverrides {
        model: model.map(String::from),
        provider: provider.map(String::from),
        effort: effort.map(String::from),
    }
}

#[test]
fn no_override_resolves_to_no_exec_options_at_all() {
    let db = temp_db();
    for agent in AgentTool::all() {
        let opts = runtime_exec_options(&db, *agent).expect("defaults always resolve");
        assert_eq!(
            (opts.model, opts.provider, opts.effort),
            (None, None, None),
            "{agent:?} with no stored override must pass no runtime argument"
        );
    }
    db.set_setting("agent_tool.runtime.codex", "{}").unwrap();
    let opts = runtime_exec_options(&db, AgentTool::Codex).unwrap();
    assert_eq!((opts.model, opts.provider, opts.effort), (None, None, None));
}

#[test]
fn runtime_overrides_roundtrip_and_reset_only_the_selected_agent() {
    let db = temp_db();
    for (agent, model, provider, effort) in [
        (AgentTool::Codex, "gpt-5.6-sol", None, "high"),
        (AgentTool::Pi, "qwen/qwen3.8-27b", Some("lmstudio"), "low"),
    ] {
        set_runtime_overrides(&db, agent, &overrides(Some(model), provider, Some(effort))).unwrap();
        let opts = runtime_exec_options(&db, agent).unwrap();
        assert_eq!(
            (
                opts.model.as_deref(),
                opts.provider.as_deref(),
                opts.effort.as_deref()
            ),
            (Some(model), provider, Some(effort))
        );
    }
    set_runtime_overrides(
        &db,
        AgentTool::Codex,
        &overrides(Some("  "), None, Some("")),
    )
    .unwrap();
    assert!(db
        .get_setting("agent_tool.runtime.codex")
        .unwrap()
        .is_none());
    assert!(runtime_exec_options(&db, AgentTool::Codex)
        .unwrap()
        .is_default());
    assert_eq!(
        runtime_exec_options(&db, AgentTool::Pi)
            .unwrap()
            .provider
            .as_deref(),
        Some("lmstudio")
    );
}

#[test]
fn unsupported_fields_are_rejected_on_write_and_on_read() {
    let db = temp_db();
    for agent in [AgentTool::Codex, AgentTool::ClaudeCode] {
        let bad = overrides(None, Some("openai"), None);
        let err = validate_runtime_overrides(agent, &bad).unwrap_err();
        assert!(
            err.to_string().contains("provider"),
            "names the field: {err}"
        );
        assert!(
            set_runtime_overrides(&db, agent, &bad).is_err(),
            "{agent:?} must refuse to persist an unsupported override"
        );
        assert!(
            get_runtime_overrides(&db, agent)
                .expect("nothing was written")
                .is_default(),
            "a rejected write must leave no trace"
        );
    }

    // A row that bypassed validation (hand-edited settings) fails loudly at
    // launch instead of being silently ignored.
    db.set_setting("agent_tool.runtime.claude_code", r#"{"provider":"openai"}"#)
        .unwrap();
    assert!(runtime_exec_options(&db, AgentTool::ClaudeCode).is_err());

    // A legitimate re-write replaces the whole row, so the Settings UI can
    // repair it without a delete step.
    set_runtime_overrides(
        &db,
        AgentTool::ClaudeCode,
        &overrides(Some("sonnet"), None, None),
    )
    .unwrap();
    let repaired = runtime_exec_options(&db, AgentTool::ClaudeCode).unwrap();
    assert_eq!(repaired.model.as_deref(), Some("sonnet"));
    assert_eq!(repaired.provider, None);
}

#[test]
fn overrides_never_leak_between_agents() {
    let db = temp_db();
    set_runtime_overrides(
        &db,
        AgentTool::Codex,
        &overrides(Some("gpt-5.6-sol"), None, Some("high")),
    )
    .unwrap();
    set_runtime_overrides(&db, AgentTool::Pi, &overrides(None, Some("lmstudio"), None)).unwrap();

    let claude = runtime_exec_options(&db, AgentTool::ClaudeCode).unwrap();
    assert_eq!(
        (claude.model, claude.provider, claude.effort),
        (None, None, None),
        "an untouched AgentTool keeps its own defaults"
    );
    let pi = runtime_exec_options(&db, AgentTool::Pi).unwrap();
    assert_eq!(
        pi.model, None,
        "codex's model override must not become pi's"
    );
    assert_eq!(
        pi.effort, None,
        "codex's effort must not become pi's thinking"
    );
}

#[test]
fn a_corrupt_override_row_is_an_error_not_a_silent_default() {
    let db = temp_db();
    db.set_setting("agent_tool.runtime.pi", "not json").unwrap();
    let err = get_runtime_overrides(&db, AgentTool::Pi).unwrap_err();
    assert!(err.to_string().contains("Pi"), "names the agent: {err}");
    assert!(runtime_exec_options(&db, AgentTool::Pi).is_err());
}

/// The UI reads these spellings literally, so a rename is a breaking change.
#[test]
fn serialized_vocabulary_is_the_ui_contract() {
    let caps = serde_json::to_value(capabilities_of(AgentTool::ClaudeCode)).unwrap();
    assert_eq!(
        caps,
        serde_json::json!({ "model": "suggested", "provider": "unsupported", "effort": "suggested" })
    );
    assert_eq!(
        serde_json::to_value(AgentTool::ClaudeCode).unwrap(),
        serde_json::json!("claude_code")
    );
    assert_eq!(
        noending::agent_runtime::discovery::effort_levels_for(AgentTool::Pi)
            .first()
            .map(String::as_str),
        Some("off"),
        "pi can switch thinking off"
    );
    assert!(
        noending::agent_runtime::discovery::effort_levels_for(AgentTool::Codex)
            .iter()
            .all(|e| e != "off")
    );
}
