//! Antigravity CLI's named hooks have no per-launch configuration flag.
//! Use a private hooks file in an isolated HOME and a neutral plugin in a
//! shared HOME. Listener credentials stay in each PTY’s environment.

use super::*;

pub(super) const HELPER_FLAG: &str = "--noending-antigravity-hook";
const ENVIRONMENT: &str = "NOENDING_ANTIGRAVITY_IDENTITY";
const PLUGIN: &str = "noending-terminal-identity";
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
struct Target {
    address: SocketAddr,
    token: String,
    terminal_id: String,
    store_root: PathBuf,
}

pub(super) fn environment(
    address: SocketAddr,
    token: &str,
    terminal_id: &str,
    store_root: &Path,
) -> Result<(String, String)> {
    Ok((
        ENVIRONMENT.into(),
        serde_json::to_string(&Target {
            address,
            token: token.into(),
            terminal_id: terminal_id.into(),
            store_root: store_root.into(),
        })?,
    ))
}

pub(super) fn helper_arguments(source: &str) -> Option<Vec<String>> {
    arguments(&std::env::var(ENVIRONMENT).ok()?, source)
}

fn arguments(environment: &str, source: &str) -> Option<Vec<String>> {
    if !matches!(
        source,
        "PreInvocation" | "Stop" | "PreToolUse" | "StatusLine"
    ) {
        return None;
    }
    let target: Target = serde_json::from_str(environment).ok()?;
    Some(vec![
        target.address.to_string(),
        target.token,
        target.terminal_id,
        "antigravity".into(),
        source.into(),
        target.store_root.to_string_lossy().into_owned(),
    ])
}

pub(super) fn response(source: &str) -> &'static str {
    match source {
        "StatusLine" => "",
        "Stop" => r#"{"decision":"stop"}"#,
        "PreToolUse" => r#"{"decision":"allow"}"#,
        _ => "{}",
    }
}

