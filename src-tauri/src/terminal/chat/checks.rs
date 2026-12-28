//! Recent exit results for direct check commands, never a verdict on a task.
//! Discard arguments, scripts, output and paths. No command is ever executed here.
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(in crate::terminal) struct Check {
    name: &'static str,
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<i32>,
}

const RECENT: usize = 6;
pub(super) fn push(checks: &mut Vec<Check>, check: Check) {
    if checks.len() == RECENT {
        checks.remove(0);
    }
    checks.push(check);
}

// Only these public labels leave the observer. Shell pipelines, nested
// interpreters, dry-runs and options displaying help aren't test evidence.
fn direct(input: &str) -> Option<&'static str> {
    if input.len() > 4096
        || !input
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" /_-.=:".contains(&b))
        || input.split_ascii_whitespace().any(|word| {
            matches!(
                word,
                "-h" | "--help"
                    | "--version"
                    | "--list"
                    | "--no-run"
                    | "--dry-run"
                    | "--collect-only"
                    | "--watch"
            )
        })
    {
        return None;
    }
    let words: Vec<_> = input.split_ascii_whitespace().collect();
    Some(match words.as_slice() {
        ["cargo", "test", ..] => "cargo test",
        ["cargo", "check", ..] => "cargo check",
        ["pnpm", "test", ..] => "pnpm test",
        ["npm", "test", ..] => "npm test",
        ["yarn", "test", ..] => "yarn test",
        ["pnpm", "exec", "vitest", "run", ..]
        | ["npx", "vitest", "run", ..]
        | ["vitest", "run", ..] => "vitest run",
        ["pnpm", "exec", "tsc", "--noEmit", ..]
        | ["npx", "tsc", "--noEmit", ..]
        | ["tsc", "--noEmit", ..] => "tsc --noEmit",
        ["go", "test", ..] => "go test",
        ["pytest", ..] | ["python" | "python3", "-m", "pytest", ..] => "pytest",
        ["swift", "test", ..] => "swift test",
        ["node", "--test", ..] => "node --test",
        _ => return None,
    })
}

pub(super) fn pi(label: &str, success: bool) -> Option<Check> {
    let name = direct(label)?;
    (name == label).then_some(Check {
        name,
        success,
        code: None,
    })
}

fn argv(command: &Value) -> Option<&'static str> {
    if let Some(line) = command.as_str() {
        return direct(line);
    }
    let parts = command.as_array()?;
    if parts.len() > 128 {
        return None;
    }
    let parts = parts
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [shell, "-lc" | "-c" | "-Command", line]
            if matches!(
                shell.rsplit(['/', '\\']).next()?,
                "sh" | "bash" | "zsh" | "powershell.exe" | "pwsh.exe"
            ) =>
        {
            direct(line)
        }
        _ if parts.iter().all(|part| !part.contains(' ')) => direct(&parts.join(" ")),
        _ => None,
    }
}

// The native exec_command result has a fixed preamble. Match it at byte zero,
// only up to Output:, never scan tool output or model prose for a status.
fn outcome(text: &str) -> Option<Outcome> {
    let mut lines = text.lines();
    let chunk = lines.next()?.strip_prefix("Chunk ID: ")?;
    if !(4..=32).contains(&chunk.len()) || !chunk.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let seconds: f64 = lines
        .next()?
        .strip_prefix("Wall time: ")?
        .strip_suffix(" seconds")?
        .parse()
        .ok()?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let status = lines.next()?;
    let result = if let Some(code) = status.strip_prefix("Process exited with code ") {
        Outcome::Exit(code.parse().ok()?)
    } else {
        Outcome::Waiting(
            status
                .strip_prefix("Process running with session ID ")?
                .parse()
                .ok()?,
        )
    };
    let line = lines.next()?;
    let output = if let Some(count) = line.strip_prefix("Original token count: ") {
        count.parse::<usize>().ok()?;
        lines.next()?
    } else {
        line
    };
    (output == "Output:").then_some(result)
}

enum Outcome {
    Exit(i64),
    Waiting(u64),
}

#[derive(Default)]
pub(super) struct CodexChecks {
    calls: HashMap<String, &'static str>,
    pending: HashMap<u64, &'static str>,
    complete: Vec<(String, Check)>,
}

impl CodexChecks {
    pub(super) fn results(&self) -> Vec<Check> {
        self.complete
            .iter()
            .map(|(_, check)| check.clone())
            .collect()
    }

