//! Bounded handoff from the restricted PowerShell launcher. The report is
//! untrusted: it can suggest an endpoint, never authorize a connection.
use std::io::{Read, Seek};
use std::path::Path;

#[derive(Default)]
pub(super) struct Report {
    failures: u8,
    done: bool,
}

impl Report {
    pub(super) fn poll(
        &mut self,
        mut file: impl Read + Seek,
        logs: &Path,
        terminal: &str,
    ) -> Option<(u32, u16)> {
        if self.done {
            return None;
        }
        file.rewind().ok()?;
        let mut buf = String::new();
        file.take(256).read_to_string(&mut buf).ok()?;
        // A concurrent append may have published only part of a record.
        let (complete, _) = buf.rsplit_once('\n')?;
        for line in complete.lines().take(2).skip(self.failures as usize) {
            let parts: Vec<_> = line.split_ascii_whitespace().collect();
            match parts.as_slice() {
                ["ready", pid, port] => {
                    let pid = pid.parse::<u32>().ok()?;
                    let port = port.parse::<u16>().ok()?;
                    self.done = true;
                    return (pid != 0 && port != 0).then_some((pid, port));
                }
                ["fail", attempt, reason, elapsed, code, os] => {
                    let attempt = attempt.parse::<u8>().ok()?;
                    if attempt != self.failures + 1
                        || !matches!(
                            *reason,
                            "spawn" | "read" | "timeout" | "eof" | "address" | "exited" | "stop"
                        )
                    {
                        return None;
                    }
                    let elapsed_ms = elapsed.parse::<u32>().ok()?;
                    let exit_code = match *code {
                        "-" => None,
                        _ => Some(code.parse::<i32>().ok()?),
                    };
                    let os_error = os.parse::<i32>().ok()?;
                    self.failures = attempt;
                    self.done = attempt == 2 || *reason == "stop";
                    let at = chrono::Utc::now();
                    let _ = crate::diagnostic_log::append_record(
                        &logs.join("codex-startup"),
                        at.date_naive(),
                        &serde_json::json!({"at":at.to_rfc3339(),"terminal_id":terminal,
                            "attempt":attempt,"reason":reason,"elapsed_ms":elapsed_ms,
                            "exit_code":exit_code,"os_error":os_error}),
                    );
                    if self.done {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn codex_startup_only_logs_complete_allowlisted_failures_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = Report::default();
        let mut poll = |s: &str| state.poll(Cursor::new(s), dir.path(), "test");
        assert_eq!(poll("fail 1 token 10 1 0\n"), None);
        assert_eq!(poll("fail 1 read 10 1 0 secret\n"), None);
        assert_eq!(poll("fail 1 eof 22 1 10048"), None);
        assert!(!dir.path().join("codex-startup").exists());
        assert_eq!(poll("fail 1 eof 22 1 10048\nready 81 6"), None);
        assert_eq!(
            poll("fail 1 eof 22 1 10048\nready 81 62501\n"),
            Some((81, 62501))
        );
        assert_eq!(poll("fail 1 eof 22 1 10048\nready 92 60523\n"), None);
        let path = dir
            .path()
            .join("codex-startup")
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let log: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(log["reason"], "eof");
        assert_eq!(log["os_error"], 10048);
        assert_eq!(log["exit_code"], 1);
        assert_eq!(log["elapsed_ms"], 22);
    }

    #[test]
    fn codex_startup_rejects_invalid_or_ambiguous_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        for line in [
            "ready 0 123",
            "ready 5 0",
            "ready 5 65536",
            "ready 5 12 trailing",
            "fail 1 stop 400 - 0\nready 5 45",
            "fail 2 read 23 1 0\nready 3 23",
        ] {
            assert!(Report::default()
                .poll(Cursor::new(format!("{line}\n")), dir.path(), "test")
                .is_none());
        }
    }
}