pub(super) fn hook_event(
    value: serde_json::Value,
    source: &str,
    store_root: &Path,
) -> Option<NativeIdentityEvent> {
    if !matches!(source, "PreInvocation" | "Stop" | "PreToolUse") {
        return None;
    }
    if source == "PreToolUse" {
        let tool = value
            .get("toolCall")
            .and_then(|t| t.get("name"))
            .and_then(|n| n.as_str());
        if tool != Some("ask_question") {
            return None;
        }
    }
    let native_id = value.get("conversationId")?.as_str()?;
    uuid::Uuid::parse_str(native_id).ok()?;
    // CLI and IDE hooks have the same shape. Require this CLI's explicit
    // transcript location and native root relation before changing identity.
    let transcript = Path::new(value.get("transcriptPath")?.as_str()?);
    // macOS can link a private config home to the native store. On Windows
    // the host has already pinned and checked the physical store before
    // launch. Preserve its Win32 path spelling when matching hook events.
    #[cfg(not(windows))]
    let physical = store_root.canonicalize().ok()?;
    #[cfg(windows)]
    let physical = store_root.to_path_buf();
    let valid_transcript = [store_root, &physical].iter().any(|root| {
        let logs = root
            .join("brain")
            .join(native_id)
            .join(".system_generated/logs");
        transcript == logs.join("transcript_full.jsonl")
            || transcript == logs.join("transcript.jsonl")
    });
    if !valid_transcript
        || !crate::adapters::antigravity::is_root_conversation(&physical, native_id)
    {
        return None;
    }
    let cwd = value
        .get("workspacePaths")?
        .as_array()?
        .iter()
        .filter_map(|value| value.as_str())
        .find(|path| Path::new(path).is_absolute())
        .map(str::to_string);
    Some(NativeIdentityEvent {
        // ERROR and invocation/token budgets do not identify an upstream
        // failure. Injected responses and hook stops do not prove recovery.
        runtime: (source == "Stop"
            && value["fullyIdle"] == true
            && value["terminationReason"]
                .as_str()
                .is_some_and(|reason| reason.eq_ignore_ascii_case("NO_TOOL_CALL")))
        .then_some(Observation::Success),
        native_id: native_id.into(),
        cwd,
        source_path: Some(transcript.to_string_lossy().into_owned()),
        source: Some(source.into()),
        input: (source == "PreInvocation")
            .then(|| {
                let steps = value["initialNumSteps"].as_u64()?;
                let (idx, _text) = crate::adapters::antigravity::invocation_user_input(
                    &physical, native_id, steps,
                )?;
                Some(NativeInput {
                    id: Some(format!("step:{idx}")),
                })
            })
            .flatten(),
        activity: match source {
            "PreInvocation" => Some(ActivitySignal {
                state: ActivityState::Working,
                turn_id: None,
                starts_turn: true,
            }),
            "PreToolUse" => Some(ActivitySignal {
                state: ActivityState::Waiting,
                turn_id: None,
                starts_turn: false,
            }),
            "Stop" => Some(ActivitySignal {
                state: {
                    let fully_idle = value["fullyIdle"].as_bool().unwrap_or(true);
                    let reason = value["terminationReason"].as_str().unwrap_or_default();
                    if reason.eq_ignore_ascii_case("USER_CANCELED") {
                        ActivityState::Interrupted
                    } else if reason.eq_ignore_ascii_case("ERROR")
                        || reason.eq_ignore_ascii_case("MAX_INVOCATIONS")
                        || reason.eq_ignore_ascii_case("MAX_FORCED_INVOCATIONS")
                        || reason.eq_ignore_ascii_case("MAX_TOKEN_BUDGET_EXCEEDED")
                    {
                        ActivityState::Failed
                    } else if !fully_idle {
                        ActivityState::Working
                    } else if reason.eq_ignore_ascii_case("NO_TOOL_CALL")
                        || reason.eq_ignore_ascii_case("TERMINAL_STEP_TYPE")
                        || reason.eq_ignore_ascii_case("TERMINAL_CUSTOM_HOOK")
                        || reason.eq_ignore_ascii_case("INJECTED_RESPONSE")
                    {
                        ActivityState::Completed
                    } else {
                        ActivityState::Idle
                    }
                },
                turn_id: None,
                starts_turn: false,
            }),
            _ => None,
        },
    })
}

fn hook_definitions(executable: &Path) -> serde_json::Value {
    serde_json::json!({ PLUGIN: {
        "PreInvocation": [{"type":"command", "command": command(executable, "PreInvocation"), "timeout":3}],
        "PreToolUse": [
            {
                "matcher": "ask_question",
                "hooks": [{"type":"command", "command": command(executable, "PreToolUse"), "timeout":3}]
            }
        ],
        "Stop": [{"type":"command", "command": command(executable, "Stop"), "timeout":3}]
    }})
}

// In agy 1.6.1 the first --prompt-interactive invocation can start before
// plugin policy is ready. The launch-only HOME has its own config directory,
// so use the CLI's non-plugin hooks there. Never register both sources.
#[cfg(target_os = "macos")]
pub(super) fn install_private_hooks(store_root: &Path, executable: &Path) -> Result<()> {
    let config = store_root.with_file_name("config");
    if let Err(err) = create_private_dir(&config) {
        if err.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(err.into());
        }
    }
    if !config.symlink_metadata()?.is_dir() {
        return Err(other("Antigravity 临时配置目录已重定向。"));
    }
    write_private(
        &config.join("hooks.json"),
        &serde_json::to_vec_pretty(&hook_definitions(executable))?,
    )?;
    Ok(())
}