    pub(super) fn observe(&mut self, event: (&str, &str), p: &Value) {
        let Some(id) = p["call_id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)
        else {
            return;
        };
        if self.complete.iter().any(|(prior, _)| prior == id) {
            return;
        }
        let (command, code) = match event {
            ("event_msg", "exec_command_begin") => (argv(&p["command"]), None),
            ("event_msg", "exec_command_end") => (argv(&p["command"]), p["exit_code"].as_i64()),
            ("response_item", "function_call")
                if matches!(
                    p["name"].as_str(),
                    Some("exec_command" | "shell_command" | "shell")
                ) =>
            {
                let Some(args) = p["arguments"]
                    .as_str()
                    .filter(|s| s.len() <= 8192)
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                else {
                    return;
                };
                (argv(&args["cmd"]).or_else(|| argv(&args["command"])), None)
            }
            ("response_item", "function_call") if p["name"] == "write_stdin" => {
                let Some(args) = p["arguments"]
                    .as_str()
                    .filter(|s| s.len() <= 1024)
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                else {
                    return;
                };
                let Some(session) = args["session_id"].as_u64() else {
                    return;
                };
                let name = self.pending.remove(&session);
                if args["chars"].as_str().unwrap_or_default() != "" {
                    return;
                }
                (name, None)
            }
            ("response_item", "function_call_output") => {
                if !self.calls.contains_key(id) {
                    return;
                }
                let output = &p["output"];
                let json;
                let result = if let Some(text) = output.as_str() {
                    if !text.starts_with('{') {
                        match outcome(text) {
                            Some(Outcome::Waiting(session)) => {
                                if let Some(name) = self.calls.remove(id) {
                                    if self.pending.len() < 32 {
                                        self.pending.insert(session, name);
                                    }
                                }
                                return;
                            }
                            Some(Outcome::Exit(code)) => return self.finish(id, code),
                            None => return,
                        }
                    }
                    let Ok(value) = serde_json::from_str::<Value>(text) else {
                        return;
                    };
                    json = value;
                    &json
                } else {
                    output
                };
                if !result["output"].is_string() {
                    return;
                }
                (None, result["metadata"]["exit_code"].as_i64())
            }
            _ => return,
        };
        if let Some(name) = command {
            if self.calls.len() >= 64 && !self.calls.contains_key(id) {
                return;
            }
            self.calls.insert(id.to_owned(), name);
        }
        if let Some(code) = code {
            self.finish(id, code);
        }
    }

    fn finish(&mut self, id: &str, code: i64) {
        let Ok(code) = i32::try_from(code) else {
            return;
        };
        let Some(name) = self.calls.remove(id) else {
            return;
        };
        if self.complete.len() == RECENT {
            self.complete.remove(0);
        }
        self.complete.push((
            id.to_owned(),
            Check {
                name,
                success: code == 0,
                code: Some(code),
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn require_a_structured_exit_for_the_exact_check_and_keep_only_public_labels() {
        let mut checks = CodexChecks::default();
        let input = json!({"call_id":"1","name":"exec_command","arguments":r#"{"cmd":"pnpm exec vitest run secret/path"}"#});
        checks.observe(("response_item", "function_call"), &input);
        for output in [
            json!({"call_id":"other","output":{"output":"x","metadata":{"exit_code":0}}}),
            json!({"call_id":"1","output":"exit_code: 0\nTest passed"}),
        ] {
            checks.observe(("response_item", "function_call_output"), &output);
        }
        assert!(checks.results().is_empty());
        checks.observe(
            ("response_item", "function_call_output"),
            &json!({"call_id":"1","output":{"output":"confidential","metadata":{"exit_code":1}}}),
        );
        checks.observe(
            ("event_msg", "exec_command_end"),
            &json!({"call_id":"1","command":["cargo","test"],"exit_code":0}),
        );
        checks.observe(("event_msg","exec_command_end"),
            &json!({"call_id":"2","command":["/bin/zsh","-lc","cargo test --locked"],"exit_code":0}));
        assert_eq!(
            serde_json::to_value(checks.results()).unwrap(),
            json!([{"name":"vitest run","code":1,"success":false},{"name":"cargo test","code":0,"success":true}])
        );
    }

    #[test]
    fn only_native_headers_for_a_known_call_can_set_an_outcome() {
        let mut checks = CodexChecks::default();
        let begin = json!({"call_id":"one","name":"exec_command","arguments":r#"{"cmd":"node --test example.test.cjs","login":false}"#});
        checks.observe(("response_item", "function_call"), &begin);
        let done = |id: &str, phase: &str| {
            json!({"call_id":id, "output":
            format!("Chunk ID: 9b6906\nWall time: 0.0000 seconds\nProcess {phase}\nOriginal token count: 34\nOutput:\nProcess exited with code 0\n")})
        };
        checks.observe(
            ("response_item", "function_call_output"),
            &done("one", "running with session ID 409"),
        );
        assert!(checks.results().is_empty());
        let poll = json!({"call_id":"two","name":"write_stdin","arguments":r#"{"session_id":409,"chars":""}"#});
        checks.observe(("response_item", "function_call"), &poll);
        checks.observe(
            ("response_item", "function_call_output"),
            &done("two", "exited with code 1"),
        );
        let result = checks.results();
        assert_eq!(result.len(), 1);
        assert!(!result[0].success);
        assert_eq!(result[0].code, Some(1));
        assert_eq!(result[0].name, "node --test");
    }

    #[test]
    fn ambiguous_commands_are_not_reported_and_history_is_bounded() {
        for cmd in [
            "cargo test || true",
            "cargo test --no-run",
            "cargo test\nexit 0",
            "echo cargo test",
            "unknown test",
            "pytest --collect-only",
            "npm test | tee log",
            "pnpm exec vitest run --help",
        ] {
            assert!(direct(cmd).is_none(), "{cmd}");
        }
        let mut list = Vec::new();
        assert!(pi("cargo test /secret", true).is_none());
        for n in 0..10 {
            push(&mut list, pi("pytest", n != 9).unwrap());
        }
        assert_eq!(list.len(), RECENT);
        assert!(!list[5].success);
    }
}
