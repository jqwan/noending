//! Per-call evidence for system terminals. Managed daemons can
//! multiplex threads, so neither the parent PID nor its cwd is an identity.
use super::*;
use crate::external_session::turn::{live_turn, pending};
pub(in crate::external_session) use crate::external_session::turn::{
    missing_turn, record_timeout, Turn,
};
use crate::{
    domain::{AgentTool, Session},
    storage::Db,
};
use std::os::unix::fs::MetadataExt;

extern "C" {
    fn noending_codex_runtime(pid: libc::pid_t) -> bool;
    fn noending_external_cli_cwd(
        pid: libc::pid_t,
        path: *mut libc::c_char,
        capacity: usize,
    ) -> bool;
    fn noending_external_cli_record(
        pid: libc::pid_t,
        dev: u64,
        ino: u64,
        reported: *mut libc::c_char,
        capacity: usize,
    ) -> bool;
}

pub(in crate::external_session) fn configured(host: ExternalHost) -> bool {
    if host == ExternalHost::Antigravity {
        return crate::platform::paths::resolve_antigravity_cli_dir().is_some_and(|p| p.is_dir())
            && crate::platform::exec_resolver::resolve_executable("agy").is_some();
    }
    if host != ExternalHost::Codex {
        return false;
    }
    crate::platform::paths::resolve_agent_data_dir(AgentTool::Codex).is_some_and(|root| {
        root.is_dir()
            && (root.join("packages/app-server-daemon").is_dir()
                || crate::platform::exec_resolver::resolve_executable("codex").is_some())
    })
}

fn denied() -> CliError {
    CliError::new(
        "session_access_required",
        "无法核验外部终端的实时会话、原生记录或所属项目，请在已接入的原生会话中重试。",
    )
}

// GUI workers may never fall back to the terminal verifier.
pub(super) fn standalone(host: ExternalHost, path: &Path) -> bool {
    let name = match host {
        ExternalHost::Codex => "codex",
        ExternalHost::Antigravity => "agy",
        _ => return false,
    };
    path.file_name().is_some_and(|n| n == name)
        && !path
            .ancestors()
            .any(|p| p.extension().is_some_and(|s| s.eq_ignore_ascii_case("app")))
}

fn signed_worker(host: ExternalHost, connector: &ProcessIdentity) -> Option<ProcessIdentity> {
    let worker = connector.parent()?;
    let path = process_path(&worker)?;
    let profile = spec(host)?;
    if !standalone(host, &path) || !paired_stdio(connector, &worker, profile) {
        return None;
    }
    let requirement = match host {
        ExternalHost::Codex if unsafe { noending_codex_runtime(worker.pid() as _) } => {
            profile.requirement(profile.workers.first()?)
        }
        ExternalHost::Antigravity if hardened_process(&worker).is_some() => {
            profile.requirement(&apps::ProcessSpec {
                identifier: "cli",
                executable: "agy",
            })
        }
        _ => return None,
    };
    if !signed_process(&worker, &path, &requirement) {
        return None;
    }
    Some(worker)
}

#[derive(Clone)]
struct Record {
    reported: PathBuf,
    path: PathBuf,
    dev: u64,
    ino: u64,
}

fn recording(worker: &ProcessIdentity, expected: &Path) -> Option<Record> {
    // A hard-linked transcript can have either spelling in macOS vnode
    // metadata. Pin the registered file, then verify the reported path against
    // its own admission and the session before dispatch.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(expected)
        .ok()?;
    let m = file.metadata().ok()?;
    if !m.is_file() || m.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let mut path = [0u8; libc::PATH_MAX as usize];
    if !unsafe {
        noending_external_cli_record(
            worker.pid() as _,
            m.dev(),
            m.ino(),
            path.as_mut_ptr().cast(),
            path.len(),
        )
    } || !worker.is_live()
    {
        return None;
    }
    let reported = std::ffi::CStr::from_bytes_until_nul(&path).ok()?;
    Some(Record {
        path: expected.into(),
        dev: m.dev(),
        ino: m.ino(),
        reported: PathBuf::from(std::ffi::OsStr::from_bytes(reported.to_bytes())),
    })
}

pub(in crate::external_session) struct Source {
    worker: ProcessIdentity,
    connector: ProcessIdentity,
    record: Record,
    cwd: PathBuf,
    proof: Turn,
}

impl Record {
    fn accepts(&self, home: &NoEndingHome, s: &Session) -> bool {
        admitted_path(home, s, &self.reported, &self.path)
    }