pub(super) fn install_plugin(store_root: &Path, executable: &Path) -> Result<()> {
    let _guard = INSTALL_LOCK
        .lock()
        .map_err(|_| other("identity plugin lock poisoned"))?;
    // The CLI data store's plugins can appear in the hook listing without
    // participating in model execution. agy resolves executable customizations
    // from ~/.gemini/config, beside ~/.gemini/antigravity-cli.
    let plugin = store_root
        .with_file_name("config")
        .join("plugins")
        .join(PLUGIN);
    // Own a separate package; never merge or replace the user's hooks.json,
    // settings.json, import manifest, or other plugins.
    std::fs::create_dir_all(&plugin)?;
    let marker = plugin.join(".noending-managed");
    if !marker.exists() {
        if plugin.join("plugin.json").exists() || plugin.join("hooks.json").exists() {
            return Err(other(format!(
                "Antigravity 插件目录已被占用: {}",
                plugin.display()
            )));
        }
        write_private(&marker, b"noending-terminal-identity-v1\n")?;
    }
    let hooks = hook_definitions(executable);
    replace_owned(
        &plugin.join("hooks.json"),
        &serde_json::to_vec_pretty(&hooks)?,
    )?;
    // Publish the manifest last, so a new package is never discovered without
    // its handlers. Repeated launches update only this package's executable.
    replace_owned(
        &plugin.join("plugin.json"),
        &serde_json::to_vec_pretty(&serde_json::json!({
            "name":PLUGIN,
            "description":"Native session notifications for NoEnding embedded terminals"
        }))?,
    )?;
    let legacy = store_root.join("plugins").join(PLUGIN);
    if !store_root.is_symlink()
        && std::fs::read(legacy.join(".noending-managed"))
            .ok()
            .as_deref()
            == Some(b"noending-terminal-identity-v1\n")
    {
        std::fs::remove_dir_all(legacy)?;
    }
    Ok(())
}

fn replace_owned(path: &Path, bytes: &[u8]) -> Result<()> {
    if std::fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    let staging = path.with_extension(format!("{}.tmp", crate::storage::new_id()));
    write_private(&staging, bytes)?;
    let result = std::fs::rename(&staging, path);
    if result.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    result?;
    Ok(())
}

