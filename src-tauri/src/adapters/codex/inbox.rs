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
#[cfg(test)]
use std::fs::{self, File};
use std::{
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
    crate::platform::file_lock::writer_held(&root.join("thread-writer-locks"), thread)
        .map_err(|_| other("无法检查 Codex 会话占用状态，已暂停续接"))
}

impl Writer {
    pub(crate) fn detect(root: &Path, id: &str) -> Result<Option<Self>> {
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
        let mismatch = || other("外部 Codex 占用了同名线程，但当前转录不一致。请刷新会话");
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
            .ok_or_else(|| other("目标会话不存在"))?;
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

    fn program(&self, db: &Db) -> Result<Option<PathBuf>> {
        let configured = db
            .get_installation(AgentTool::Codex)?
            .map(|i| PathBuf::from(i.executable_path))
            .filter(|p| p.is_file());
        if let Some(cli) = configured
            .or_else(|| exec_resolver::resolve_executable("codex"))
            .filter(|p| self.supports_queue(p))
        {
            return Ok(Some(cli));
        }
        #[cfg(target_os = "macos")]
        if let Some(cli) = crate::external_session::native_desktop::bundled_codex_cli()
            .filter(|p| self.supports_queue(p))
        {
            return Ok(Some(cli));
        }
        Ok(None)
    }

    pub(crate) fn remind(
        &self,
        db: &Db,
        session: &str,
        still_eligible: impl FnOnce() -> bool,
    ) -> Result<()> {
        let cli = self
            .program(db)?
            .ok_or_else(|| other("未找到支持 queue 的 Codex。来信仍未读"))?;
        self.current_source(db, session)?;
        if !still_eligible() {
            return Ok(());
        }
        self.run_queue(&cli, None, None)
    }

    /// Only Ok(false) may be retried, after rediscovering the writer. Ok(true)
    /// also covers an arrival read in the meantime. Never retry a queue error.
    pub(crate) fn remind_when_idle(
        &self,
        db: &Db,
        session: &str,
        still_eligible: impl FnOnce() -> bool,
    ) -> Result<bool> {
        self.automatic_when_idle(db, session, None, still_eligible, || Ok(()))
    }

    pub(crate) fn automatic_when_idle(
        &self,
        db: &Db,
        session: &str,
        prompt: Option<&str>,
        still_eligible: impl FnOnce() -> bool,
        claim: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        #[cfg(any(target_os = "macos", windows))]
        {
            let socket = self.root.join("app-server-control/app-server-control.sock");
            if socket.exists() {
                use super::events::{Destination, Turn};
                let path = self.current_source(db, session)?;
                let source = StableFile::open(&path)?;
                if !held(&self.root, self.thread)? || !can_queue(&source, is_compressed(&path))? {
                    return Ok(false);
                }
                // A newly resumed daemon takes the writer lock before publishing
                // its thread. Give it a chance to finish loading before deciding
                // the owner is a different (e.g. stdio) host.
                #[cfg(windows)]
                let cli = db
                    .get_installation(AgentTool::Codex)?
                    .map(|i| PathBuf::from(i.executable_path))
                    .or_else(|| exec_resolver::resolve_executable("codex"))
                    .unwrap_or_default();
                let prepare = || {
                    Turn::prepare(
                        #[cfg(target_os = "macos")]
                        &socket,
                        #[cfg(windows)]
                        super::events::windows::Endpoint::Shared(&socket, &cli),
                        &self.root,
                        self.thread,
                        &path,
                    )
                };
                let mut route = prepare();
                if matches!(route, Destination::Unavailable) {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    if !held(&self.root, self.thread)? || source.validate().is_err() {
                        return Ok(false);
                    }
                    route = prepare();
                }
                match route {
                    Destination::Ready(client) => {
                        if !still_eligible() {
                            return Ok(true);
                        }
                        claim()?;
                        if self.current_source(db, session)? != path
                            || source.validate().is_err()
                            || !held(&self.root, self.thread)?
                        {
                            return Ok(false);
                        }
                        client.submit()?;
                        return Ok(true);
                    }
                    Destination::Waiting => return Ok(false),
                    // A closed stdio host (e.g. desktop ChatGPT) isn't a client of this daemon.
                    Destination::Unavailable => {}
                }
            }
        }
        // A scheduled wake needs the post-claim checks even on a queue-only
        // host. The schedule body stays in NoEnding.
        self.queue_when_idle(
            db,
            session,
            prompt.map(|_| INCOMING_MAIL_REMINDER),
            still_eligible,
            claim,
            || Ok(true),
        )
    }

    pub(crate) fn schedule_when_idle(
        &self,
        db: &Db,
        session: &str,
        prompt: &str,
        claim: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        self.queue_when_idle(db, session, Some(prompt), || true, claim, || Ok(true))
    }

    pub(crate) fn queue_when_idle(
        &self,
        db: &Db,
        session: &str,
        prompt: Option<&str>,
        still_eligible: impl FnOnce() -> bool,
        claim: impl FnOnce() -> Result<()>,
        before_queue: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        let path = self.current_source(db, session)?;
        let source = StableFile::open(&path)?;
        if !held(&self.root, self.thread)? || !can_queue(&source, is_compressed(&path))? {
            return Ok(false);
        }

        // The capability probe may take seconds. Recheck the arrival and
        // reject a changed head, archive, new turn or closed writer before queue.
        let Some(cli) = self.program(db)? else {
            return if prompt.is_some() {
                Ok(false)
            } else {
                Err(other("未找到支持 queue 的 Codex。来信仍未读"))
            };
        };
        if !still_eligible() {
            return Ok(true);
        }
        if self.current_source(db, session)? != path
            || source.validate().is_err()
            || !held(&self.root, self.thread)?
        {
            return Ok(false);
        }
        // Never pass arbitrary text to a Windows batch script. Preserve the
        // fixed notice for older CLI wrappers but defer unsupported schedules.
        #[cfg(windows)]
        let entry = if prompt.is_some_and(|text| text != INCOMING_MAIL_REMINDER)
            && !cli
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            let Some(pair) = exec_resolver::npm_entry(&cli) else {
                return Ok(false);
            };
            Some(pair)
        } else {
            None
        };
        claim()?;
        // SQLite can have been busy. Recheck after recording the claim too.
        if prompt.is_some()
            && (self.current_source(db, session)? != path
                || source.validate().is_err()
                || !held(&self.root, self.thread)?)
        {
            return Ok(false);
        }
        if !before_queue()? {
            return Ok(false);
        }
        #[cfg(windows)]
        if let Some((node, script)) = entry {
            self.run_queue(&node, Some(&script), prompt)?;
            return Ok(true);
        }
        self.run_queue(&cli, None, prompt)?;
        Ok(true)
    }