    fn open(&self) -> Option<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
            .ok()?;
        let m = file.metadata().ok()?;
        (m.is_file()
            && m.dev() == self.dev
            && m.ino() == self.ino
            && m.uid() == unsafe { libc::geteuid() })
        .then_some(file)
    }
}

fn agy_cwd(worker: &ProcessIdentity) -> Option<PathBuf> {
    let mut buf = [0u8; libc::PATH_MAX as usize];
    if !unsafe { noending_external_cli_cwd(worker.pid() as _, buf.as_mut_ptr().cast(), buf.len()) }
    {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(
        std::ffi::CStr::from_bytes_until_nul(&buf).ok()?.to_bytes(),
    )))
}

impl Turn {
    fn host(&self) -> ExternalHost {
        match self {
            Self::Codex(_) => ExternalHost::Codex,
            Self::Antigravity { .. } => ExternalHost::Antigravity,
        }
    }

    fn record_path(&self, id: &str) -> Option<PathBuf> {
        use crate::{adapters, platform::paths};
        if Uuid::parse_str(id).ok()?.to_string() != id {
            return None;
        }
        match self {
            Self::Codex(_) => {
                let root = paths::resolve_agent_data_dir(AgentTool::Codex)?
                    .canonicalize()
                    .ok()?;
                let active = adapters::codex::native_handoff_head(&root, id).ok()??;
                (active.starts_with(root.join("sessions")) && active.canonicalize().ok()? == active)
                    .then_some(active)
            }
            Self::Antigravity { artifacts } => {
                let root = paths::resolve_antigravity_cli_dir()?.canonicalize().ok()?;
                if artifacts != &root.join("brain").join(id) {
                    return None;
                }
                let db = root.join("conversations").join(format!("{id}.db"));
                (db.canonicalize().ok()? == db && db.symlink_metadata().ok()?.nlink() == 1)
                    .then_some(db)
            }
        }
    }
    fn cwd(&self, record: &Record, id: &str, worker: &ProcessIdentity) -> CliResult<PathBuf> {
        let file = record.open().ok_or_else(pending)?;
        match self {
            Self::Codex(turn) => live_turn(file, id, turn),
            Self::Antigravity { .. } => agy_cwd(worker).ok_or_else(pending),
        }
    }
}

pub(super) fn verify(
    host: ExternalHost,
    connector: ProcessIdentity,
    thread: &str,
    proof: Turn,
) -> CliResult<Source> {
    if proof.host() != host {
        return Err(denied());
    }
    let worker = signed_worker(host, &connector).ok_or_else(denied)?;
    let path = proof.record_path(thread).ok_or_else(denied)?;
    let record = recording(&worker, &path).ok_or_else(denied)?;
    // agy writes conversation_summaries asynchronously, after opening
    // the conversation database. Never infer a root from a missing row.
    if host == ExternalHost::Antigravity
        && !path
            .parent()
            .and_then(Path::parent)
            .is_some_and(|root| crate::adapters::antigravity::is_root_conversation(root, thread))
    {
        return Err(pending());
    }
    let cwd = proof.cwd(&record, thread, &worker)?;
    Ok(Source {
        worker,
        connector,
        record,
        cwd,
        proof,
    })
}

// A resumed embedded terminal can share a writable head with the official
// store. Never accept an arbitrary hard link as the registered source.
fn matches_projection(home: &NoEndingHome, s: &Session, native: &Path) -> bool {
    admitted_path(home, s, Path::new(&s.source_path), native)
}

fn admitted_path(home: &NoEndingHome, s: &Session, stored: &Path, native: &Path) -> bool {
    if stored == native {
        return true;
    }
    if s.agent != AgentTool::Codex
        || !crate::terminal::native_history::same_transcript(stored, native)
    {
        return false;
    }
    let Some(Ok(admission)) =
        crate::terminal::isolated_transcript(&home.root.join("terminal-state"), stored)
    else {
        return false;
    };
    admission.accepts(s.agent, &s.root_native_session_id, s.cwd.as_deref())
        && s.project_id.as_ref() == Some(&admission.project)
        && admission
            .resume_session
            .as_ref()
            .is_none_or(|id| id == &s.id)
}

