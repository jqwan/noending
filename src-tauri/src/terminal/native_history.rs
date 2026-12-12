//! Share only the writable head. Codex ancestors are private prefix snapshots.
//! Original transcripts are never truncated or replaced. Tool indexes,
//! authentication and unrelated histories stay separate.
mod codex_pages;

use crate::{
    adapters::codex::{self, HistoryBase},
    domain::AgentTool,
    error::{other, Result},
};
use std::{
    ffi::{CStr, CString, OsStr},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path},
};

const CONFLICT: &str = "同一原生会话已有独立的历史记录，已保留两份记录。请先核对两端历史。";

fn name(value: &OsStr) -> Result<CString> {
    Ok(CString::new(value.as_bytes()).map_err(|_| other("会话记录文件名无效"))?)
}

// Pin every traversed directory. A tool can rename directories or substitute
// symlinks in its own private home while a desktop handoff is in progress.
fn open_at(dir: &File, name: &CStr, flags: i32) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn parent_at(root: &Path, path: &Path, create: bool) -> Result<(File, CString)> {
    let mut dir = File::open(root)?;
    let mut components = path.components().peekable();
    while let Some(Component::Normal(value)) = components.next() {
        let part = name(value)?;
        if components.peek().is_none() {
            return Ok((dir, part));
        }
        if create && unsafe { libc::mkdirat(dir.as_raw_fd(), part.as_ptr(), 0o700) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error.into());
            }
        }
        dir = open_at(&dir, &part, libc::O_RDONLY | libc::O_DIRECTORY)?;
    }
    Err(other("会话记录路径无效"))
}

fn same(a: &File, b: &File) -> Result<bool> {
    let (a, b) = (a.metadata()?, b.metadata()?);
    Ok(a.is_file() && b.is_file() && a.dev() == b.dev() && a.ino() == b.ino())
}

/// A host-published transcript may be indexed through its native or private name.
pub(crate) fn same_transcript(left: &Path, right: &Path) -> bool {
    left == right
        || match (fs::symlink_metadata(left), fs::symlink_metadata(right)) {
            (Ok(a), Ok(b)) => {
                a.is_file() && b.is_file() && a.dev() == b.dev() && a.ino() == b.ino()
            }
            _ => false,
        }
}

pub(super) fn require_admission(
    root: &Path,
    source: &Path,
    session: &crate::domain::Session,
) -> Result<()> {
    if let Some(issued) = super::isolation::isolated_transcript(root, source) {
        let issued = issued?;
        if !issued.accepts(
            session.agent,
            &session.root_native_session_id,
            session.cwd.as_deref(),
        ) || session.project_id.as_ref() != Some(&issued.project)
        {
            return Err(other("隔离转录与当前会话的身份或项目不一致。"));
        }
    }
    Ok(())
}