    fn run_queue(&self, cli: &Path, script: Option<&Path>, prompt: Option<&str>) -> Result<()> {
        let root = self
            .root
            .to_str()
            .ok_or_else(|| other("Codex 数据目录无效"))?;
        let id = self.thread.to_string();
        // Mail can only supply the fixed notice. No --resume and no second
        // launch on an uncertain result, even if the owner exits mid-call.
        let mut args = Vec::new();
        if let Some(path) = script {
            args.push(path.to_str().ok_or_else(|| other("Codex 启动路径无效"))?);
        }
        args.extend(["queue", "--thread", &id]);
        let body = prompt.unwrap_or(INCOMING_MAIL_REMINDER);
        let escaped;
        if body.starts_with('-') {
            escaped = format!("--message={body}");
            args.push(&escaped);
        } else {
            args.extend(["--message", body]);
        }
        let result =
            exec_runner::run_with_env(cli, &args, Some(&self.root), 8, &[("CODEX_HOME", root)]);
        match result {
            Ok(out) if out.success => Ok(()),
            Ok(out) if out.exit_code.is_some() => Err(other("外部 Codex 未接受消息，请检查原会话")),
            _ => Err(other("无法确认外部 Codex 是否已收到消息，请检查原会话")),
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
    fn verified_writer_queues_only_wakes_for_automation_and_preserves_direct_input() {
        // Use a separate test process so other tests never see our CODEX_HOME.
        const CHILD: &str = "NE_TEST_CODEX_MAIL_FIXTURE";
        let Some(folder) = std::env::var_os(CHILD) else {
            let temp = tempfile::tempdir().unwrap();
            // Use a physical, non-verbatim CODEX_HOME for the Windows Node process.
            let root = paths::normalize_external_path(&temp.path().canonicalize().unwrap());
            let case = "adapters::codex::inbox::tests::verified_writer_queues_only_wakes_for_automation_and_preserves_direct_input";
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
                    spawn: &|_, _| Err(other("reached isolated spawn")),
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
            "【唤醒】"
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
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 10);
        fs::remove_file(tool.join("reject")).unwrap();
        fs::remove_file(&log).unwrap();
        let reserved = std::cell::Cell::new(0);
        let schedule = |text: &str| {
            registry
                .external_delivery(&db, &home, &s, |writer| {
                    writer.schedule_when_idle(&db, &s, text, || {
                        reserved.set(reserved.get() + 1);
                        Ok(())
                    })
                })
                .unwrap()
        };
        use std::io::Write;
        let mark = |kind: &str| {
            let mut file = File::options().append(true).open(&source).unwrap();
            writeln!(
                file,
                "{}",
                serde_json::json!({"type":"event_msg","payload":{"type":kind,"turn_id":"busy"}})
            )
            .unwrap();
        };
        let text = "检查 $HOME 和 '引号' & %PATH%";
        mark("task_started");
        assert_eq!(schedule(text), Some(false));
        assert!(!log.exists());
        assert_eq!(reserved.get(), 0);
        mark("task_complete");
        let writer = loaded(&db.get_session(&s).unwrap().unwrap())
            .unwrap()
            .unwrap();
        assert!(writer
            .automatic_when_idle(&db, &s, Some("private schedule"), || true, || Ok(()))
            .unwrap());
        assert_eq!(
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            expected
        );
        fs::remove_file(&log).unwrap();
        #[cfg(unix)]
        {
            assert_eq!(schedule(text), Some(true));
            assert_eq!(reserved.get(), 1);
            let entries = fs::read_to_string(&log).unwrap();
            let request = |body: &str| format!("queue\n--thread\n{id}\n--message\n{body}\n");
            assert_eq!(entries, request(text));
            // A new turn may have started during the SQLite claim itself.
            assert!(!writer
                .schedule_when_idle(&db, &s, text, || {
                    mark("task_started");
                    Ok(())
                })
                .unwrap());
            assert_eq!(fs::read_to_string(&log).unwrap(), entries);
        }
        #[cfg(windows)]
        {
            // No arbitrary prompt through a non-npm .cmd shim.
            assert_eq!(schedule(text), Some(false));
            assert!(!log.exists());
            assert_eq!(reserved.get(), 0);
            let js = root.join(r"node_modules\@openai\codex\bin\codex.js");
            fs::create_dir_all(js.parent().unwrap()).unwrap();
            fs::write(
                &js,
                r#"if (process.argv[2] === '--help') {
  console.log('queue message');
} else {
  require('fs').writeFileSync('arguments', JSON.stringify(process.argv.slice(2)));
}"#,
            )
            .unwrap();
            fs::write(
                root.join("codex.cmd"),
                r#"@echo off
if "%~1"=="--help" (echo queue message&exit /b 0)
"%_prog%" "%dp0%\node_modules\@openai\codex\bin\codex.js" %*"#,
            )
            .unwrap();
            // Check the actual Node entry independently of the batch shim.
            // Cold runtime startup on a hosted runner must not consume the
            // queue submission deadline. Never retry a submitted message.
            let (node, script) = exec_resolver::npm_entry(&root.join("codex.cmd")).unwrap();
            let probe = exec_runner::run(
                &node,
                &[script.to_str().unwrap(), "--help"],
                Some(&tool),
                30,
            )
            .unwrap();
            assert!(
                probe.success && probe.stdout.trim() == "queue message",
                "npm fixture failed to start via {node:?}: {probe:?}"
            );
            assert!(!log.exists());
            assert_eq!(schedule(text), Some(true));
            assert_eq!(reserved.get(), 1);
            assert_eq!(
                serde_json::from_slice::<Vec<String>>(&fs::read(&log).unwrap()).unwrap(),
                ["queue", "--thread", &id, "--message", text]
            );
        }
        assert!(registry.for_session(&s).is_none());
        drop(held);
        assert_eq!(schedule(text), None);

        assert!(!deliver().unwrap());
        assert!(launch()
            .unwrap_err()
            .to_string()
            .contains("reached isolated spawn"));
    }
}
