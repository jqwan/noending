//! The invariant where it actually matters: argv.
//!
//! `None` must mean the argument is ABSENT. A rendered `-m ""` or a guessed
//! default would hand the AgentTool a value NoEnding invented, which is exactly
//! what the runtime model forbids.

use noending::adapters::{adapter_for, ExecOptions};
use noending::domain::AgentTool;
use noending::platform::exec_resolver::AgentToolInstallation;
use noending_lib as noending;

/// Session argv applies only to Agents whose terminal integration is supported.
/// A management CLI alone (such as DSH plugins) is not a session launcher.
fn launchable() -> Vec<AgentTool> {
    AgentTool::all()
        .iter()
        .copied()
        .filter(|a| adapter_for(*a).has_terminal_cli())
        .collect()
}

fn install(agent: AgentTool) -> AgentToolInstallation {
    AgentToolInstallation {
        agent,
        executable_path: format!("/usr/local/bin/{}", agent.as_str()),
        version: Some("test".into()),
    }
}

fn new_args(agent: AgentTool, opts: &ExecOptions) -> Vec<String> {
    adapter_for(agent)
        .build_new_command(&install(agent), opts, None)
        .expect("build")
        .args
}

fn resume_args(agent: AgentTool, opts: &ExecOptions) -> Vec<String> {
    adapter_for(agent)
        .build_resume_command(&install(agent), opts, "agent-session-id", None, None)
        .expect("build")
        .args
}

/// New / Resume go to a real interactive terminal, so an invented default
/// there is the most visible way to break "AgentTool owns defaults".
#[test]
fn every_launch_flow_leaves_runtime_defaults_to_the_cli() {
    for agent in launchable() {
        let opts = ExecOptions::default();
        for args in [new_args(agent, &opts), resume_args(agent, &opts)] {
            for flag in RUNTIME_FLAGS {
                assert!(
                    !args.iter().any(|a| a.contains(flag)),
                    "{agent:?} launch with no override passed {flag}: {args:?}"
                );
            }
        }
    }
}

/// Runtime flags understood by the supported CLIs.
const RUNTIME_FLAGS: &[&str] = &[
    "-m",
    "--model",
    "--provider",
    "--effort",
    "--thinking",
    "model_reasoning_effort",
];

#[test]
fn codex_renders_model_and_reasoning_effort() {
    let opts = ExecOptions {
        model: Some("gpt-5.6-sol".into()),
        provider: None,
        effort: Some("high".into()),
        root_session_id: None,
        initial_message: None,
    };
    for args in [
        new_args(AgentTool::Codex, &opts),
        resume_args(AgentTool::Codex, &opts),
    ] {
        let pos = args.iter().position(|a| a == "-m").expect("-m");
        assert_eq!(args[pos + 1], "gpt-5.6-sol");
        // effort travels as one literal argv element, never as shell syntax
        assert!(args.iter().any(|a| a == "model_reasoning_effort=\"high\""));
    }
}

#[test]
fn claude_renders_model_and_effort() {
    let opts = ExecOptions {
        model: Some("sonnet".into()),
        provider: None,
        effort: Some("high".into()),
        root_session_id: None,
        initial_message: None,
    };
    for args in [
        new_args(AgentTool::ClaudeCode, &opts),
        resume_args(AgentTool::ClaudeCode, &opts),
    ] {
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--model" && w[1] == "sonnet"));
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--effort" && w[1] == "high"),
            "claude effort used to be dropped silently: {args:?}"
        );
    }
}

#[test]
fn pi_renders_provider_model_and_thinking() {
    let opts = ExecOptions {
        model: Some("qwen/qwen3.8-27b".into()),
        provider: Some("lmstudio".into()),
        effort: Some("low".into()),
        root_session_id: None,
        initial_message: None,
    };
    for args in [
        new_args(AgentTool::Pi, &opts),
        resume_args(AgentTool::Pi, &opts),
    ] {
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--provider" && w[1] == "lmstudio"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--model" && w[1] == "qwen/qwen3.8-27b"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--thinking" && w[1] == "low"));
    }
}

#[test]
fn an_override_value_is_passed_literally_as_one_argv_element() {
    // Values come from user input (Custom model ID): the adapter must not
    // split, interpolate or quote them — quoting is the Platform layer's job.
    let value = "$(id) 'quote' two words";
    let args = new_args(
        AgentTool::Pi,
        &ExecOptions {
            model: Some(value.into()),
            provider: None,
            effort: None,
            root_session_id: None,
            initial_message: Some("prompt text".into()),
        },
    );
    assert!(args.iter().any(|a| a == value), "{args:?}");
    assert_eq!(args.iter().filter(|a| a.as_str() == "--model").count(), 1);
    assert_eq!(args.last().map(|a| a.as_str()), Some("prompt text"));
}

#[test]
fn new_session_sends_the_first_message_in_interactive_mode() {
    // Option-like text, command names, Unicode and shell syntax must remain
    // one user message rather than becoming CLI options or shell commands.
    for message in [
        "--model other",
        "resume",
        "@someone 请检查代码\n保留消息内容",
        "  开始任务\n$(id) 'quoted' \"text\"  ",
    ] {
        for agent in launchable() {
            let opts = ExecOptions {
                initial_message: Some(message.into()),
                ..Default::default()
            };
            let args = new_args(agent, &opts);
            let selector = if agent == AgentTool::Antigravity {
                "--prompt-interactive"
            } else {
                "--"
            };
            let expected = if agent == AgentTool::Pi && message.starts_with('@') {
                format!(" {message}")
            } else {
                message.to_owned()
            };
            assert_eq!(&args[args.len() - 2..], [selector, &expected], "{agent:?}");
            assert!(
                !args.iter().any(|arg| arg == "--print" || arg == "-p"),
                "{agent:?} must keep the interactive terminal open"
            );
            assert_eq!(
                resume_args(agent, &opts),
                resume_args(agent, &ExecOptions::default()),
                "a first message must never leak into Resume"
            );
        }
    }
}

