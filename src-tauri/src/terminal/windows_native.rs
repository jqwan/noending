//! Decide which conversation a Windows CLI launch can claim before opening
//! anything reported by a hook. Only production adapter arguments are accepted.
use super::{
    identity::NativeIdentityEvent,
    transcript::{is_layout, same_directory},
};
use crate::{
    domain::AgentTool,
    error::{other, Result},
};
use std::{
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

pub(super) struct Selection {
    pub agent: AgentTool,
    pub root: PathBuf,
    pub cwd: PathBuf,
    expected: Option<String>,
    source: Option<PathBuf>,
    started: SystemTime,
}

fn canonical_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}

pub(super) fn same_path(left: &Path, right: &Path) -> bool {
    left.to_str()
        .zip(right.to_str())
        .is_some_and(|(a, b)| same_directory(a, b))
}

// Codex canonicalizes an explicit CODEX_HOME but resolves its built-in
// default through the Windows profile. Preserve that distinction. A test
// process must never fall back to the interactive user's known folders.
pub(super) fn codex_uses_profile(root: &Path, profile: Option<&Path>, disposable: bool) -> bool {
    !disposable && profile.is_some_and(|home| same_path(root, &home.join(".codex")))
}

// A prompt can itself contain a selector. Inspect only the arguments that
// precede the adapter's prompt delimiter, and never parse any prompt text.
fn selects(agent: AgentTool, args: &[String], id: Option<&str>, resume: bool) -> bool {
    use AgentTool::*;
    let mut args = args.iter().map(String::as_str).peekable();
    let mut selected = None;
    let codex_resume = agent == Codex && args.next_if_eq(&"resume").is_some();
    while let Some(arg) = args.next() {
        match (agent, arg) {
            (Antigravity, "--prompt-interactive") | (ClaudeCode | Codex, "--") => {
                if args.len() != 1 {
                    return false;
                }
                break;
            }
            (ClaudeCode, "--resume") if resume && selected.is_none() => selected = args.next(),
            (ClaudeCode, "--session-id") if !resume && selected.is_none() => selected = args.next(),
            (Antigravity, "--conversation") if resume && selected.is_none() => {
                selected = args.next()
            }
            (Codex, "--dangerously-bypass-approvals-and-sandbox")
            | (ClaudeCode | Antigravity, "--dangerously-skip-permissions")
            | (Antigravity, "--sandbox=false") => {}
            (Codex, "-m") | (ClaudeCode | Antigravity, "--model" | "--effort") => {
                if args
                    .next()
                    .is_none_or(|v| v.is_empty() || v.starts_with('-'))
                {
                    return false;
                }
            }
            (Codex, "-c") => {
                if !args
                    .next()
                    .is_some_and(|value| value.starts_with("model_reasoning_effort="))
                {
                    return false;
                }
            }
            (Codex, v) if codex_resume && selected.is_none() && canonical_id(v) => {
                selected = Some(v)
            }
            _ => return false,
        }
    }
    if agent == Codex && resume != codex_resume {
        return false;
    }
    match (agent, resume) {
        (ClaudeCode, _) | (Codex | Antigravity, true) => {
            id.is_some_and(canonical_id) && selected == id
        }
        (Codex | Antigravity, false) => selected.is_none() && id.is_none(),
        _ => false,
    }
}

impl Selection {
    pub fn new(
        agent: AgentTool,
        root: PathBuf,
        cwd: PathBuf,
        args: &[String],
        expected: Option<&str>,
        resume: Option<&str>,
    ) -> Result<Self> {
        let invalid = || other("无法核实内嵌终端的原生会话或续接记录。");
        if !root.is_absolute()
            || !cwd.is_absolute()
            || !selects(agent, args, expected, resume.is_some())
        {
            return Err(invalid());
        }
        let mut result = Self {
            agent,
            root,
            cwd,
            expected: expected.map(str::to_owned),
            source: None,
            started: SystemTime::now(),
        };
        if let Some(source) = resume {
            result.source = Some(
                result
                    .resolve(expected.ok_or_else(invalid)?, Path::new(source), false)
                    .ok_or_else(invalid)?,
            );
        }
        Ok(result)
    }

    pub fn resume(&self) -> Option<(&str, &Path)> {
        self.expected.as_deref().zip(self.source.as_deref())
    }

    pub fn accepts_birth(&self, created: SystemTime) -> bool {
        self.source.is_some() || created >= self.started
    }

    pub fn matches_cwd(&self, cwd: Option<&str>) -> bool {
        cwd.is_some_and(|path| same_path(Path::new(path), &self.cwd))
    }

