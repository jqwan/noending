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
use noending::sync::extractor::{CliExtractor, ExtractionSettings};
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
fn runtime_overrides_roundtrip_for_agents_with_and_without_providers() {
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
fn blank_input_is_agent_default_and_clears_the_row() {
    let db = temp_db();
    set_runtime_overrides(
        &db,
        AgentTool::Codex,
        &overrides(Some("gpt-5.6-sol"), None, None),
    )
    .unwrap();
    assert!(db
        .get_setting("agent_tool.runtime.codex")
        .unwrap()
        .is_some());

    // "Use AgentTool default" for the only overridden field: row goes away.
    set_runtime_overrides(
        &db,
        AgentTool::Codex,
        &overrides(Some("   "), None, Some("")),
    )
    .unwrap();
    assert!(db
        .get_setting("agent_tool.runtime.codex")
        .unwrap()
        .is_none());
    assert!(runtime_exec_options(&db, AgentTool::Codex)
        .unwrap()
        .model
        .is_none());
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

#[test]
fn extraction_settings_persist_independently_and_name_the_actual_runtime() {
    let path = std::env::temp_dir()
        .join(format!("noending-context-runtime-{}", new_id()))
        .join("test.db");
    let db = Db::open(&path).unwrap();
    set_runtime_overrides(
        &db,
        AgentTool::Codex,
        &overrides(Some("session-only"), None, Some("low")),
    )
    .unwrap();
    assert_eq!(
        CliExtractor::try_from_settings(&db)
            .unwrap()
            .unwrap()
            .name(),
        "cli:codex:agent-default"
    );
    let settings = ExtractionSettings {
        tool: "codex".into(),
        runtime: overrides(Some("summary-model"), None, Some("high")),
        ..Default::default()
    };
    settings.save(&db).unwrap();
    assert_eq!(
        CliExtractor::try_from_settings(&db)
            .unwrap()
            .unwrap()
            .name(),
        "cli:codex:override:model=summary-model,effort=high"
    );
    drop(db);
    // Reopening the same database restores the dedicated configuration.
    let reopened = Db::open(&path).unwrap();
    let saved = ExtractionSettings::from_settings(&reopened).unwrap();
    assert_eq!(saved.tool, "codex");
    assert_eq!(saved.runtime.model.as_deref(), Some("summary-model"));
    assert_eq!(saved.runtime.effort.as_deref(), Some("high"));
    assert_eq!(
        get_runtime_overrides(&reopened, AgentTool::Codex).unwrap(),
        overrides(Some("session-only"), None, Some("low"))
    );
    ExtractionSettings {
        tool: "none".into(),
        ..Default::default()
    }
    .save(&reopened)
    .unwrap();
    assert!(CliExtractor::try_from_settings(&reopened)
        .unwrap()
        .is_none());
}

#[test]
fn invalid_extraction_settings_are_rejected_without_overwriting_saved_settings() {
    let db = temp_db();
    ExtractionSettings::default().save(&db).unwrap();
    for settings in [
        ExtractionSettings {
            tool: "claude_code".into(),
            runtime: overrides(None, Some("openai"), None),
            ..Default::default()
        },
        ExtractionSettings {
            tool: "qoder".into(),
            ..Default::default()
        },
        ExtractionSettings {
            tool: "unknown".into(),
            ..Default::default()
        },
    ] {
        assert!(settings.save(&db).is_err());
        assert_eq!(
            ExtractionSettings::from_settings(&db).unwrap().tool,
            "codex"
        );
    }
    db.set_setting(
        "context.extraction",
        r#"{"tool":"no_such_agent","runtime":{"model":null,"provider":null,"effort":null}}"#,
    )
    .unwrap();
    assert!(CliExtractor::try_from_settings(&db).is_err());
    db.set_setting("context.extraction", "not json").unwrap();
    assert!(CliExtractor::try_from_settings(&db).is_err());
}