#[test]
fn new_session_omits_blank_messages_and_keeps_runtime_and_birth_identity() {
    for agent in launchable() {
        let blank = ExecOptions {
            initial_message: Some(" \n\t ".into()),
            ..Default::default()
        };
        assert_eq!(
            new_args(agent, &blank),
            new_args(agent, &ExecOptions::default())
        );
    }

    for agent in [AgentTool::ClaudeCode, AgentTool::Pi] {
        let without_message = ExecOptions {
            model: Some("custom-model".into()),
            effort: Some("high".into()),
            root_session_id: Some("known-root-id".into()),
            ..Default::default()
        };
        let mut with_message = without_message.clone();
        with_message.initial_message = Some("开始任务".into());
        let mut expected = new_args(agent, &without_message);
        expected.extend(["--".into(), "开始任务".into()]);
        assert_eq!(new_args(agent, &with_message), expected, "{agent:?}");
    }
}

/// An AgentTool without terminal integration must fail loudly. Returning empty
/// argv (or a guessed program) would look like a successful launch and hand the user a
/// terminal that never opens — the failure mode "AgentTool owns defaults" exists
/// to prevent.
#[test]
fn agents_without_terminal_integration_refuse_to_build_a_command() {
    let without_terminal: Vec<AgentTool> = AgentTool::all()
        .iter()
        .copied()
        .filter(|a| !adapter_for(*a).has_terminal_cli())
        .collect();
    assert!(
        !without_terminal.is_empty(),
        "the roster is expected to contain an AgentTool without terminal integration"
    );

    for agent in without_terminal {
        for built in [
            adapter_for(agent).build_new_command(&install(agent), &ExecOptions::default(), None),
            adapter_for(agent).build_resume_command(
                &install(agent),
                &ExecOptions::default(),
                "as-1",
                None,
                None,
            ),
        ] {
            assert!(built.is_err(), "{agent:?} invented a command line");
        }
    }
}

#[test]
fn terminal_new_and_resume_use_full_access() {
    let opts = ExecOptions::default();
    for agent in launchable() {
        for args in [new_args(agent, &opts), resume_args(agent, &opts)] {
            match agent {
                AgentTool::Codex => assert!(args
                    .iter()
                    .any(|a| a == "--dangerously-bypass-approvals-and-sandbox")),
                AgentTool::ClaudeCode => {
                    assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));
                    #[cfg(not(windows))]
                    {
                        let at = args.iter().position(|a| a == "--settings").unwrap();
                        let settings: serde_json::Value =
                            serde_json::from_str(&args[at + 1]).unwrap();
                        assert_eq!(settings["sandbox"]["enabled"], false);
                    }
                    #[cfg(windows)]
                    assert!(!args.iter().any(|a| a == "--settings"));
                }
                AgentTool::Antigravity => {
                    assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));
                    assert!(args.iter().any(|a| a == "--sandbox=false"));
                }
                // Pi's native tools already run with the launching account's
                // permissions; project trust is a separate setting.
                AgentTool::Pi => {
                    assert!(!args.iter().any(|a| a == "--dangerously-skip-permissions"));
                    assert!(!args.iter().any(|a| a == "--sandbox=false"));
                }
                _ => panic!("full-access policy missing for {agent:?}"),
            }
        }
    }
}

#[test]
fn resume_followups_remain_single_literal_prompt_arguments_without_changing_the_session() {
    for agent in launchable() {
        let adapter = adapter_for(agent);
        let install = install(agent);
        let opts = ExecOptions {
            initial_message: Some("new-only".into()),
            model: Some("chosen-model".into()),
            ..Default::default()
        };
        let base = resume_args(agent, &opts);
        let selector = match agent {
            AgentTool::Codex => "resume",
            AgentTool::ClaudeCode => "--resume",
            AgentTool::Pi => "--session",
            AgentTool::Antigravity => "--conversation",
            _ => unreachable!(),
        };
        let pos = base.iter().position(|a| a == selector).expect(selector);
        let id = if agent == AgentTool::Codex {
            base.last()
        } else {
            base.get(pos + 1)
        };
        assert_eq!(
            id.map(String::as_str),
            Some("agent-session-id"),
            "{agent:?}: {base:?}"
        );
        for message in [
            "--model other",
            "中文😀\n$(id) 'text'",
            "@someone follow up",
        ] {
            let command = adapter
                .build_resume_message_command(
                    &install,
                    &opts,
                    "agent-session-id",
                    None,
                    None,
                    Some(message),
                )
                .unwrap();
            assert_eq!(&command.args[..base.len()], base.as_slice(), "{agent:?}");
            let expected = if agent == AgentTool::Pi && message.starts_with('@') {
                format!(" {message}")
            } else {
                message.into()
            };
            assert_eq!(command.args.last(), Some(&expected));
            assert_eq!(
                command.args[base.len()],
                if agent == AgentTool::Antigravity {
                    "--prompt-interactive"
                } else {
                    "--"
                }
            );
        }
        for empty in [None, Some(" \n\t")] {
            assert_eq!(
                adapter
                    .build_resume_message_command(
                        &install,
                        &opts,
                        "agent-session-id",
                        None,
                        None,
                        empty
                    )
                    .unwrap()
                    .args,
                base
            );
        }
    }
}
