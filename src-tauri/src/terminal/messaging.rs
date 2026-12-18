//! Message submission is separate from raw xterm input. Never infer readiness
//! from terminal output. PTY writes confirm transport only, not agent tool acceptance.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDelivery {
    #[default]
    Queue,
    Steer,
}

/// Native default shortcuts, independent of asynchronous lifecycle snapshots.
/// Antigravity's Enter follows its saved preference; Alt+M selects the opposite.
pub(super) fn submit_key(
    agent: crate::domain::AgentTool,
    delivery: MessageDelivery,
    native_root: Option<&std::path::Path>,
) -> Result<&'static str, DeliveryError> {
    let settings = if agent == crate::domain::AgentTool::Antigravity {
        let path = native_root
            .map(std::path::Path::to_owned)
            .or_else(crate::platform::paths::resolve_antigravity_cli_dir)
            .ok_or_else(|| error("agent_settings_unavailable", "无法定位 Antigravity 配置"))?
            .join("settings.json");
        match std::fs::read(&path) {
            Ok(bytes) => {
                let payload = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
                Some(
                    serde_json::from_slice::<serde_json::Value>(payload).map_err(|_| {
                        error(
                            "agent_settings_unavailable",
                            "无法读取 Antigravity 排队设置",
                        )
                    })?,
                )
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => {
                return Err(error(
                    "agent_settings_unavailable",
                    "无法读取 Antigravity 排队设置",
                ))
            }
        }
    } else {
        None
    };
    native_submit_key(agent, delivery, cfg!(windows), settings.as_ref())
}
fn native_submit_key(
    agent: crate::domain::AgentTool,
    delivery: MessageDelivery,
    windows: bool,
    settings: Option<&serde_json::Value>,
) -> Result<&'static str, DeliveryError> {
    use crate::domain::AgentTool;
    let queue = matches!(delivery, MessageDelivery::Queue);
    Ok(match agent {
        AgentTool::Codex => {
            if queue {
                "\t"
            } else {
                "\r"
            }
        }
        AgentTool::ClaudeCode => {
            if queue {
                "\x18\r"
            } else {
                "\x18\x13"
            }
        }
        AgentTool::Pi => {
            if queue {
                if windows {
                    "\x11"
                } else {
                    "\x1b\r"
                }
            } else {
                "\r"
            }
        }
        AgentTool::Antigravity => {
            let enter_queues = match settings.and_then(|s| s.get("queuedMessages")) {
                None => true,
                Some(serde_json::Value::String(v)) if v == "queue" => true,
                Some(serde_json::Value::String(v)) if v == "send-immediately" => false,
                _ => {
                    return Err(error(
                        "agent_settings_unavailable",
                        "无法识别 Antigravity 排队设置",
                    ))
                }
            };
            if queue == enter_queues {
                "\r"
            } else {
                "\x1bm"
            }
        }
        _ => return Err(error("unsupported_agent", "此 运行工具 不支持终端消息投递")),
    })
}

#[derive(Debug)]
pub struct DeliveryError {
    pub code: &'static str,
    pub message: String,
}
pub(super) fn error(code: &'static str, message: impl ToString) -> DeliveryError {
    DeliveryError {
        code,
        message: message.to_string(),
    }
}
/// Replies to terminal protocol queries do not represent text in the editor.
/// Arrow/history keys and bracketed paste deliberately remain user input.
pub(super) fn terminal_reply(data: &[u8]) -> bool {
    if data.starts_with(b"\x1b]") && (data.ends_with(b"\x07") || data.ends_with(b"\x1b\\")) {
        return true;
    }
    let Some(body) = data.strip_prefix(b"\x1b[") else {
        return false;
    };
    let Some((&last, parameters)) = body.split_last() else {
        return false;
    };
    matches!(last, b'c' | b'n' | b'R' | b't' | b'I' | b'O')
        && parameters.iter().all(|byte| (0x20..=0x3f).contains(byte))
}

/// Accept one vertical xterm wheel report. Mask only Shift, Alt and Ctrl.
/// Clicks, drags, keyboard fallback and concatenated input remain manual.
pub(super) fn terminal_wheel(data: &[u8]) -> bool {
    let button = if let [0x1b, b'[', b'M', code @ 32..=255, 33..=255, 33..=255] = data {
        code - 32
    } else {
        let Some(fields) = data
            .strip_prefix(b"\x1b[<")
            .and_then(|s| s.strip_suffix(b"M"))
        else {
            return false;
        };
        let mut parts = fields.split(|b| *b == b';');
        let Some([a @ b'0'..=b'9', b @ b'0'..=b'9']) = parts.next() else {
            return false;
        };
        for _ in 0..2 {
            if !parts
                .next()
                .is_some_and(|s| (1..=5).contains(&s.len()) && s.iter().all(u8::is_ascii_digit))
            {
                return false;
            }
        }
        if parts.next().is_some() {
            return false;
        }
        (a - b'0') * 10 + (b - b'0')
    };
    matches!(button & !(4 | 8 | 16), 64 | 65)
}

