//! A loaded Codex thread keeps its native writer lock even between turns.
//! Only observe locks in the configured tool root. Never create or remove a
//! Codex lock, open another writer, or edit Codex's queue or rollout directly.
use super::{history, is_compressed, native_handoff_head};
use crate::{
    adapters::StableFile,
    domain::{AgentTool, Session},
    error::{other, Result},
    platform::{exec_resolver, exec_runner, paths},
    storage::Db,
    terminal::notifications::INCOMING_MAIL_REMINDER,
};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) struct Writer {
    root: PathBuf,
    thread: Uuid,
}

pub(crate) fn loaded(session: &Session) -> Result<Option<Writer>> {
    if session.agent != AgentTool::Codex {
        return Ok(None);
    }
    let root = paths::resolve_agent_data_dir(AgentTool::Codex)
        .ok_or_else(|| other("无法确定 Codex 数据目录，已暂停续接"))?;
    Writer::detect(&root, &session.root_native_session_id)
}

fn held(root: &Path, thread: Uuid) -> Result<bool> {
    writer_lock_held(root, thread).map_err(|_| other("无法检查 Codex 会话占用状态，已暂停续接"))
}

fn writer_lock_held(root: &Path, thread: Uuid) -> io::Result<bool> {
    let dir = root.join("thread-writer-locks");
    let path = dir.join(format!("{thread}.lock"));
    for (path, directory) in [(&dir, true), (&path, false)] {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
            Ok(meta) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        return Err(io::Error::other("redirected Codex lock"));
                    }
                }
                if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
                    return Err(io::Error::other("unexpected Codex lock path"));
                }
            }
        }
    }
    let mut opts = File::options();
    opts.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let lock = match opts.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    // Existence alone is not evidence: abrupt exits can leave an empty file.
    match lock.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

impl Writer {
    fn detect(root: &Path, id: &str) -> Result<Option<Self>> {
        // Legacy exports can have non-Codex IDs. Never look up a name, a
        // filename version, or a path supplied by a transcript as a lock.
        let Ok(thread) = Uuid::parse_str(id) else {
            return Ok(None);
        };
        if !root.is_absolute() {
            return Err(other("无法确认 Codex 数据目录，已暂停续接"));
        }
        if !held(root, thread)? {
            return Ok(None);
        }
        Ok(Some(Self {
            root: root.to_owned(),
            thread,
        }))
    }

    fn check_source(&self, session: &Session) -> Result<PathBuf> {
        let id = self.thread.to_string();
        let root = self.root.canonicalize()?;
        let mismatch =
            || other("外部 Codex 占用了同名线程，但当前转录不一致。来信仍未读，请刷新会话");
        if session.agent != AgentTool::Codex
            || session.is_archived()
            || session.root_native_session_id != id
            || session.source_kind != "codex_rollout"
        {
            return Err(mismatch());
        }
        native_handoff_head(&root, &id)?
            .filter(|path| {
                path.canonicalize()
                    .is_ok_and(|p| p.starts_with(root.join("sessions")))
                    && history::same_path(Path::new(&session.source_path), path)
                    && history::header(path).ok().flatten().is_some_and(|meta| {
                        meta["id"].as_str().or_else(|| meta["session_id"].as_str()) == Some(&id)
                    })
            })
            .ok_or_else(mismatch)
    }

    fn current_source(&self, db: &Db, session: &str) -> Result<PathBuf> {
        let current = db
            .get_session(session)?
            .ok_or_else(|| other("收件会话不存在"))?;
        self.check_source(&current)
    }

    fn supports_queue(&self, cli: &Path) -> bool {
        cli.is_absolute()
            && exec_runner::run(cli, &["--help"], Some(&self.root), 4).is_ok_and(|out| {
                out.success
                    && out
                        .stdout
                        .lines()
                        .any(|line| line.split_whitespace().next() == Some("queue"))
            })
    }

    fn program(&self, db: &Db) -> Result<PathBuf> {
        let configured = db
            .get_installation(AgentTool::Codex)?
            .map(|i| PathBuf::from(i.executable_path))
            .filter(|p| p.is_file());
        if let Some(cli) = configured
            .or_else(|| exec_resolver::resolve_executable("codex"))
            .filter(|p| self.supports_queue(p))
        {
            return Ok(cli);
        }
        #[cfg(target_os = "macos")]
        if let Some(cli) = crate::external_session::native_desktop::bundled_codex_cli()
            .filter(|p| self.supports_queue(p))
        {
            return Ok(cli);
        }
        Err(other(
            "外部 Codex 正在使用此会话，未找到支持 queue 的 Codex。来信仍未读",
        ))
    }