    pub fn matches_id(&self, id: &str) -> bool {
        canonical_id(id) && self.expected.as_deref().is_none_or(|value| value == id)
    }

    pub fn source_for(&self, event: &NativeIdentityEvent) -> Option<PathBuf> {
        if !self.matches_id(&event.native_id) || !self.matches_cwd(event.cwd.as_deref()) {
            return None;
        }
        let source = self.resolve(
            &event.native_id,
            Path::new(event.source_path.as_deref()?),
            true,
        )?;
        if self
            .source
            .as_ref()
            .is_some_and(|expected| expected != &source)
        {
            return None;
        }
        Some(source)
    }

    // Never canonicalize a hook-supplied path. Reconstruct it under the pinned
    // store only after validating its exact layout, including the filename.
    fn resolve(&self, id: &str, path: &Path, hook: bool) -> Option<PathBuf> {
        if !path.is_absolute() {
            return None;
        }
        if self.agent == AgentTool::Antigravity {
            let db = self.root.join("conversations").join(format!("{id}.db"));
            if !hook {
                return same_path(path, &db).then_some(db);
            }
            let logs = self
                .root
                .join("brain")
                .join(id)
                .join(".system_generated/logs");
            return ["transcript.jsonl", "transcript_full.jsonl"]
                .iter()
                .any(|file| same_path(path, &logs.join(file)))
                .then_some(db);
        }
        let prefix = path
            .ancestors()
            .find(|ancestor| same_path(ancestor, &self.root))?;
        let relative = path.strip_prefix(prefix).ok()?;
        let simple = relative.components().all(|c| {
            let Component::Normal(name) = c else {
                return false;
            };
            name.to_str()
                .is_some_and(|s| !s.contains(':') && !s.ends_with([' ', '.']))
        });
        if !simple || !is_layout(relative, self.agent, id) {
            return None;
        }
        Some(self.root.join(relative))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AgentTool::{Antigravity, ClaudeCode, Codex};
    use crate::terminal::transcript::checked_transcript;

    const A: &str = "11223344-5555-6666-7777-88889999aaaa";
    const B: &str = "11223344-5555-6666-7777-88889999bbbb";

    fn event(root: &Path, id: &str, relative: &str) -> NativeIdentityEvent {
        NativeIdentityEvent {
            native_id: id.into(),
            cwd: Some(root.join("workspace").to_str().unwrap().into()),
            source_path: Some(root.join(relative).to_str().unwrap().into()),
            source: None,
            activity: None,
            input: None,
        }
    }

    fn selection(
        root: &Path,
        tool: AgentTool,
        args: &[&str],
        id: Option<&str>,
        source: Option<&str>,
    ) -> Result<Selection> {
        Selection::new(
            tool,
            root.into(),
            root.join("workspace"),
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            id,
            source,
        )
    }

    #[test]
    fn only_the_users_own_default_codex_store_can_use_profile_resolution() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".codex");
        let profile = Some(home.path());
        assert!(codex_uses_profile(&root, profile, false));
        assert!(!codex_uses_profile(&root, profile, true));
        assert!(!codex_uses_profile(&root, None, false));
        assert!(!codex_uses_profile(
            &home.path().join("custom"),
            profile,
            false
        ));
        assert!(!codex_uses_profile(
            &home.path().join("other/.codex"),
            profile,
            false
        ));
    }

    #[test]
    fn launch_selectors_match_exactly_one_conversation_and_ignore_prompt_text() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path();
        let claude = format!("projects/project-1/{A}.jsonl");
        let source = p.join(&claude);
        let new = selection(
            p,
            ClaudeCode,
            &["--session-id", A, "--", "--resume"],
            Some(A),
            None,
        )
        .unwrap();
        assert_eq!(new.source_for(&event(p, A, &claude)), Some(source.clone()));
        assert!(new.source_for(&event(p, B, &claude)).is_none());
        assert!(new
            .source_for(&event(p, A, &format!("projects/project-1/{B}.jsonl")))
            .is_none());
        let resume = selection(p, ClaudeCode, &["--resume", A], Some(A), source.to_str()).unwrap();
        assert_eq!(resume.resume(), Some((A, source.as_path())));
        assert!(resume
            .source_for(&event(p, A, &format!("projects/other/{A}.jsonl")))
            .is_none());
        for args in [
            &["--resume", B][..],
            &["--resume", A, "--resume", A],
            &["--session-id", A],
            &["--resume", A, "--fork-session"],
        ] {
            assert!(selection(p, ClaudeCode, args, Some(A), source.to_str()).is_err());
        }
        assert!(selection(p, ClaudeCode, &["--session-id", A], None, None).is_err());
        assert!(selection(p, Codex, &["resume", A], None, None).is_err());
        assert!(selection(p, Antigravity, &["--conversation", A], None, None).is_err());
        assert!(selection(p, AgentTool::Dsh, &[], None, None).is_err());
    }

    #[test]
    fn codex_requires_a_fresh_matching_rollout_and_pins_the_exact_resume_page() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path();
        let new = selection(p, Codex, &["-m", "gpt", "--", "resume"], None, None).unwrap();
        assert!(!new.accepts_birth(SystemTime::UNIX_EPOCH));
        assert!(new.accepts_birth(SystemTime::now()));
        let base = format!("sessions/2026/12/13/rollout-2026-12-13T00-00-00-{A}");
        let page = format!("{base}_{B}.jsonl");
        let ev = event(p, A, &page);
        assert_eq!(new.source_for(&ev), Some(p.join(&page)));
        let path = p.join(&page);
        let resume = selection(
            p,
            Codex,
            &["resume", "-m", "gpt", A, "--", "hello"],
            Some(A),
            path.to_str(),
        )
        .unwrap();
        assert!(resume.accepts_birth(SystemTime::UNIX_EPOCH));
        assert_eq!(resume.source_for(&ev), Some(path.clone()));
        assert!(resume
            .source_for(&event(p, A, &format!("{base}.jsonl")))
            .is_none());
        assert!(selection(p, Codex, &["resume", B], Some(A), path.to_str()).is_err());
        for file in [
            format!("{base}.jsonl:stream"),
            format!("{base}.jsonl.bak"),
            format!("other/{page}"),
            format!("../{page}"),
            page.replace("2026/12", "2026/15"),
        ] {
            assert!(new.source_for(&event(p, A, &file)).is_none());
        }
        let mut wrong = ev.clone();
        wrong.cwd = Some(p.join("neighbor").display().to_string());
        assert!(new.source_for(&wrong).is_none());
        assert!(new.source_for(&event(p, B, &page)).is_none());
        assert!(new.source_for(&event(p, "../../sibling", &page)).is_none());
    }

    #[test]
    fn antigravity_logs_map_only_to_the_cli_root_database() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path();
        let db = p.join(format!("conversations/{A}.db"));
        let launch = selection(
            p,
            Antigravity,
            &["--prompt-interactive", "--conversation"],
            None,
            None,
        )
        .unwrap();
        let resume =
            selection(p, Antigravity, &["--conversation", A], Some(A), db.to_str()).unwrap();
        for name in ["transcript.jsonl", "transcript_full.jsonl"] {
            let logs = format!("brain/{A}/.system_generated/logs/{name}");
            let hook = event(p, A, &logs);
            assert_eq!(resume.source_for(&hook), Some(db.clone()));
            assert_eq!(launch.source_for(&hook), Some(db.clone()));
            assert!(launch.source_for(&event(p, B, &logs)).is_none());
        }
        assert!(launch
            .source_for(&event(p, A, &format!("conversations/{A}.db")))
            .is_none());
        assert!(selection(
            p,
            Antigravity,
            &["--conversation", A],
            Some(A),
            p.join("ide/conversations").join(format!("{A}.db")).to_str()
        )
        .is_err());
    }

    #[test]
    fn native_headers_reject_different_ids_workspaces_and_internal_agents() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("head");
        let cwd = dir.path().to_str().unwrap();
        let validate = |tool, value: serde_json::Value| {
            std::fs::write(&path, value.to_string()).unwrap();
            checked_transcript(
                &std::fs::File::open(&path).unwrap(),
                tool,
                A,
                Some(cwd),
                &[],
                true,
            )
            .is_ok()
        };
        assert!(validate(
            Codex,
            json!({"type":"session_meta","payload":{"id":A,"cwd":cwd}})
        ));
        assert!(validate(ClaudeCode, json!({"sessionId":A,"cwd":cwd})));
        for payload in [
            json!({"id":B,"cwd":cwd}),
            json!({"id":A,"cwd":"other"}),
            json!({"id":A}),
            json!({"id":A,"cwd":cwd,"thread_source":"subagent"}),
        ] {
            assert!(!validate(
                Codex,
                json!({"type":"session_meta","payload":payload})
            ));
        }
        for line in [
            json!({"sessionId":B,"cwd":cwd}),
            json!({"sessionId":A,"cwd":"other"}),
            json!({"sessionId":A}),
            json!({"sessionId":A,"cwd":cwd,"isSidechain":true}),
        ] {
            assert!(!validate(ClaudeCode, line));
        }
    }
}