/// Codex on ConPTY consumes LF as a key event and loses the line break.
/// A pasted CR represents a newline; keep the submit key outside the frame.
pub(super) fn paste_frame(agent: crate::domain::AgentTool, prompt: &str, windows: bool) -> String {
    let normalized;
    let text = if windows && agent == crate::domain::AgentTool::Codex && prompt.contains('\n') {
        normalized = prompt.replace("\r\n", "\r").replace('\n', "\r");
        &normalized
    } else {
        prompt
    };
    format!("\x1b[200~{text}\x1b[201~")
}

pub(super) fn reminder_submit_gap(agent: crate::domain::AgentTool) -> Option<std::time::Duration> {
    // On ConPTY, Codex's Windows key reader can receive pasted text as a key
    // burst. Allow a margin over its 120 ms suppression window for both
    // Tab (queue) and Enter (steer). Do not retry on a missing immediate
    // hook: queued prompts only fire UserPromptSubmit after the prior turn.
    (cfg!(windows) && agent == crate::domain::AgentTool::Codex)
        .then_some(std::time::Duration::from_millis(300))
}

/// Keep multi-key chords in separate terminal input events (Ink otherwise
/// treats a coalesced chord/paste as text). This is key framing, not a turn wait.
pub(super) fn write_submit(
    writer: &mut (impl std::io::Write + ?Sized),
    key: &str,
) -> std::io::Result<()> {
    if let Some(rest) = key.strip_prefix('\x18') {
        writer.write_all(b"\x18")?;
        writer.flush()?;
        std::thread::sleep(std::time::Duration::from_millis(50));
        writer.write_all(rest.as_bytes())?;
    } else {
        writer.write_all(key.as_bytes())?;
    }
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AgentTool::*;
    #[test]
    fn only_codex_on_conpty_converts_newlines_inside_the_paste() {
        let prompt = "第一行\n\n第二行\r\n第三行\r结尾";
        assert_eq!(
            paste_frame(Codex, prompt, true),
            "\x1b[200~第一行\r\r第二行\r第三行\r结尾\x1b[201~"
        );
        for (tool, windows) in [
            (Codex, false),
            (Pi, true),
            (ClaudeCode, true),
            (Antigravity, true),
        ] {
            assert_eq!(
                paste_frame(tool, prompt, windows),
                format!("\x1b[200~{prompt}\x1b[201~")
            );
        }
    }

    #[test]
    fn antigravity_reminders_follow_the_launched_terminal_store() {
        use MessageDelivery::*;
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let prefs = a.path().join("settings.json");
        std::fs::write(&prefs, r#"{"queuedMessages":"send-immediately"}"#).unwrap();
        assert_eq!(
            submit_key(Antigravity, Queue, Some(a.path())).unwrap(),
            "\x1bm"
        );
        assert_eq!(
            submit_key(Antigravity, Queue, Some(b.path())).unwrap(),
            "\r"
        );
        std::fs::write(&prefs, b"not json").unwrap();
        assert!(submit_key(Antigravity, Steer, Some(a.path())).is_err());
        assert_eq!(
            submit_key(Antigravity, Steer, Some(b.path())).unwrap(),
            "\x1bm"
        );
    }

    #[test]
    fn native_queue_and_steer_shortcuts_follow_platform_and_antigravity_preference() {
        use MessageDelivery::*;
        for (agent, queue, steer) in [
            (Codex, "\t", "\r"),
            (ClaudeCode, "\x18\r", "\x18\x13"),
            (Pi, "\x1b\r", "\r"),
            (Antigravity, "\r", "\x1bm"),
        ] {
            assert_eq!(native_submit_key(agent, Queue, false, None).unwrap(), queue);
            assert_eq!(native_submit_key(agent, Steer, false, None).unwrap(), steer);
        }
        assert_eq!(native_submit_key(Pi, Queue, true, None).unwrap(), "\x11");
        let immediate = serde_json::json!({"queuedMessages":"send-immediately"});
        assert_eq!(
            native_submit_key(Antigravity, Queue, true, Some(&immediate)).unwrap(),
            "\x1bm"
        );
        assert_eq!(
            native_submit_key(Antigravity, Steer, true, Some(&immediate)).unwrap(),
            "\r"
        );
        assert!(native_submit_key(
            Antigravity,
            Queue,
            false,
            Some(&serde_json::json!({"queuedMessages":"invalid"}))
        )
        .is_err());
    }
}