impl Source {
    pub(in crate::external_session) fn discover(&self, db: &Db, id: &str) -> CliResult<()> {
        let agent = self.proof.host().tool();
        if !db
            .list_ingest_sources()?
            .iter()
            .filter(|s| s.agent == agent)
            .flat_map(crate::adapters::source_discovery_roots)
            .any(|p| {
                p.canonicalize()
                    .is_ok_and(|root| self.record.path.starts_with(root))
            })
        {
            return Err(denied());
        }
        if db.find_session_by_root_native_id(agent, id)?.is_none() {
            crate::ingestion::reconcile_native(db, agent, id, self.record.path.to_str(), &|_| {})?;
        }
        Ok(())
    }
    pub(in crate::external_session) fn confirm(
        &self,
        home: &NoEndingHome,
        db: &Db,
        s: &Session,
    ) -> CliResult<()> {
        let id = &s.root_native_session_id;
        let cwd = self.cwd.canonicalize().map_err(|_| denied())?;
        let registered = db
            .get_workspace_path(s.workspace_path_id.as_deref().ok_or_else(denied)?)?
            .ok_or_else(denied)?;
        if s.agent != self.proof.host().tool()
            || s.project_id.as_ref() != Some(&registered.project_id)
            || Path::new(&registered.canonical_path)
                .canonicalize()
                .ok()
                .as_ref()
                != Some(&cwd)
            || s.cwd
                .as_ref()
                .and_then(|p| Path::new(p).canonicalize().ok())
                .as_ref()
                != Some(&cwd)
            || !matches_projection(home, s, &self.record.path)
            || !self.record.accepts(home, s)
            || !recording(&self.worker, &self.record.path).is_some_and(|now| {
                now.dev == self.record.dev && now.ino == self.record.ino && now.accepts(home, s)
            })
            || signed_worker(self.proof.host(), &self.connector).as_ref() != Some(&self.worker)
            || self.proof.cwd(&self.record, id, &self.worker).ok().as_ref() != Some(&self.cwd)
        {
            return Err(denied());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent, cli::service::Service, external_session::ExternalSessions,
        session_control::TerminalIdentity, workspace::wiring::WorkspaceLayer,
    };
    use std::sync::Arc;

    #[test]
    fn signed_desktop_paths_never_enter_cli_verification() {
        let host = ExternalHost::Codex;
        assert!(standalone(host, Path::new("/opt/bin/codex")));
        assert!(!standalone(
            host,
            Path::new("/Applications/ChatGPT.app/Contents/MacOS/codex")
        ));
        assert!(!standalone(
            ExternalHost::Antigravity,
            Path::new("/opt/bin/codex")
        ));
        assert!(!standalone(host, Path::new("/opt/bin/node")));
        assert!(signed_worker(host, &ProcessIdentity::current().unwrap()).is_none());
    }

    #[test]
    fn embedded_head_returns_to_the_same_native_session_only_with_its_admission() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(base.join("ne").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let id = Uuid::new_v4().to_string();
        let sid = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                &id,
                None,
                base.to_str(),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        let mut session = db.get_session(&sid).unwrap().unwrap();
        session.project_id = Some("project".into());
        let stage = home
            .root
            .join("terminal-state")
            .join(Uuid::new_v4().to_string());
        let layout = format!("sessions/2026/12/13/rollout-2026-12-13T05-00-00-{id}.jsonl");
        let stored = stage.join("home/.codex").join(&layout);
        let native = base.join(".codex").join(&layout);
        for path in [&native, &stored] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        fs::write(&stored, "shared").unwrap();
        fs::hard_link(&stored, &native).unwrap();
        session.source_path = stored.to_string_lossy().into_owned();
        assert!(!matches_projection(&home, &session, &native));
        let admission = json!({"agent":"codex","native_id":id,"source":stored,"cwd":base,"project":"project","resume_session":sid});
        fs::write(
            stage.join(".noending-transcript.json"),
            admission.to_string(),
        )
        .unwrap();
        assert!(matches_projection(&home, &session, &native));
        let writer = OpenOptions::new().append(true).open(&native).unwrap();
        let record = recording(&ProcessIdentity::current().unwrap(), &native).unwrap();
        assert!(record.accepts(&home, &session));
        let mut alias = record.clone();
        alias.reported = stored.clone();
        assert!(alias.accepts(&home, &session));
        assert!(record.open().is_some());
        drop(writer);
        let mut wrong = session.clone();
        wrong.project_id = Some("other".into());
        assert!(!matches_projection(&home, &wrong, &native));
        let outside = base.join("other.jsonl");
        fs::hard_link(&stored, &outside).unwrap();
        alias.reported = outside.clone();
        assert!(!alias.accepts(&home, &session));
        wrong.source_path = outside.to_string_lossy().into_owned();
        assert!(!matches_projection(&home, &wrong, &native));
        fs::remove_file(&native).unwrap();
        fs::write(&native, "replacement").unwrap();
        assert!(record.open().is_none());
        assert!(!matches_projection(&home, &session, &native));
    }

    #[test]
    fn three_verified_entries_share_the_project_scope_and_see_dismissals() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(base.join("ne").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let roots = crate::skills::Roots {
            home: base.join("user"),
            codex: base.join("user/.codex"),
            claude: base.join("user/.claude"),
            pi: base.join("user/.pi/agent"),
            dsh: base.join("user/.dsh"),
        };
        let db = Arc::new(Db::open(&home.db_path).unwrap());
        let layer = WorkspaceLayer::new(&home);
        agent::prepare_preset_profiles(&db, &home, &layer, &roots).unwrap();
        let work = base.join("ordinary");
        fs::create_dir(&work).unwrap();
        let project = layer
            .projection()
            .ensure_path_outcome(&db.write(), work.to_str().unwrap())
            .unwrap()
            .unwrap()
            .path
            .project_id;
        let team = agent::list_teams(&db, &home).unwrap().teams.pop().unwrap();
        let chief = team
            .positions
            .iter()
            .find(|p| p.kind == agent::TeamPositionKind::Chief)
            .unwrap();
        let owner = chief.members[0];
        let cwd = agent::directory(&home).join(owner.to_string());
        let path = crate::workspace::path_identity(cwd.to_str().unwrap());
        let id = Uuid::new_v4().to_string();
        let sid = db
            .upsert_logical_session_unchecked(
                AgentTool::Codex,
                &id,
                None,
                cwd.to_str(),
                Some(&path),
                None,
                None,
                None,
            )
            .unwrap()
            .0;
        let external = ExternalSessions::new(db.clone(), home.clone());
        let identity = TerminalIdentity {
            session_id: Some(sid.clone()),
            identity_revision: 1,
            agent_id: Some(owner),
            launch_agent_id: Some(owner),
        };
        let embedded = Service::from_terminal_rpc(
            &home,
            db.clone(),
            "fixture".into(),
            Arc::new(move || Ok(identity.clone())),
        )
        .unwrap();
        let verify = |can_manage: bool| {
            let show = || {
                Command::SessionPermissions(crate::cli::authority::Permissions {
                    project: Some(project.clone()),
                    task: None,
                })
            };
            let expect = |r: CliResult<Value>| {
                let rights = r.unwrap();
                assert_eq!(rights["project"]["read_history"], true);
                assert_eq!(rights["project"]["manage"], can_manage);
            };
            expect(embedded.dispatch(show()));
            for cli in [false, true] {
                let s = external
                    .resolve_native_session(ExternalHost::Codex, id.clone(), cli)
                    .unwrap();
                assert_eq!(s.id, sid);
                expect(external.dispatch(
                    &home,
                    s.id,
                    show(),
                    None,
                    &mut false,
                    || {},
                    &|_| unreachable!(),
                ));
            }
        };
        verify(true);
        let team = agent::change_team(
            &db,
            &home,
            team.version,
            agent::TeamEdit::Dismiss {
                agent_id: owner,
                position_id: chief.role.version.id.parse().unwrap(),
            },
        )
        .unwrap();
        // Dismissal removes management but preserves ordinary project history.
        assert!(team.member_ids.contains(&owner));
        verify(false);
        // Execution by task ID remains available on all three transports.
        // Replaying the same request on another entry must not duplicate it.
        use crate::workspace::{task_items, workstream};
        let task =
            workstream::create_workstream(&db, "known task", "", std::slice::from_ref(&project))
                .unwrap();
        let item = task_items::create(
            &db,
            &task.id,
            task_items::CreateItem {
                title: "review".into(),
                description: None,
            },
        )
        .unwrap();
        let note = |text: &str| Command::AppendTaskItemNote {
            task: task.id.clone(),
            item_id: item.id.clone(),
            text: text.into(),
        };
        embedded
            .dispatch(Command::ExecuteOnce {
                request_id: "embedded".into(),
                command: Box::new(note("embedded")),
            })
            .unwrap();
        for (cli, entry) in [(false, "embedded"), (false, "desktop"), (true, "external")] {
            let s = external
                .resolve_native_session(ExternalHost::Codex, id.clone(), cli)
                .unwrap();
            external
                .dispatch(
                    &home,
                    s.id,
                    note(entry),
                    Some(entry),
                    &mut false,
                    || {},
                    &|_| unreachable!(),
                )
                .unwrap();
        }
        let saved = task_items::list(&db, &task.id).unwrap().pop().unwrap();
        assert_eq!(saved.details.len(), 3);
        for (entry, detail) in ["embedded", "desktop", "external"]
            .iter()
            .zip(saved.details)
        {
            assert!(detail.contains(&sid) && detail.ends_with(entry), "{detail}");
        }
        verify(false);
        assert!(external
            .resolve_native_session(ExternalHost::Antigravity, id, true)
            .is_err());
    }
}