fn link(src: &File, a: &CStr, dst: &File, b: &CStr) -> io::Result<()> {
    if unsafe { libc::linkat(src.as_raw_fd(), a.as_ptr(), dst.as_raw_fd(), b.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn checked_transcript(
    file: &File,
    tool: AgentTool,
    id: &str,
    cwd: Option<&str>,
    previous: &[String],
) -> Result<Option<HistoryBase>> {
    if !file.metadata()?.is_file() {
        return Err(other("会话记录必须是普通文件。"));
    }
    let known_cwd = |value: &serde_json::Value| {
        value
            .as_str()
            .is_some_and(|raw| Some(raw) == cwd || previous.iter().any(|old| old == raw))
    };
    let mut reader = BufReader::new(file.take(4 * 1024 * 1024));
    let mut bytes = Vec::new();
    for _ in 0..32 {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        let Ok(line) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        if tool == AgentTool::Pi {
            if line["type"] == "session"
                && line["id"].as_str() == Some(id)
                && cwd.is_some()
                && known_cwd(&line["cwd"])
            {
                return Ok(None);
            }
            break;
        }
        if tool == AgentTool::Codex && line["type"] == "session_meta" {
            let meta = &line["payload"];
            if cwd.is_some() && meta.get("cwd").is_some_and(|v| !known_cwd(v)) {
                return Err(other("Codex 记录的工作目录与原会话不一致。"));
            }
            if meta["id"].as_str().or_else(|| meta["session_id"].as_str()) == Some(id) {
                let base: Option<HistoryBase> =
                    serde_json::from_value(meta["history_base"].clone())?;
                if let Some(base) = &base {
                    if line["ordinal"]
                        .as_u64()
                        .is_some_and(|n| n != base.end_ordinal_exclusive)
                    {
                        return Err(other("Codex 当前版本的起始序号与历史引用不一致。"));
                    }
                }
                return Ok(base);
            }
            break;
        }
        if tool == AgentTool::ClaudeCode {
            if let Some(session) = line["sessionId"].as_str() {
                if cwd.is_some() && line.get("cwd").is_some_and(|v| !known_cwd(v)) {
                    return Err(other("Claude Code 记录的工作目录与原会话不一致。"));
                }
                if session == id {
                    return Ok(None);
                }
                break;
            }
        }
    }
    Err(other("会话记录的原生 ID 与当前会话不符。"))
}

pub(crate) fn check_header(
    file: &File,
    tool: AgentTool,
    id: &str,
    cwd: Option<&str>,
    previous: &[String],
) -> Result<()> {
    checked_transcript(file, tool, id, cwd, previous).map(|_| ())
}

fn is_layout(path: &Path, tool: AgentTool, id: &str) -> bool {
    if uuid::Uuid::parse_str(id).is_err() {
        return false;
    }
    let parts: Vec<_> = path
        .components()
        .map(|c| c.as_os_str().to_str().unwrap_or(""))
        .collect();
    match (tool, parts.as_slice()) {
        (AgentTool::ClaudeCode, ["projects", project, file]) => {
            !project.is_empty() && *file == format!("{id}.jsonl")
        }
        (AgentTool::Codex, ["sessions", year, month, day, file]) => {
            chrono::NaiveDate::parse_from_str(&format!("{year}-{month}-{day}"), "%Y-%m-%d").is_ok()
                && simple_rollout(file, id)
        }
        (AgentTool::Codex, ["archived_sessions", file]) => simple_rollout(file, id),
        _ => false,
    }
}

pub(super) fn simple_rollout(file: &str, id: &str) -> bool {
    let Some(stem) = file
        .strip_prefix("rollout-")
        .and_then(|name| name.strip_suffix(".jsonl"))
    else {
        return false;
    };
    let Some((time, ids)) = stem.split_once(&format!("-{id}")) else {
        return false;
    };
    (ids.is_empty()
        || ids
            .strip_prefix('_')
            .is_some_and(|version| uuid::Uuid::parse_str(version).is_ok()))
        && chrono::NaiveDateTime::parse_from_str(time, "%Y-%m-%dT%H-%M-%S").is_ok()
}

fn private_location<'a>(private: &Path, source: &'a Path, tool: AgentTool) -> Option<&'a Path> {
    let mut parts = source.strip_prefix(private).ok()?.components();
    uuid::Uuid::parse_str(parts.next()?.as_os_str().to_str()?).ok()?;
    if parts.next()?.as_os_str() != "home" {
        return None;
    }
    let tool_dir = match tool {
        AgentTool::Codex => ".codex",
        AgentTool::ClaudeCode => ".claude",
        _ => return None,
    };
    if parts.next()?.as_os_str() != tool_dir {
        return None;
    }
    Some(parts.as_path())
}

enum Handoff<'a> {
    Pi(Option<&'a str>, &'a [String]),
    Resume(&'a Path),
    Publish,
}

fn share(
    from: &Path,
    src: &Path,
    to: &Path,
    dest: &Path,
    tool: AgentTool,
    id: &str,
    handoff: Handoff<'_>,
) -> Result<()> {
    let (sdir, sname) = parent_at(from, src, false)?;
    let source = open_at(&sdir, &sname, libc::O_RDONLY)?;
    let (cwd, previous) = match handoff {
        Handoff::Pi(cwd, previous) => (cwd, previous),
        _ => (None, &[] as &[String]),
    };
    let base = checked_transcript(&source, tool, id, cwd, previous)?;
    let (ddir, dname) = parent_at(to, dest, true)?;
    match open_at(&ddir, &dname, libc::O_RDONLY) {
        Ok(existing) => {
            return if same(&source, &existing)? {
                Ok(())
            } else {
                Err(other(CONFLICT))
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    if let Some(base) = base {
        let Handoff::Resume(root) = handoff else {
            return Err(other("桌面端缺少该 Codex 会话的历史版本，已保留隔离记录。"));
        };
        codex_pages::seed_prefixes(root, &from.join(src), id, &base, to)?;
    }
    // Stage and check the link before installing its public name: an untrusted
    // source may be replaced between openat and linkat. The random temporary
    // name is outside the host's rollout filename grammar.
    let staged = CString::new(format!(".noending-{}", uuid::Uuid::new_v4())).unwrap();
    link(&sdir, &sname, &ddir, &staged).map_err(|err| {
        if err.raw_os_error() == Some(libc::EXDEV) {
            other("这份会话记录与目标位于不同卷，无法共享同一份可写历史。两端文件均已保留。")
        } else {
            err.into()
        }
    })?;
    let publish = (|| {
        let copy = open_at(&ddir, &staged, libc::O_RDONLY)?;
        if !same(&source, &copy)? {
            return Err(other("会话记录在接续期间已更换，请重试。"));
        }
        match link(&ddir, &staged, &ddir, &dname) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if same(&source, &open_at(&ddir, &dname, libc::O_RDONLY)?)? {
                    Ok(())
                } else {
                    Err(other(CONFLICT))
                }
            }
            Err(e) => Err(e.into()),
        }
    })();
    unsafe {
        libc::unlinkat(ddir.as_raw_fd(), staged.as_ptr(), 0);
    }
    publish
}

fn pi_project_dir(cwd: &Path) -> Result<String> {
    let encoded = cwd
        .to_str()
        .ok_or_else(|| other("Pi 工作目录编码无效"))?
        .trim_start_matches('/')
        .replace(['/', '\\', ':'], "-");
    Ok(format!("--{encoded}--"))
}

/// Only accept names that seed() or seed_pi() would actually have installed.
/// This checks an unreported alias for omission, never for admission.
pub(crate) fn is_resume_seed(
    tool: AgentTool,
    id: &str,
    source: &Path,
    alias: &Path,
    cwd: &Path,
) -> bool {
    let root = match tool {
        AgentTool::Pi => {
            let base = Path::new("home/.pi/agent/sessions");
            let file = format!("{id}.jsonl");
            return uuid::Uuid::parse_str(id).is_ok()
                && (alias == base.join(&file)
                    || pi_project_dir(cwd).is_ok_and(|dir| alias == base.join(dir).join(&file)));
        }
        AgentTool::Codex => "home/.codex",
        AgentTool::ClaudeCode => "home/.claude",
        _ => return false,
    };
    alias
        .strip_prefix(root)
        .is_ok_and(|layout| is_layout(layout, tool, id) && source.ends_with(layout))
}

/// Pi supports project-local and custom transcript locations. Pin the selected
/// file, verify its native header, and expose only that inode in the new session store.
pub(super) fn seed_pi(
    db: &crate::storage::Db,
    home: &crate::workspace::home::NoEndingHome,
    session: &crate::domain::Session,
    target: &Path,
) -> Result<std::path::PathBuf> {
    let source = Path::new(&session.source_path);
    require_admission(&home.root.join("terminal-state"), source, session)?;
    let id = &session.root_native_session_id;
    if uuid::Uuid::parse_str(id).is_err()
        || !source.is_absolute()
        || source.extension() != Some(OsStr::new("jsonl"))
    {
        return Err(other("Pi 续接需要可核验的会话记录。"));
    }
    let parent = source
        .parent()
        .ok_or_else(|| other("Pi 会话路径缺少目录。"))?
        .canonicalize()?;
    let file = parent.join(
        source
            .file_name()
            .ok_or_else(|| other("Pi 会话路径缺少文件名。"))?,
    );
    if file != source {
        require_admission(&home.root.join("terminal-state"), &file, session)?;
    }
    let previous = crate::workspace::home::relocation::previous_session_cwds(db, session)?;
    let mut sessions = std::path::PathBuf::from("sessions");
    if !previous.is_empty() {
        // Pi --session reads cwd from the original JSONL header. Continue in
        // the new cwd instead, using its default project store with exactly
        // one pinned record. Never rewrite the original or fork its native ID.
        let cwd = Path::new(
            session
                .cwd
                .as_deref()
                .ok_or_else(|| other("Pi 会话缺少工作目录"))?,
        )
        .canonicalize()?;
        sessions.push(pi_project_dir(&cwd)?);
        fs::create_dir(target.join(&sessions))?;
    }
    let dest = sessions.join(format!("{id}.jsonl"));
    let root = Path::new("/");
    share(
        root,
        file.strip_prefix(root).map_err(other)?,
        target,
        &dest,
        AgentTool::Pi,
        id,
        Handoff::Pi(session.cwd.as_deref(), &previous),
    )?;
    Ok(target.join(dest))
}

pub(super) fn seed(
    tool: AgentTool,
    id: &str,
    path: &Path,
    native: &Path,
    private: &Path,
    new_root: &Path,
) -> Result<()> {
    let real_native = native.canonicalize().ok();
    let native_base = [Some(native), real_native.as_deref()]
        .into_iter()
        .flatten()
        .find(|root| path.starts_with(root));
    let real_private = private.canonicalize()?;
    let (from, src, layout) = if let Some(root) = native_base {
        let relative = path.strip_prefix(root).map_err(other)?;
        (root, relative, relative)
    } else {
        let root = [private, real_private.as_path()]
            .into_iter()
            .find(|root| path.starts_with(root))
            .ok_or_else(|| other("旧会话记录不在可核验的运行工具目录。"))?;
        let relative = private_location(root, path, tool)
            .ok_or_else(|| other("旧会话记录不在该运行工具的隔离目录。"))?;
        (root, path.strip_prefix(root).map_err(other)?, relative)
    };
    if !is_layout(layout, tool, id) {
        return Err(other("无法核验该会话的原生记录路径。"));
    }
    let mut history_root = path
        .ancestors()
        .nth(layout.components().count())
        .ok_or_else(|| other("会话目录无效。"))?;
    if tool == AgentTool::Codex {
        if let Some(root) = real_native.as_deref() {
            if let Some(head) = codex::native_handoff_head(root, id)? {
                if !same_transcript(path, &head) {
                    return Err(other(CONFLICT));
                }
                // Prefer the original ancestors even when ingestion selected a private alias.
                history_root = root;
            }
        }
    }
    share(
        from,
        src,
        new_root,
        layout,
        tool,
        id,
        Handoff::Resume(history_root),
    )
}

pub(crate) fn prepare_desktop(
    home: &crate::workspace::home::NoEndingHome,
    session: &crate::domain::Session,
) -> Result<Option<String>> {
    if session.agent != AgentTool::Codex {
        return Ok(None);
    }
    let private = home.root.join("terminal-state");
    let src = Path::new(&session.source_path);
    // Ordinary desktop sessions need no filesystem checks or changes.
    let canonical_private = private.canonicalize().ok();
    let Some(base) = [Some(private.as_path()), canonical_private.as_deref()]
        .into_iter()
        .flatten()
        .find(|base| src.starts_with(base))
    else {
        return Ok(None);
    };
    require_admission(base, src, session)?;
    let native = crate::skills::Roots::current()?.codex;
    desktop_history(base, src, &native, &session.root_native_session_id)
}

// On a genuine conflict the original desktop session is still usable. The
// user explicitly chose to open it. Tell them which history they are seeing.
fn desktop_history(
    private: &Path,
    source: &Path,
    native: &Path,
    id: &str,
) -> Result<Option<String>> {
    match publish_codex(private, source, native, id) {
        Ok(()) => Ok(None),
        Err(error) => {
            let known = native
                .canonicalize()
                .is_ok_and(|root| crate::adapters::codex::native_history_exists(&root, id));
            if known {
                Ok(Some(format!(
                    "本次打开桌面已有的会话记录。隔离终端的独立记录保留在 NoEnding。{error}"
                )))
            } else {
                Err(error)
            }
        }
    }
}

fn publish_codex(private: &Path, source: &Path, native: &Path, id: &str) -> Result<()> {
    let layout = private_location(private, source, AgentTool::Codex)
        .filter(|p| is_layout(p, AgentTool::Codex, id))
        .ok_or_else(|| other("当前隔离会话记录不在可核验的 Codex 转录路径。"))?;
    fs::create_dir_all(native)?;
    let native = native.canonicalize()?;
    if crate::adapters::codex::native_handoff_head(&native, id)?
        .is_some_and(|head| head != native.join(layout))
    {
        return Err(other(
            "桌面 Codex 当前指向另一份原生转录，两端的历史文件均已保留。",
        ));
    }
    share(
        private,
        source.strip_prefix(private).unwrap(),
        &native,
        layout,
        AgentTool::Codex,
        id,
        Handoff::Publish,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::fs::symlink};

    const ID: &str = "81545487-3602-4458-bf03-e4acf7c38b35";
    const TERMINAL: &str = "e61c1ea1-2a63-4c20-89ab-10423a83126c";
    const ROLLOUT:&str="sessions/2026/12/11/rollout-2026-12-11T00-00-00-81545487-3602-4458-bf03-e4acf7c38b35.jsonl";

    fn write(path: &Path, id: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!(
                "{}\n",
                serde_json::json!({"type":"session_meta","payload":{"id":id,"cwd":"/fixture"}})
            ),
        )
        .unwrap();
    }

    #[test]
    fn one_transcript_follows_embedded_desktop_and_next_embedded_without_copying_other_sessions() {
        let base = tempfile::tempdir().unwrap();
        let private = base.path().join("private");
        let original = base.path().join("native");
        let first = private.join(TERMINAL).join("home/.codex").join(ROLLOUT);
        write(&first, ID);
        let publish = || publish_codex(&private, &first, &original, ID).unwrap();
        publish();
        let next = base.path().join("next");
        fs::create_dir(&next).unwrap();
        let desktop = original.join(ROLLOUT);
        write(
            &desktop.with_file_name("an-unrelated-thread.jsonl"),
            "another",
        );
        seed(AgentTool::Codex, ID, &desktop, &original, &private, &next).unwrap();
        let next_file = next.join(ROLLOUT);
        assert!(!next_file
            .with_file_name("an-unrelated-thread.jsonl")
            .exists());
        std::thread::scope(|scope| {
            for (i, p) in [&first, &desktop, &next_file].into_iter().enumerate() {
                scope.spawn(move || {
                    let mut out = fs::OpenOptions::new().append(true).open(p).unwrap();
                    for n in 0..32 {
                        out.write_all(format!("{i}-{n}\n").as_bytes()).unwrap();
                    }
                });
            }
            scope.spawn(publish);
        });
        let text = fs::read_to_string(&desktop).unwrap();
        assert_eq!(text.lines().count(), 97);
        for i in 0..3 {
            for n in 0..32 {
                assert!(text.lines().any(|l| l == format!("{i}-{n}")));
            }
        }
        assert_eq!(fs::read_to_string(first).unwrap(), text);
        assert_eq!(fs::read_to_string(next_file).unwrap(), text);
    }

    fn page(root: &Path, version: Option<&str>, base: Option<HistoryBase>) -> std::path::PathBuf {
        let path = match version {
            Some(v) => Path::new(ROLLOUT)
                .with_file_name(format!("rollout-2026-12-11T01-00-00-{ID}_{v}.jsonl")),
            None => Path::new(ROLLOUT).to_owned(),
        };
        let ordinal = base.as_ref().map_or(0, |b| b.end_ordinal_exclusive);
        let meta = serde_json::json!({"type":"session_meta","ordinal":ordinal,"payload":{
            "id":ID,"cwd":"/fixture","history_mode":"paginated","history_base":base}});
        let line = serde_json::json!({"type":"event_msg","ordinal":ordinal+1,"payload":{"message":"kept"}});
        fs::create_dir_all(root.join(&path).parent().unwrap()).unwrap();
        fs::write(root.join(&path), format!("{meta}\n{line}\n")).unwrap();
        path
    }

    fn limit(version: &str, end: u64, path: &Path) -> HistoryBase {
        let bytes = fs::metadata(path).unwrap().len();
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(format!("{{\"ordinal\":{end},\"payload\":\"discarded\"}}\n").as_bytes())
            .unwrap();
        HistoryBase {
            thread_id: version.into(),
            end_ordinal_exclusive: end,
            end_byte_offset: Some(bytes),
        }
    }

    #[test]
    fn paginated_rollout_shares_the_head_and_only_inherits_the_selected_prefixes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let native = root.join("desktop");
        let private = root.join("private");
        let target = private.join(TERMINAL).join("home/.codex");
        fs::create_dir_all(&target).unwrap();
        let first = page(&native, None, None);
        let first_limit = limit(ID, 2, &native.join(&first));
        let second = page(&native, Some(TERMINAL), Some(first_limit));
        let mut second_limit = limit(TERMINAL, 4, &native.join(&second));
        second_limit.end_byte_offset = None;
        let last = page(&native, Some(&crate::storage::new_id()), Some(second_limit));
        let neighbor = first.with_file_name(format!(
            "rollout-2026-12-11T00-00-00-{}.jsonl",
            crate::storage::new_id()
        ));
        write(&native.join(&neighbor), "unrelated");
        let source = native.join(&last);
        let current = target.join(&last);
        seed(AgentTool::Codex, ID, &source, &native, &private, &target).unwrap();
        assert!(!target.join(neighbor).exists());
        for old in [&first, &second] {
            let original = native.join(old);
            let snapshot = target.join(old);
            assert!(!same_transcript(&original, &snapshot));
            assert!(fs::read_to_string(original).unwrap().contains("discarded"));
            let snapshot = fs::read_to_string(snapshot).unwrap();
            assert!(!snapshot.contains("discarded"));
            assert!(snapshot.contains("kept"));
        }
        assert!(same_transcript(&current, &source));
        assert!(desktop_history(&private, &current, &native, ID)
            .unwrap()
            .is_none());
        fs::OpenOptions::new()
            .append(true)
            .open(&current)
            .unwrap()
            .write_all(b"{\"ordinal\":6}\n")
            .unwrap();
        assert!(fs::read_to_string(&source)
            .unwrap()
            .ends_with("{\"ordinal\":6}\n"));
        let next = root.join("next");
        fs::create_dir(&next).unwrap();
        fs::write(target.join(&first), b"tampered").unwrap();
        seed(AgentTool::Codex, ID, &current, &native, &private, &next).unwrap();
        assert!(same_transcript(&next.join(last), &source));
        assert!(fs::read_to_string(next.join(first))
            .unwrap()
            .contains("kept"));
    }

    #[test]
    fn reverting_past_an_intermediate_page_exposes_only_its_reference() {
        let tmp = tempfile::tempdir().unwrap();
        let native = tmp.path().join("original");
        let dest = tmp.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let first = native.join(page(&native, None, None));
        let mut base = limit(ID, 2, &first);
        base.end_byte_offset = Some(fs::metadata(&first).unwrap().len());
        base.end_ordinal_exclusive = 3;
        let middle = page(&native, Some(TERMINAL), Some(base));
        let reference = HistoryBase {
            thread_id: TERMINAL.into(),
            end_ordinal_exclusive: 2,
            end_byte_offset: Some(0),
        };
        let current = page(&native, Some(&crate::storage::new_id()), Some(reference));
        seed(
            AgentTool::Codex,
            ID,
            &native.join(current),
            &native,
            tmp.path(),
            &dest,
        )
        .unwrap();
        assert!(fs::read_to_string(first).unwrap().contains("discarded"));
        let snapshot = fs::read_to_string(dest.join(ROLLOUT)).unwrap();
        assert!(!snapshot.contains("discarded"));
        let header: serde_json::Value =
            serde_json::from_slice(&fs::read(dest.join(middle)).unwrap()).unwrap();
        assert_eq!(
            header["payload"]["history_base"]["end_ordinal_exclusive"],
            2
        );
        assert_eq!(
            header["payload"]["history_base"]["end_byte_offset"],
            snapshot.len()
        );
    }

    #[test]
    fn active_index_selects_one_branch_with_a_compressed_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let native = root.join("desktop");
        let dest = root.join("isolated");
        fs::create_dir(&dest).unwrap();
        let first = native.join(page(&native, None, None));
        let base = limit(ID, 2, &first);
        let bytes = fs::read(&first).unwrap();
        fs::write(
            first.with_extension("jsonl.zst"),
            zstd::encode_all(bytes.as_slice(), 1).unwrap(),
        )
        .unwrap();
        fs::remove_file(&first).unwrap();
        let stale = page(&native, Some(TERMINAL), Some(base.clone()));
        let current = page(&native, Some(&crate::storage::new_id()), Some(base));
        let db = rusqlite::Connection::open(native.join("state_5.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE threads(id TEXT, rollout_path TEXT)")
            .unwrap();
        db.execute(
            "INSERT INTO threads VALUES (?1,?2)",
            [ID, native.join(&current).to_str().unwrap()],
        )
        .unwrap();
        assert!(seed(
            AgentTool::Codex,
            ID,
            &native.join(&stale),
            &native,
            &root,
            &dest
        )
        .is_err());
        seed(
            AgentTool::Codex,
            ID,
            &native.join(&current),
            &native,
            &root,
            &dest,
        )
        .unwrap();
        assert!(dest.join(current).is_file());
        assert!(!dest.join(stale).exists());
        let data = fs::read_to_string(dest.join(ROLLOUT)).unwrap();
        assert!(data.contains("kept") && !data.contains("discarded"));
    }

    #[test]
    fn broken_or_foreign_bases_never_publish_a_partial_rollout() {
        for case in [
            "short",
            "long",
            "ordinal",
            "missing",
            "foreign",
            "cycle",
            "symlink",
            "duplicate",
            "ambiguous",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let native = tmp.path().join("native");
            let dest = tmp.path().join("dest");
            fs::create_dir(&dest).unwrap();
            let first = native.join(page(&native, None, None));
            let mut base = limit(ID, 2, &first);
            match case {
                "short" => *base.end_byte_offset.as_mut().unwrap() -= 1,
                "long" => *base.end_byte_offset.as_mut().unwrap() += 1,
                "ordinal" => base.end_ordinal_exclusive = 3,
                "missing" => fs::remove_file(&first).unwrap(),
                "foreign" => write(&first, TERMINAL),
                "cycle" => base.thread_id = TERMINAL.into(),
                "symlink" => {
                    let other = tmp.path().join("redirect");
                    fs::rename(&first, &other).unwrap();
                    symlink(other, &first).unwrap();
                }
                "duplicate" => {
                    fs::copy(
                        &first,
                        first.with_file_name(format!("rollout-2026-12-11T00-01-00-{ID}.jsonl")),
                    )
                    .unwrap();
                }
                "ambiguous" => {
                    page(&native, Some(&crate::storage::new_id()), None);
                }
                _ => unreachable!(),
            }
            let last = native.join(page(&native, Some(TERMINAL), Some(base)));
            assert!(
                seed(AgentTool::Codex, ID, &last, &native, tmp.path(), &dest).is_err(),
                "{case}"
            );
            assert!(!dest.join(ROLLOUT).exists(), "{case}");
            assert!(
                !dest.join(last.strip_prefix(&native).unwrap()).exists(),
                "{case}"
            );
        }
    }

    #[test]
    fn mismatch_conflict_and_redirect_keep_both_transcripts_intact() {
        let base = tempfile::tempdir().unwrap();
        let native = base.path().join("native");
        let private = base.path().join("isolated");
        let root = private.join(TERMINAL).join("home/.codex");
        let file = root.join(ROLLOUT);
        write(&file, "wrong");
        assert!(publish_codex(&private, &file, &native, ID).is_err());
        assert!(!native.join(ROLLOUT).exists());
        write(&file, ID);
        let original = native.join(ROLLOUT);
        write(&original, ID);
        let separate = fs::read(&original).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"embedded\n")
            .unwrap();
        assert!(publish_codex(&private, &file, &native, ID).is_err());
        let next = base.path().join("next");
        fs::create_dir(&next).unwrap();
        assert!(seed(AgentTool::Codex, ID, &file, &native, &private, &next).is_err());
        assert!(!next.join(ROLLOUT).exists());
        assert_eq!(fs::read(&original).unwrap(), separate);
        let warning = desktop_history(&private, &file, &native, ID)
            .unwrap()
            .unwrap();
        assert!(warning.contains("桌面已有的会话记录"));
        assert!(fs::read_to_string(&file).unwrap().ends_with("embedded\n"));
        fs::rename(
            &original,
            original.with_file_name(format!("rollout-2026-12-11T00-01-00-{ID}.jsonl")),
        )
        .unwrap();
        assert!(publish_codex(&private, &file, &native, ID).is_err());
        assert!(!original.exists());
        assert!(desktop_history(&private, &file, &native, ID)
            .unwrap()
            .is_some());
        let other = base.path().join("linked");
        fs::create_dir(&other).unwrap();
        symlink(&other, root.join("archived_sessions")).unwrap();
        let foreign = root
            .join("archived_sessions")
            .join(file.file_name().unwrap());
        write(&foreign, ID);
        assert!(publish_codex(&private, &foreign, &base.path().join("elsewhere"), ID).is_err());
        assert!(!base.path().join("elsewhere/archived_sessions").exists());
    }

    #[test]
    fn pi_shares_only_the_selected_record_with_a_matching_header() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("custom");
        let new = tmp.path().join("private");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&new).unwrap();
        let transcript = Path::new("selected.jsonl");
        let body = serde_json::json!({"type":"session", "version":3, "cwd":"/project", "id":ID});
        fs::write(old.join(transcript), format!("{body}\n")).unwrap();
        fs::write(old.join("neighbor.jsonl"), "another session").unwrap();
        let dest = Path::new("sessions/selected.jsonl");
        let seed = |id, cwd| {
            share(
                &old,
                transcript,
                &new,
                dest,
                AgentTool::Pi,
                id,
                Handoff::Pi(Some(cwd), &[]),
            )
        };
        assert!(seed("other", "/project").is_err());
        assert!(seed(ID, "/other").is_err());
        assert!(!new.join(dest).exists());
        seed(ID, "/project").unwrap();
        assert!(same_transcript(&old.join(transcript), &new.join(dest)));
        assert_eq!(fs::read_dir(new.join("sessions")).unwrap().count(), 1);
    }

    #[test]
    fn claude_resume_shares_only_its_registered_project_transcript() {
        let base = tempfile::tempdir().unwrap();
        let native = base.path().join("native");
        let private = base.path().join("state");
        let next = private.join("next");
        fs::create_dir_all(&next).unwrap();
        let rel = Path::new("projects/-repo").join(format!("{ID}.jsonl"));
        let file = native.join(&rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            format!("{{\"type\":\"user\",\"sessionId\":\"{ID}\"}}\n"),
        )
        .unwrap();
        seed(AgentTool::ClaudeCode, ID, &file, &native, &private, &next).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(next.join(&rel))
            .unwrap()
            .write_all(b"next\n")
            .unwrap();
        assert!(fs::read_to_string(&file).unwrap().ends_with("next\n"));
    }
}