    pub(crate) fn remind(
        &self,
        db: &Db,
        session: &str,
        still_eligible: impl FnOnce() -> bool,
    ) -> Result<()> {
        let cli = self.program(db)?;
        self.current_source(db, session)?;
        if !still_eligible() {
            return Ok(());
        }
        self.enqueue(&cli)
    }

    /// Only Ok(false) may be retried, after rediscovering the writer. Ok(true)
    /// also covers an arrival read in the meantime. Never retry a queue error.
    pub(crate) fn remind_when_idle(
        &self,
        db: &Db,
        session: &str,
        still_eligible: impl FnOnce() -> bool,
    ) -> Result<bool> {
        let path = self.current_source(db, session)?;
        let source = StableFile::open(&path)?;
        if !held(&self.root, self.thread)? || !can_queue(&source, is_compressed(&path))? {
            return Ok(false);
        }

        // The capability probe may take seconds. Recheck the arrival and
        // reject a changed head, archive, new turn or closed writer before queue.
        let cli = self.program(db)?;
        if !still_eligible() {
            return Ok(true);
        }
        if self.current_source(db, session)? != path
            || source.validate().is_err()
            || !held(&self.root, self.thread)?
        {
            return Ok(false);
        }
        self.enqueue(&cli)?;
        Ok(true)
    }

    fn enqueue(&self, cli: &Path) -> Result<()> {
        let root = self
            .root
            .to_str()
            .ok_or_else(|| other("Codex 数据目录无效"))?;
        let id = self.thread.to_string();
        // Queue only the fixed reminder. No --resume: if the writer closes
        // during delivery the existing thread can consume it when reopened.
        // Never retry a possibly accepted request or start a second process.
        let result = exec_runner::run_with_env(
            cli,
            &[
                "queue",
                "--thread",
                &id,
                "--message",
                INCOMING_MAIL_REMINDER,
            ],
            Some(&self.root),
            8,
            &[("CODEX_HOME", root)],
        );
        match result {
            Ok(out) if out.success => Ok(()),
            Ok(out) if out.exit_code.is_some() => {
                Err(other("外部 Codex 未接受来信提醒，请在原会话查信"))
            }
            _ => Err(other("无法确认外部 Codex 是否已收到提醒，请在原会话查信")),
        }
    }
}

// Read only the active rollout, never an inherited base or a stored message.
// A cut-off turn, a partial write or an unreadable event is not evidence of idle.
fn can_queue(source: &StableFile, compressed: bool) -> io::Result<bool> {
    const LIMIT: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    let mut file = &source.file;
    let whole = if compressed {
        // A cold rollout is not seekable. Never mistake a prefix for the tail.
        zstd::stream::read::Decoder::new(file)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Ok(false);
        }
        true
    } else {
        let size = source.observed.size;
        let start = size.saturating_sub(LIMIT);
        file.seek(SeekFrom::Start(start))?;
        file.take(size - start).read_to_end(&mut bytes)?;
        start == 0
    };
    Ok(turn_allows_queue(&bytes, whole))
}

fn turn_allows_queue(bytes: &[u8], whole: bool) -> bool {
    // Deserialize only the envelope and turn markers. Message text and tool
    // output (including mailbox responses) must never count as native events.
    #[derive(serde::Deserialize)]
    struct Row<'a> {
        r#type: &'a str,
        #[serde(borrow)]
        payload: Payload<'a>,
    }
    #[derive(serde::Deserialize)]
    struct Payload<'a> {
        r#type: Option<&'a str>,
        turn_id: Option<&'a str>,
    }

    if !bytes.ends_with(b"\n") {
        return false;
    }
    let mut lines = bytes.split(|b| *b == b'\n');
    if !whole {
        lines.next(); // The first line may start in the middle of a tool result.
    }
    let mut finished = std::collections::HashSet::new();
    for line in lines.rev().filter(|line| !line.trim_ascii().is_empty()) {
        let Ok(row) = serde_json::from_slice::<Row>(line) else {
            return false;
        };
        if row.r#type != "event_msg" {
            continue;
        }
        let turn = row.payload.turn_id;
        if turn == Some("") {
            return false;
        }
        match row.payload.r#type {
            Some("task_started" | "turn_started") => {
                return finished.contains(&turn);
            }
            Some(
                "task_complete" | "turn_complete" | "turn_completed" | "turn_aborted"
                | "task_aborted",
            ) => {
                // Legacy markers pair only with legacy markers. A delayed
                // completion without a matching ID cannot clear a newer turn.
                finished.insert(turn);
            }
            None => return false,
            _ => {}
        }
    }
    // A complete, verified legacy transcript without lifecycle events keeps
    // the original queue fallback. A bounded tail alone cannot establish that.
    !finished.is_empty() || whole
}