// Per-launch overlay only. The CLI has a single status command slot; leave
// even a disabled user customization alone. Empty output keeps the native bar.
pub(in crate::terminal) fn status_line(
    executable: &Path,
    saved: &serde_json::Value,
) -> Option<serde_json::Value> {
    if !saved.is_object() || saved.get("statusLine").is_some() {
        return None;
    }
    #[cfg(unix)]
    let command = format!(
        "{} {HELPER_FLAG} StatusLine",
        crate::platform::launcher::shell_quote(executable.to_str()?)
    );
    #[cfg(windows)]
    let command = {
        let exe = executable.to_str()?;
        if exe.contains(['%', '!', '"', '\r', '\n']) {
            return None;
        }
        format!(r#""{exe}" {HELPER_FLAG} StatusLine"#)
    };
    Some(serde_json::json!({"type":"command", "command":command, "stack_with_default":true}))
}

fn command(executable: &Path, source: &str) -> String {
    let executable = executable.to_string_lossy();
    #[cfg(unix)]
    {
        let executable = crate::platform::launcher::shell_quote(&executable);
        format!(
            "if [ -n \"${ENVIRONMENT}\" ] && [ -x {executable} ]; then {executable} {HELPER_FLAG} {source}; else printf '%s\\n' '{}'; fi",
            response(source)
        )
    }
    #[cfg(windows)]
    {
        use base64::Engine;
        let executable = crate::platform::launcher::ps_quote(&executable);
        let script = format!(
            "$OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
             if ($env:{ENVIRONMENT} -and (Test-Path -LiteralPath {executable})) {{ \
             {POWERSHELL_HOOK_INPUT} \
             $neHookInput | & {executable} {HELPER_FLAG} {source}; exit $LASTEXITCODE \
             }} else {{ [Console]::WriteLine('{}') }}",
            response(source)
        );
        let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!("powershell.exe -NoProfile -NonInteractive -EncodedCommand {encoded}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const ROOT_A: &str = "4425e665-16cd-4828-8b1c-e39de782e9af";
    const ROOT_B: &str = "5c031a03-f81d-4e15-b5e4-9cc45821a19d";
    const CHILD: &str = "e130ee70-2bca-4440-9c3e-ed0ac7858838";

    struct Store(PathBuf);
    impl Store {
        fn new() -> Self {
            let base =
                std::env::temp_dir().join(format!("noending-agy-{}", crate::storage::new_id()));
            create_private_dir(&base).unwrap();
            let root = base.join("antigravity-cli");
            create_private_dir(&root).unwrap();
            let conn = rusqlite::Connection::open(root.join("conversation_summaries.db")).unwrap();
            conn.execute_batch("CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, parent_conversation_id TEXT)").unwrap();
            for (id, parent) in [(ROOT_A, None), (ROOT_B, Some("  ")), (CHILD, Some(ROOT_A))] {
                conn.execute(
                    "INSERT INTO conversation_summaries VALUES (?1, ?2)",
                    rusqlite::params![id, parent],
                )
                .unwrap();
            }
            Self(root)
        }
    }
    impl Drop for Store {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    fn input(root: &Path, id: &str) -> serde_json::Value {
        serde_json::json!({
            "conversationId":id,
            "workspacePaths":[root.to_string_lossy()],
            // Captured from agy 1.3.3's real PreInvocation and Stop payloads.
            "transcriptPath":root.join("brain").join(id).join(".system_generated/logs/transcript_full.jsonl"),
            "invocationNum":0,"initialNumSteps":3,
            "lastAssistantMessage":"private response"
        })
    }

    #[cfg(windows)]
    #[test]
    fn hook_recognizes_only_the_pinned_cli_root() {
        let store = Store::new();
        let root = &store.0;
        assert!(hook_event(input(root, ROOT_A), "Stop", root).is_some());
        assert!(hook_event(input(root, CHILD), "Stop", root).is_none());
        assert!(hook_event(input(&root.join("ide"), ROOT_A), "Stop", root).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_store_alias_accepts_both_hook_paths_without_modifying_user_plugins() {
        let store = Store::new();
        let temp = tempfile::tempdir().unwrap();
        let alias = temp.path().join("antigravity-cli");
        std::os::unix::fs::symlink(&store.0, &alias).unwrap();
        let legacy = store.0.join("plugins").join(PLUGIN);
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(
            legacy.join(".noending-managed"),
            b"noending-terminal-identity-v1\n",
        )
        .unwrap();
        install_plugin(&alias, &std::env::current_exe().unwrap()).unwrap();
        assert!(legacy.join(".noending-managed").exists());
        let physical = store.0.canonicalize().unwrap();
        for spelling in [&alias, &physical] {
            assert!(hook_event(input(spelling, ROOT_A), "PreInvocation", &alias).is_some());
            assert!(hook_event(input(spelling, CHILD), "PreInvocation", &alias).is_none());
        }
        assert!(hook_event(input(temp.path(), ROOT_A), "PreInvocation", &alias).is_none());
    }

    #[test]
    fn activity_waits_for_background_work_and_does_not_treat_failure_as_completion() {
        let store = Store::new();
        for (reason, idle, expected) in [
            ("NO_TOOL_CALL", true, ActivityState::Completed),
            ("no_tool_call", true, ActivityState::Completed),
            ("TERMINAL_STEP_TYPE", true, ActivityState::Completed),
            ("NO_TOOL_CALL", false, ActivityState::Working),
            ("ERROR", true, ActivityState::Failed),
            ("error", true, ActivityState::Failed),
            ("MAX_INVOCATIONS", true, ActivityState::Failed),
            ("MAX_TOKEN_BUDGET_EXCEEDED", true, ActivityState::Failed),
            ("USER_CANCELED", true, ActivityState::Interrupted),
            ("user_canceled", true, ActivityState::Interrupted),
            ("USER_CANCELED", false, ActivityState::Interrupted),
            ("ERROR", false, ActivityState::Failed),
            ("UNKNOWN_REASON", true, ActivityState::Idle),
        ] {
            let mut value = input(&store.0, ROOT_A);
            value["terminationReason"] = serde_json::json!(reason);
            value["fullyIdle"] = serde_json::json!(idle);
            let event = hook_event(value, "Stop", &store.0).unwrap();
            assert_eq!(event.activity.as_ref().unwrap().state, expected);
            assert_eq!(
                event.observation(AgentTool::Antigravity),
                (idle && reason.eq_ignore_ascii_case("NO_TOOL_CALL"))
                    .then_some(Observation::Success)
            );
        }
        let mut question = input(&store.0, ROOT_A);
        question["toolCall"] = serde_json::json!({"name":"ask_question","args":{}});
        assert_eq!(
            hook_event(question, "PreToolUse", &store.0)
                .unwrap()
                .activity
                .unwrap()
                .state,
            ActivityState::Waiting
        );
        let mut other_tool = input(&store.0, ROOT_A);
        other_tool["toolCall"] = serde_json::json!({"name":"run_command","args":{}});
        assert!(hook_event(other_tool, "PreToolUse", &store.0).is_none());
    }

    #[test]
    fn invocation_input_covers_only_user_inputs_already_in_the_model_trajectory() {
        let store = Store::new();
        std::fs::create_dir_all(store.0.join("conversations")).unwrap();
        let db =
            rusqlite::Connection::open(store.0.join("conversations").join(format!("{ROOT_A}.db")))
                .unwrap();
        db.execute_batch(
            "CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB)",
        )
        .unwrap();
        // Protobuf 19.2 is the typed native user input, independently encoded here.
        for (idx, text) in [(0, "first"), (4, "next")] {
            let mut payload = vec![0x9a, 0x01, (text.len() + 2) as u8, 0x12, text.len() as u8];
            payload.extend_from_slice(text.as_bytes());
            db.execute(
                "INSERT INTO steps VALUES (?1,14,?2)",
                rusqlite::params![idx, payload],
            )
            .unwrap();
        }
        let mut value = input(&store.0, ROOT_A);
        let input_event = hook_event(value.clone(), "PreInvocation", &store.0)
            .unwrap()
            .input
            .unwrap();
        assert_eq!(input_event.id.as_deref(), Some("step:0"));

        value["initialNumSteps"] = serde_json::json!(4);
        assert_eq!(
            hook_event(value.clone(), "PreInvocation", &store.0)
                .unwrap()
                .input,
            Some(input_event)
        );
        value["initialNumSteps"] = serde_json::json!(5);
        let next = hook_event(value.clone(), "PreInvocation", &store.0)
            .unwrap()
            .input
            .unwrap();
        assert_eq!(next.id.as_deref(), Some("step:4"));

        assert!(hook_event(value.clone(), "Stop", &store.0)
            .unwrap()
            .input
            .is_none());
        value["initialNumSteps"] = serde_json::json!(0);
        assert!(hook_event(value, "PreInvocation", &store.0)
            .unwrap()
            .input
            .is_none());
    }

    #[test]
    fn native_hooks_require_a_cli_root_and_ignore_children_and_unknown_relations() {
        let store = Store::new();
        for source in ["PreInvocation", "Stop"] {
            let event = hook_event(input(&store.0, ROOT_A), source, &store.0).unwrap();
            assert_eq!(event.native_id, ROOT_A);
            assert_eq!(event.cwd, Some(store.0.to_string_lossy().into_owned()));
            assert_eq!(event.source.as_deref(), Some(source));
            assert!(!serde_json::to_string(&event)
                .unwrap()
                .contains("private response"));
            assert!(hook_event(input(&store.0, CHILD), source, &store.0).is_none());
            assert!(hook_event(input(&store.0, "bad/id"), source, &store.0).is_none());
            assert!(hook_event(
                input(&store.0, "1e4ab219-b426-43e0-a8c9-e332b6570989"),
                source,
                &store.0
            )
            .is_none());
            assert!(hook_event(input(&store.0.join("ide"), ROOT_A), source, &store.0).is_none());

            let mut exported = input(&store.0, ROOT_A);
            exported["transcriptPath"] = serde_json::json!(store
                .0
                .join("brain")
                .join(ROOT_A)
                .join(".system_generated/logs/transcript.jsonl"));
            assert!(hook_event(exported, source, &store.0).is_some());

            for invalid in [
                store
                    .0
                    .join("brain")
                    .join(ROOT_B)
                    .join(".system_generated/logs/transcript_full.jsonl"),
                store
                    .0
                    .join("brain")
                    .join(ROOT_A)
                    .join(".system_generated/logs/other.jsonl"),
            ] {
                let mut input = input(&store.0, ROOT_A);
                input["transcriptPath"] = serde_json::json!(invalid);
                assert!(hook_event(input, source, &store.0).is_none());
            }
        }
        assert!(hook_event(input(&store.0, ROOT_A), "PreToolUse", &store.0).is_none());
        assert!(hook_event(input(&store.0, ROOT_B), "PreInvocation", &store.0).is_some());
        let missing = store.0.join("missing");
        assert!(hook_event(input(&missing, ROOT_A), "Stop", &missing).is_none());
        assert!(
            !missing.exists(),
            "read-only validation must not create an agent database"
        );
    }

    #[test]
    fn concurrent_terminals_route_both_native_events_to_their_own_listener() {
        let store = Store::new();
        let original = AgentToolCommand {
            program: "agy".into(),
            args: vec![
                "--prompt-interactive".into(),
                "first prompt\n$(literal)".into(),
            ],
            cwd: Some(store.0.clone()),
        };
        let first = prepare_at(
            &original,
            AgentTool::Antigravity,
            "terminal-a",
            Some(&store.0),
            &std::env::current_exe().unwrap(),
        )
        .unwrap()
        .unwrap();
        let second = prepare_at(
            &original,
            AgentTool::Antigravity,
            "terminal-b",
            Some(&store.0),
            &std::env::current_exe().unwrap(),
        )
        .unwrap()
        .unwrap();
        let (send_a, recv_a) = mpsc::channel();
        let (send_b, recv_b) = mpsc::channel();
        first
            .bridge
            .activate_with_mail(Arc::new(move |event, hint| {
                *hint = event.source.as_deref() == Some("PreInvocation");
                send_a.send(event).unwrap();
            }));
        second.bridge.activate(Arc::new(move |event| {
            send_b.send(event).unwrap();
        }));
        assert_eq!(first.command.args, original.args);
        assert_eq!(second.command.args, original.args);
        assert_ne!(first.environment, second.environment);
        let hooks = std::fs::read_to_string(
            store
                .0
                .with_file_name("config")
                .join("plugins")
                .join(PLUGIN)
                .join("hooks.json"),
        )
        .unwrap();
        for prepared in [&first, &second] {
            let target: Target = serde_json::from_str(&prepared.environment[0].1).unwrap();
            assert!(!hooks.contains(&target.token));
            assert!(!hooks.contains(&target.terminal_id));
        }
        for source in ["PreInvocation", "Stop"] {
            let workers: Vec<_> = [(&first, ROOT_A), (&second, ROOT_B)]
                .into_iter()
                .map(|(prepared, id)| {
                    let args = arguments(&prepared.environment[0].1, source).unwrap();
                    let bytes = serde_json::to_vec(&input(&store.0, id)).unwrap();
                    std::thread::spawn(move || run_hook_helper(args, bytes.as_slice()).unwrap())
                })
                .collect();
            let a = recv_a.recv_timeout(Duration::from_secs(2)).unwrap();
            let b = recv_b.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(a.native_id, ROOT_A);
            assert_eq!(b.native_id, ROOT_B);
            assert_eq!(a.source.as_deref(), Some(source));
            assert_eq!(b.source.as_deref(), Some(source));
            for (index, worker) in workers.into_iter().enumerate() {
                let response = worker.join().unwrap();
                if index == 0 && source == "PreInvocation" {
                    assert_eq!(
                        response.unwrap()["injectSteps"][0]["systemMessage"]["systemMessage"],
                        crate::terminal::notifications::MAIL_CONTEXT
                    );
                } else {
                    assert!(response.is_none());
                }
            }
        }
        let mut question = input(&store.0, ROOT_A);
        question["toolCall"] = serde_json::json!({"name":"ask_question","args":{}});
        let args = arguments(&first.environment[0].1, "PreToolUse").unwrap();
        let bytes = serde_json::to_vec(&question).unwrap();
        run_hook_helper(args, bytes.as_slice()).unwrap();
        let a = recv_a.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(a.source.as_deref(), Some("PreToolUse"));
        assert_eq!(a.activity.unwrap().state, ActivityState::Waiting);

        assert!(recv_a.try_recv().is_err());
        assert!(recv_b.try_recv().is_err());
        let resource = first.bridge.resource_dir.clone();
        drop(first);
        assert!(!resource.exists());
        assert!(arguments("", "Stop").is_none());
        assert!(arguments(&second.environment[0].1, "PostToolUse").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn isolated_first_turn_uses_only_private_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("antigravity-cli");
        let config = dir.path().join("config");
        let helper = Path::new("test helper");
        install_private_hooks(&store, helper).unwrap();
        let path = config.join("hooks.json");
        let saved = std::fs::read(&path).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&saved).unwrap(),
            hook_definitions(helper)
        );
        assert!(!config.join("plugins").exists());
        assert!(install_private_hooks(&store, Path::new("other")).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        std::fs::remove_dir_all(&config).unwrap();
        std::fs::create_dir(&store).unwrap();
        std::os::unix::fs::symlink(&store, &config).unwrap();
        assert!(install_private_hooks(&store, helper).is_err());
        assert!(!store.join("hooks.json").exists());
    }

    #[test]
    fn plugin_install_preserves_user_configuration_and_other_packages() {
        let store = Store::new();
        let settings = store.0.join("settings.json");
        let config = store.0.with_file_name("config");
        let other = config.join("plugins/user-plugin");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            &settings,
            br#"{"hooks":{"user":{"enabled":false}},"model":"user-model"}"#,
        )
        .unwrap();
        std::fs::write(other.join("hooks.json"), b"user hooks").unwrap();
        let legacy = store.0.join("plugins").join(PLUGIN);
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(
            legacy.join(".noending-managed"),
            b"noending-terminal-identity-v1\n",
        )
        .unwrap();
        std::fs::write(legacy.join("hooks.json"), b"old managed hooks").unwrap();
        let before = std::fs::read(&settings).unwrap();
        install_plugin(&store.0, Path::new("first app")).unwrap();
        install_plugin(&store.0, Path::new("updated app")).unwrap();
        assert_eq!(std::fs::read(&settings).unwrap(), before);
        assert!(!legacy.exists());
        assert_eq!(
            std::fs::read(other.join("hooks.json")).unwrap(),
            b"user hooks"
        );
        let plugin = config.join("plugins").join(PLUGIN);
        let hooks: serde_json::Value =
            serde_json::from_slice(&std::fs::read(plugin.join("hooks.json")).unwrap()).unwrap();
        assert!(hooks[PLUGIN]["PreInvocation"][0]["command"].is_string());
        assert!(hooks[PLUGIN]["PreToolUse"][0]["matcher"].is_string());
        assert!(hooks[PLUGIN]["PreToolUse"][0]["hooks"][0]["command"].is_string());
        assert!(hooks[PLUGIN]["Stop"][0]["command"].is_string());
        std::fs::remove_file(plugin.join(".noending-managed")).unwrap();
        let before = std::fs::read(plugin.join("hooks.json")).unwrap();
        assert!(install_plugin(&store.0, Path::new("third app")).is_err());
        assert_eq!(std::fs::read(plugin.join("hooks.json")).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn hooks_outside_noending_return_neutral_json_without_launching_the_app() {
        for source in ["PreInvocation", "PreToolUse", "Stop"] {
            // A shell executable would fail if invoked with our helper flag.
            let result = std::process::Command::new("/bin/sh")
                .args(["-c", &command(Path::new("/bin/sh"), source)])
                .env_remove(ENVIRONMENT)
                .output()
                .unwrap();
            assert!(result.status.success());
            let output: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
            if source == "Stop" {
                assert_eq!(output, serde_json::json!({"decision":"stop"}));
            } else if source == "PreToolUse" {
                assert_eq!(output, serde_json::json!({"decision":"allow"}));
            } else {
                assert_eq!(output, serde_json::json!({}));
            }
        }
    }
}