#[cfg(test)]
mod idle_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::Project,
        platform::{exec_resolver::AgentToolInstallation, file_lock},
        storage::{now, session_paths, workspace},
        terminal::TerminalRegistry,
        workspace::home::NoEndingHome,
    };

    #[test]
    fn only_a_live_lock_for_the_exact_thread_blocks_resume() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let id = Uuid::new_v4().to_string();
        let present = || Writer::detect(root, &id).unwrap().is_some();
        assert!(!present());
        let dir = root.join("thread-writer-locks");
        assert!(!dir.exists());
        fs::create_dir(&dir).unwrap();
        let lock = dir.join(format!("{id}.lock"));
        let writer = file_lock::exclusive(&lock).unwrap();
        assert!(present());
        assert!(Writer::detect(root, &Uuid::new_v4().to_string())
            .unwrap()
            .is_none());
        assert!(Writer::detect(root, "../foreign").unwrap().is_none());
        drop(writer);
        assert!(lock.is_file());
        assert!(!present());
        let writer = file_lock::exclusive(&lock).unwrap();
        assert!(present());
        drop(writer);
        fs::remove_file(&lock).unwrap();
        fs::create_dir(&lock).unwrap();
        assert!(Writer::detect(root, &id).is_err());
    }

    fn workspace_with_thread(
        home: &NoEndingHome,
        cli: &Path,
        project: &Path,
        source: &Path,
        id: &str,
    ) -> (Db, String) {
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let cwd = project.to_str().unwrap();
        db.upsert_project(&Project {
            id: "proj".into(),
            name: "Workspace".into(),
            git_id: None,
            name_customized: true,
            visibility: "normal".into(),
            created_at: now(),
            updated_at: now(),
        })
        .unwrap();
        let path = workspace::insert_workspace_path_conn(&db.write(), cwd, "proj").unwrap();
        let session = db
            .upsert_logical_session(
                AgentTool::Codex,
                id,
                Some(id),
                None,
                Some(cwd),
                None,
                None,
                Some(&now()),
                Some(&now()),
                "codex_rollout",
                source.to_str().unwrap(),
                &serde_json::json!({}),
            )
            .unwrap()
            .0;
        session_paths::attach_session_workspace_path_conn(&db.write(), &session, Some(&path))
            .unwrap();
        db.save_installation(&AgentToolInstallation {
            agent: AgentTool::Codex,
            executable_path: cli.to_str().unwrap().into(),
            version: None,
        })
        .unwrap();
        (db, session)
    }

    pub(super) fn fixture(root: &Path) -> (NoEndingHome, Db, String, String, PathBuf) {
        let tool = root.join("tool home");
        let project = root.join("work");
        let id = Uuid::new_v4().to_string();
        let dir = tool.join("sessions");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir(&project).unwrap();
        let source = dir.join(format!("rollout-2026-01-01T00-00-00-{id}.jsonl"));
        let meta = serde_json::json!({"type":"session_meta","ordinal":0,"timestamp":"2026-01-01T00:00:00Z",
            "payload":{"id":id,"session_id":id,"cwd":project,"timestamp":"2026-01-01T00:00:00Z"}});
        fs::write(&source, format!("{meta}\n")).unwrap();
        let home = NoEndingHome::new(root.join("home").to_str().unwrap(), None).unwrap();
        let cli = root.join(if cfg!(windows) { "codex.cmd" } else { "codex" });
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(
                &cli,
                r#"#!/bin/sh
if [ "$1" = --help ]; then echo '  queue  message'; exit; fi
printf '%s\n' "$@" >> "$CODEX_HOME/arguments"
if [ -f reject ]; then exit 2; fi
"#,
            )
            .unwrap();
            fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        }
        #[cfg(windows)]
        // Redirected cmd.exe output uses the current code page. Verify the
        // notice argument is present without encoding it in the log.
        fs::write(
            &cli,
            r#"@echo off
if "%~1"=="--help" (echo queue message&exit /b 0)
if "%~5"=="" exit /b 1
if not "%~6"=="" exit /b 1
>>arguments echo %~1
>>arguments echo %~2
>>arguments echo %~3
>>arguments echo %~4
>>arguments echo notice
if exist reject exit /b 2
exit /b 0
"#
            .replace('\n', "\r\n"),
        )
        .unwrap();
        let (db, s) = workspace_with_thread(&home, &cli, &project, &source, &id);
        (home, db, s, id, source)
    }

    #[test]
    fn external_mail_only_queues_a_fixed_notice_to_the_verified_writer() {
        // Use a separate test process so other tests never see our CODEX_HOME.
        const CHILD: &str = "NE_TEST_CODEX_MAIL_FIXTURE";
        let Some(folder) = std::env::var_os(CHILD) else {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let case = "adapters::codex::inbox::tests::external_mail_only_queues_a_fixed_notice_to_the_verified_writer";
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", case, "--nocapture"])
                .env(CHILD, &root)
                .env("CODEX_HOME", root.join("tool home"))
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        };
        let root = PathBuf::from(folder);
        let tool = root.join("tool home");
        assert_eq!(
            paths::resolve_agent_data_dir(AgentTool::Codex).unwrap(),
            tool
        );
        let (home, db, s, id, source) = fixture(&root);
        let registry = TerminalRegistry::new(None);
        let mail = db
            .mailbox_send(&s, None, "body never goes on argv")
            .unwrap();
        let deliver = || {
            registry.notify_external_writer(&db, &home, &s, Some(std::slice::from_ref(&mail.id)))
        };
        assert!(!deliver().unwrap());
        // A manual or scheduled launch can be prepared before the native app
        // loads the thread. Reject it at the spawn boundary even in that race.
        use crate::launcher::{EmbeddedSpawn, LaunchWorkspace, SessionLauncher};
        let workspace = LaunchWorkspace::from_home(&home);
        let mut prepared = SessionLauncher
            .prepare_resume_in(&db, &s, &workspace)
            .unwrap();
        prepared.embedded = true;
        let launch = || {
            SessionLauncher.launch_prepared_with_in(
                &db,
                &prepared,
                &workspace,
                |_| panic!("unexpected external spawn"),
                |_| panic!("unexpected desktop launch"),
                Some(&EmbeddedSpawn {
                    user_initiated: false,
                    reconnect: None,
                    registry: &registry,
                    spawn: |_, _| Err(other("reached isolated spawn")),
                }),
            )
        };
        fs::create_dir(tool.join("thread-writer-locks")).unwrap();
        let held =
            file_lock::exclusive(&tool.join(format!("thread-writer-locks/{id}.lock"))).unwrap();
        assert!(launch().unwrap_err().to_string().contains("外部 Codex"));
        assert!(deliver().unwrap());
        let log = tool.join("arguments");
        let notice = if cfg!(windows) {
            "notice"
        } else {
            "【来信提醒】"
        };
        let expected = ["queue", "--thread", &id, "--message", notice];
        assert_eq!(
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(db.mailbox_unread(&s).unwrap(), 1);
        assert!(registry.for_session(&s).is_none());
        let mut other = db.get_session(&s).unwrap().unwrap();
        let copy = root.join("work/copy.jsonl");
        fs::copy(&source, &copy).unwrap();
        other.source_path = copy.to_str().unwrap().into();
        assert!(loaded(&other)
            .unwrap()
            .unwrap()
            .check_source(&other)
            .is_err());
        fs::write(tool.join("reject"), "").unwrap();
        assert!(deliver().is_err());
        assert_eq!(db.mailbox_unread(&s).unwrap(), 1);
        db.mailbox_mark(&s, &mail.id, mail.revision, true).unwrap();
        db.mailbox_send(&s, None, "different arrival").unwrap();
        // The original arrival was read. Do not use the unrelated unread count.
        assert!(deliver().unwrap());
        assert_eq!(fs::read_to_string(log).unwrap().lines().count(), 10);
        drop(held);
        assert!(!deliver().unwrap());
        assert!(launch()
            .unwrap_err()
            .to_string()
            .contains("reached isolated spawn"));
    }
}
