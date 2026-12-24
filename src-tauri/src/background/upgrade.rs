//! Sessions select a build from the local distribution directory.
//! The application owns staging, shutdown, backup and validation. No shell,
//! interpreter, destination or restart arguments come from the requester.
pub(crate) mod database;
use super::*;
use crate::{
    cli::{CliError, CliResult},
    platform::connector_process::ProcessIdentity,
    terminal::TerminalRegistry,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const HELPER: &str = "--apply-staged-upgrade";
#[cfg(windows)]
const FILES: &[&str] = &["ne.exe", "conpty-bundle", "noending.exe"];
#[cfg(not(windows))]
const FILES: &[&str] = &["NoEnding.app"];
#[cfg(windows)]
const PROGRAM: &str = "noending.exe";
#[cfg(not(windows))]
const PROGRAM: &str = "NoEnding.app/Contents/MacOS/noending";
#[cfg(windows)]
const WORKER: &str = "noending-update.exe";
#[cfg(not(windows))]
const WORKER: &str = "noending-update";

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Release {
    package: PathBuf,
    digest: String,
    build: String,
    previous: String,
}

#[derive(Deserialize, Serialize)]
struct Job {
    release: Release,
    home: String,
    parent: ProcessIdentity,
    quiet: bool,
}

fn ordinary(path: &Path) -> Result<fs::Metadata> {
    let meta = path.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(other("升级目录不能包含重解析点"));
        }
    }
    if meta.is_symlink() || !(meta.is_file() || meta.is_dir()) {
        return Err(other("升级目录不能包含链接或特殊文件"));
    }
    Ok(meta)
}

fn tree(root: &Path, relative: &Path, hash: &mut Sha256, dest: Option<&Path>) -> Result<()> {
    let path = root.join(relative);
    let meta = ordinary(&path)?;
    let name = relative
        .to_str()
        .ok_or_else(|| other("升级目录包含无效文件名"))?;
    hash.update((name.len() as u64).to_le_bytes());
    hash.update(name.as_bytes());
    hash.update([meta.is_dir() as u8]);
    if meta.is_dir() {
        if let Some(to) = dest {
            fs::create_dir(to.join(relative))?
        }
        let mut entries = fs::read_dir(&path)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            tree(root, &relative.join(entry), hash, dest)?
        }
    } else {
        hash.update(meta.len().to_le_bytes());
        hash.update(service::fingerprint(&path)?);
        if let Some(to) = dest {
            fs::copy(&path, to.join(relative))?;
        }
    }
    Ok(())
}

fn package_digest(root: &Path, dest: Option<&Path>) -> Result<String> {
    let mut hash = Sha256::new();
    for entry in FILES {
        tree(root, Path::new(entry), &mut hash, dest)?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn validate(root: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        for item in ["NoEnding.app", "NoEnding.app/Contents/MacOS/ne"] {
            let status = Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(root.join(item))
                .status()?;
            if !status.success() {
                return Err(other("NoEnding 签名验证失败。"));
            }
        }
        let plist = plist::Value::from_file(root.join("NoEnding.app/Contents/Info.plist"))
            .map_err(other)?;
        if plist
            .as_dictionary()
            .and_then(|d| d.get("CFBundleIdentifier"))
            .and_then(plist::Value::as_string)
            != Some("app.noending.desktop")
        {
            return Err(other("应用标识不匹配"));
        }
    }
    #[cfg(windows)]
    {
        for item in [
            "noending.exe",
            "ne.exe",
            "conpty-bundle/OpenConsole.exe",
            "conpty-bundle/conpty.dll",
        ] {
            let mut magic = [0u8; 2];
            fs::File::open(root.join(item))?.read_exact(&mut magic)?;
            if &magic != b"MZ" {
                return Err(other("Windows 应用包不完整"));
            }
        }
    }
    if !root.join(PROGRAM).is_file() {
        return Err(other("未找到 NoEnding 主程序"));
    }
    Ok(())
}

fn install_root() -> Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let root = exe
        .ancestors()
        .nth(Path::new(PROGRAM).components().count())
        .ok_or_else(|| other("未找到当前安装目录"))?;
    if cfg!(debug_assertions)
        || root.join(PROGRAM) != exe
        || !cfg!(any(target_os = "macos", windows))
    {
        return Err(other("仅支持已安装的 Mac 或 Windows 正式版"));
    }
    Ok(root.to_owned())
}
fn source(path: &Path) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    if path.file_name() == Some("NoEnding.app".as_ref()) {
        return Ok(path
            .parent()
            .ok_or_else(|| other("无效的应用包"))?
            .to_owned());
    }
    Ok(path.to_owned())
}
// A tool can choose a release, never its executable, installation location,
// or a program staged in an arbitrary project or temporary directory.
fn releases(install: &Path) -> Result<PathBuf> {
    #[cfg(windows)]
    let base = install.parent().ok_or_else(|| other("安装目录无效"))?;
    #[cfg(not(windows))]
    let base = install;
    Ok(base.join("NoEndingReleases"))
}
fn distribution(install: &Path, path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(other("请指定本机绝对路径"));
    }
    // GetModuleFileNameW may return an ordinary drive path in the helper
    // even when its parent used the verbatim spelling. Compare final paths
    // on both sides, after rejecting a redirected release root.
    let base = releases(&install.canonicalize()?)?;
    #[cfg(windows)]
    if !crate::platform::paths::normalize_external_path(path)
        .starts_with(crate::platform::paths::normalize_external_path(&base))
    {
        return Err(other(format!(
            "请选择 {} 下的本机 NoEnding 发行包。",
            base.display()
        )));
    }
    if !ordinary(&base)?.is_dir() {
        return Err(other("本机发行目录无效"));
    }
    let base = base.canonicalize()?;
    let package = path.canonicalize()?;
    if !package.starts_with(&base) || package == base {
        return Err(other(format!(
            "请使用 {} 下的本机 NoEnding 发行包。",
            base.display()
        )));
    }
    if !ordinary(&package)?.is_dir() {
        return Err(other("升级包必须是应用目录"));
    }
    Ok(package)
}

fn inspect(install: &Path, path: &Path) -> Result<Release> {
    let package = distribution(install, path)?;
    let root = source(&package)?;
    let digest = package_digest(&root, None)?;
    validate(&root)?;
    let build = service::fingerprint(&root.join(PROGRAM))?;
    let previous = service::build_id().to_string();
    if build == previous || previous.is_empty() {
        return Err(other("所选构建与当前版本相同，或无法核对当前构建。"));
    }
    Ok(Release {
        package,
        digest,
        build,
        previous,
    })
}

pub(crate) fn submit(
    app: &AppHandle,
    session: &str,
    terminal: Option<&str>,
    package: &str,
) -> CliResult<Value> {
    let home = app.state::<NoEndingHome>();
    let registry = app.state::<TerminalRegistry>();
    let binding = || {
        terminal
            .map(|id| {
                registry
                    .for_session(session)
                    .filter(|t| t.terminal_id == id && t.live)
                    .map(|t| t.identity_revision)
                    .ok_or_else(|| {
                        CliError::new("sender_unavailable", "升级发起终端已关闭或切换。")
                    })
            })
            .transpose()
    };
    let revision = binding()?;
    let state = app.state::<AppState>();
    let row = state
        .db
        .get_session(session)?
        .ok_or_else(|| other("找不到升级会话"))?;
    if terminal.is_some() {
        crate::launcher::availability::validate_resume_session(&row)?;
    }
    let runtime = app.state::<Runtime>();
    runtime.program.verify()?;
    let root = install_root()?;
    let release = inspect(&root, Path::new(package))?;
    let tmp = tempfile::Builder::new()
        .prefix(".noending-upgrade-")
        .tempdir_in(&root)?;
    let stage = tmp.path();
    let next = stage.join("new");
    fs::create_dir(&next)?;
    let src = source(&release.package)?;
    if FILES.iter().any(|p| stage.starts_with(src.join(p))) {
        return Err(other("暂存位置与应用包冲突").into());
    }
    if package_digest(&src, Some(&next))? != release.digest
        || package_digest(&next, None)? != release.digest
        || service::fingerprint(&next.join(PROGRAM))? != release.build
    {
        return Err(CliError::new(
            "upgrade_changed",
            "复制期间安装包已变化，安装已取消",
        ));
    }
    validate(&next)?;
    let worker = stage.join(WORKER);
    fs::copy(root.join(PROGRAM), &worker)?;
    if service::fingerprint(&worker)? != release.previous {
        return Err(other("当前安装已变化").into());
    }
    let drain = runtime
        .lifecycle
        .drain(|| registry.terminal_snapshot().map(|(_, writing)| writing))
        .map_err(|e| CliError::new("service_busy", e.to_string()))?;
    if binding()? != revision {
        return Err(other("升级发起会话发生变化").into());
    }
    crate::packages::official::require_session(&state.db, session)?;
    crate::schedules::api::require_active(&state.db.read(), session)?;
    let parent =
        ProcessIdentity::for_pid(std::process::id()).ok_or_else(|| other("无法核验当前进程"))?;
    let job = Job {
        release: release.clone(),
        home: home.root_str(),
        parent,
        quiet: app.get_webview_window("main").is_none(),
    };
    let mut child = Command::new(&worker)
        .current_dir(stage)
        .arg(HELPER)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut pipe = child.stdin.take().ok_or_else(|| other("升级进程不可用"))?;
    let mut response = child.stdout.take().ok_or_else(|| other("升级进程不可用"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut ready = [0];
        let _ = tx.send(response.read_exact(&mut ready).is_ok() && ready == [1]);
    });
    serde_json::to_writer(&mut pipe, &job)?;
    pipe.write_all(b"\n")?;
    if rx.recv_timeout(Duration::from_secs(12)) != Ok(true) {
        // EOF cancels a helper still waiting for the commit byte. Preserve
        // the specific preflight error before dropping the temporary stage.
        drop(pipe);
        let mut detail = "等待就绪信号超时".to_string();
        for _ in 0..25 {
            if let Some(status) = child.try_wait()? {
                detail = fs::read_to_string(stage.join("result.txt"))
                    .unwrap_or_else(|_| format!("辅助进程提前退出（{status}）"));
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        return Err(CliError::new(
            "upgrade_not_ready",
            format!("升级进程未就绪，已保留原后台。{detail}"),
        ));
    }
    recovery::save(
        app,
        true,
        Some((
            &row,
            terminal,
            recovery::Reason::Upgrade {
                expected: release.build.clone(),
                previous: release.previous.clone(),
            },
        )),
    )?;
    let stage = tmp.keep();
    let wait = lifecycle::wait_before_exit();
    let owner = app.clone();
    std::thread::Builder::new()
        .name("upgrade-commit".into())
        .spawn(move || {
            wait();
            std::thread::sleep(Duration::from_millis(750));
            if pipe.write_all(&[1]).is_err() {
                drop(drain);
                let _ = recovery::save(&owner, false, None);
                alert(&owner, "升级程序无响应，安装已取消。");
                return;
            }
            owner.state::<TerminalRegistry>().interrupt_before_exit();
            drain.commit();
            owner.exit(0);
        })?;
    let next = if terminal.is_some() {
        "结束本轮。恢复后用 mailbox_receive 核对升级结果。"
    } else {
        "保持当前会话。等待后台重启，用 service_status 和 mailbox_receive 核对升级结果。"
    };
    Ok(
        json!({"status":"staged","session_id":session,"build_id":release.build,"backup":stage,"next":next}),
    )
}

fn rename(from: &Path, to: &Path) -> Result<()> {
    for attempt in 0..60 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && attempt < 59
                    && matches!(err.raw_os_error(), Some(5 | 32 | 33)) =>
            {
                std::thread::sleep(Duration::from_millis(150))
            }
            Err(err) => return Err(err.into()),
        }
    }
    Err(other("安装文件仍被占用"))
}

// Only replace the application and its bundled tools. Preserve uninstallers,
// shortcuts and unrelated siblings in the Windows installation directory.
fn swap(root: &Path, stage: &Path, items: &[&str]) -> Result<()> {
    exchange(root, stage, items, "new", "old")
}
fn restore(root: &Path, stage: &Path, items: &[&str]) -> Result<()> {
    exchange(root, stage, items, "old", "new")
}
fn exchange(root: &Path, stage: &Path, items: &[&str], source: &str, dest: &str) -> Result<()> {
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for name in items {
        let installed = root.join(name);
        for (from, to) in [
            (installed.clone(), stage.join(dest).join(name)),
            (stage.join(source).join(name), installed),
        ] {
            if let Err(error) = rename(&from, &to) {
                for (old, new) in moved.into_iter().rev() {
                    rename(&new, &old)?
                }
                return Err(error);
            }
            moved.push((from, to));
        }
    }
    Ok(())
}

// Only a confirmed exit (or spawn failure) permits a rollback. A timeout
// with the process still alive is not evidence that its files are free.
enum Boot {
    Running,
    Unconfirmed,
}

fn boot(
    home: &NoEndingHome,
    root: &Path,
    expected: &str,
    quiet: bool,
    trial: Option<&database::RestorePoint>,
) -> Result<Boot> {
    let exe = root.join(PROGRAM);
    if service::fingerprint(&exe)? != expected {
        return Err(other("安装后的应用文件不匹配"));
    }
    let mut cmd = Command::new(&exe);
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if quiet {
        cmd.arg(login::ARG);
    }
    if let Some(point) = trial {
        point.configure(&mut cmd);
    }
    let mut child = cmd.spawn()?;
    let limit = Instant::now() + Duration::from_secs(90);
    loop {
        if service::probe(home).is_ok_and(|v| {
            v["state"] == "running"
                && v["build_id"] == expected
                && (trial.is_none() || v["pid"] == child.id())
        }) {
            return Ok(Boot::Running);
        }
        match child.try_wait() {
            Ok(Some(s)) if trial.is_some() || !s.success() => return Err(other("后台启动失败")),
            Err(_) => return Ok(Boot::Unconfirmed),
            _ => {}
        }
        if Instant::now() > limit {
            return Ok(Boot::Unconfirmed);
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

fn apply(stage: &Path) -> Result<()> {
    use std::io::BufRead;
    let mut input = std::io::stdin().lock();
    let mut line = String::new();
    input.by_ref().take(65536).read_line(&mut line)?;
    let job: Job = serde_json::from_str(&line)?;
    let home = NoEndingHome::new(&job.home, None).ok_or_else(|| other("工作区路径无效"))?;
    let root = stage.parent().ok_or_else(|| other("缺少安装目录"))?;
    if distribution(root, &job.release.package)? != job.release.package {
        return Err(other("升级包路径发生变化"));
    }
    if !job.parent.is_live() {
        return Err(other("原后台进程已变化"));
    }
    if service::fingerprint(&root.join(PROGRAM))? != job.release.previous
        || service::build_id() != job.release.previous
    {
        return Err(other("当前应用与升级辅助程序不一致"));
    }
    if package_digest(&stage.join("new"), None)? != job.release.digest {
        return Err(other("暂存包校验失败"));
    }
    let lock = instance::handoff_lock(&home).map_err(|e| other(format!("无法获取交接锁，{e}")))?;
    fs::create_dir(stage.join("old"))?;
    let mut out = std::io::stdout().lock();
    out.write_all(&[1])?;
    out.flush()?;
    let mut commit = [0];
    input.read_exact(&mut commit)?;
    if commit != [1] {
        return Err(other("升级交接已取消"));
    }
    let deadline = Instant::now() + Duration::from_secs(90);
    while job.parent.is_live() || service::owner(&home).map_err(other)? {
        if Instant::now() >= deadline {
            return Err(other("原后台未退出，未替换应用"));
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    let install = (|| -> Result<database::RestorePoint> {
        if package_digest(&stage.join("new"), None)? != job.release.digest
            || service::fingerprint(&root.join(PROGRAM))? != job.release.previous
        {
            return Err(other("交接期间构建发生变化"));
        }
        let exclusive = database::Exclusive::acquire(&home)?;
        let point = database::RestorePoint::create(
            &home,
            &job.release.build,
            package_digest(root, None)?,
            &exclusive,
        )?;
        if let Err(error) = swap(root, stage, FILES) {
            point.disarm(&home, &exclusive)?;
            return Err(error);
        }
        Ok(point)
    })();
    drop(lock);
    let previous = || match boot(&home, root, &job.release.previous, job.quiet, None)? {
        Boot::Running => Ok(()),
        Boot::Unconfirmed => Err(other("未确认原后台就绪")),
    };
    let point = match install {
        Ok(point) => point,
        Err(error) => {
            previous()?;
            return Err(error);
        }
    };
    match boot(&home, root, &job.release.build, job.quiet, Some(&point)) {
        Ok(Boot::Running) => Ok(()),
        Ok(Boot::Unconfirmed) => Err(other("未确认新版已退出，保留程序和数据恢复点")),
        Err(error) => {
            rollback(&home, root, stage, &job.release, &point)?;
            previous()?;
            Err(other(format!("{error}，已恢复旧版本和数据库")))
        }
    }
}

// No restart until *both* the database and every program file are restored.
// The owner lease and attempt marker also fence a late or missed health probe.
fn rollback(
    home: &NoEndingHome,
    root: &Path,
    stage: &Path,
    release: &Release,
    point: &database::RestorePoint,
) -> Result<()> {
    let _handoff = instance::handoff_lock(home)?;
    let exclusive = database::Exclusive::acquire(home)?;
    if package_digest(root, None)? != release.digest
        || package_digest(&stage.join("old"), None)? != point.previous_digest
    {
        return Err(other("升级程序或旧版备份发生变化，未自动恢复"));
    }
    if !point.pending(home)? {
        return Err(other("升级已确认，未回滚工作区"));
    }
    restore(root, stage, FILES)?;
    if let Err(error) = point.rollback(home, &exclusive) {
        swap(root, stage, FILES)?;
        return Err(error);
    }
    point.disarm(home, &exclusive)
}

pub fn run_helper() -> bool {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(HELPER)) {
        return false;
    }
    let Ok(exe) = std::env::current_exe().and_then(|p| p.canonicalize()) else {
        return true;
    };
    let Some(stage) = exe.parent() else {
        return true;
    };
    if service::in_terminal()
        || exe != stage.join(WORKER)
        || !stage
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(".noending-upgrade-"))
    {
        return true;
    }
    let result = apply(stage);
    let message = result
        .err()
        .map(|e| e.to_string())
        .unwrap_or_else(|| "ok".into());
    let _ = fs::write(stage.join("result.txt"), message);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_local_release_directories_can_be_staged() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("installed");
        fs::create_dir(&root).unwrap();
        let base = releases(&root).unwrap();
        let package = base.join("test");
        fs::create_dir_all(&package).unwrap();
        assert_eq!(distribution(&root, &package).unwrap(), package);
        assert!(distribution(&root, &base).is_err());
        assert!(distribution(&root, &root).is_err());
        assert!(distribution(&root, Path::new("relative")).is_err());
        #[cfg(unix)]
        {
            let outside = tmp.path().join("other");
            fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, base.join("link")).unwrap();
            assert!(distribution(&root, &base.join("link")).is_err());
        }
    }
    #[cfg(windows)]
    #[test]
    fn ordinary_helper_directory_accepts_canonical_package_and_vice_versa() {
        let tmp = tempfile::tempdir().unwrap();
        let install = tmp.path().join("NoEnding");
        fs::create_dir(&install).unwrap();
        let package = tmp.path().join("NoEndingReleases").join("B");
        fs::create_dir_all(&package).unwrap();
        let plain = crate::platform::paths::normalize_external_path;
        let a = install.canonicalize().unwrap();
        let b = package.canonicalize().unwrap();
        assert_eq!(distribution(&plain(&a), &b).unwrap(), b);
        assert_eq!(distribution(&a, &plain(&b)).unwrap(), b);
    }

    #[test]
    #[ignore = "set NOENDING_TEST_UPGRADE_EXE to a built NoEnding program"]
    fn staged_program_replies_ready_and_cancels_before_replacement() {
        let exe = PathBuf::from(std::env::var_os("NOENDING_TEST_UPGRADE_EXE").unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        home.access_lock_path().unwrap();
        let root = tmp.path().join("installed");
        let current = root.join(PROGRAM);
        fs::create_dir_all(current.parent().unwrap()).unwrap();
        fs::copy(&exe, &current).unwrap();
        let previous = service::fingerprint(&current).unwrap();
        let package = releases(&root).unwrap().join("B");
        fs::create_dir_all(&package).unwrap();
        for name in FILES {
            fs::write(package.join(name), "test package").unwrap()
        }
        let stage = root.join(".noending-upgrade-fixture");
        fs::create_dir_all(stage.join("new")).unwrap();
        let digest = package_digest(&package, Some(&stage.join("new"))).unwrap();
        let worker = stage.join(WORKER);
        fs::copy(&current, &worker).unwrap();
        let job = Job {
            release: Release {
                package: package.canonicalize().unwrap(),
                digest,
                build: "fixture".into(),
                previous: previous.clone(),
            },
            home: home.root_str(),
            parent: ProcessIdentity::for_pid(std::process::id()).unwrap(),
            quiet: true,
        };
        let mut child = Command::new(&worker)
            .current_dir(&stage)
            .arg(HELPER)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        serde_json::to_writer(&mut pipe, &job).unwrap();
        pipe.write_all(b"\n").unwrap();
        let mut reply = [0];
        let result = child.stdout.take().unwrap().read_exact(&mut reply);
        drop(pipe);
        child.wait().unwrap();
        assert!(
            result.is_ok() && reply == [1],
            "{:?}",
            fs::read_to_string(stage.join("result.txt"))
        );
        assert_eq!(service::fingerprint(&current).unwrap(), previous);
        assert!(!home.db_path.exists());
    }

    #[test]
    fn swap_restores_prior_files_on_failure_and_keeps_unrelated_siblings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let stage = root.join("stage");
        fs::create_dir_all(stage.join("new")).unwrap();
        fs::create_dir(stage.join("old")).unwrap();
        for f in ["one", "two", "other"] {
            fs::write(root.join(f), "old").unwrap()
        }
        fs::write(stage.join("new/one"), "new").unwrap();
        assert!(swap(root, &stage, &["one", "two"]).is_err());
        for f in ["one", "two", "other"] {
            assert_eq!(fs::read(root.join(f)).unwrap(), b"old");
        }
        fs::write(stage.join("new/two"), "new").unwrap();
        swap(root, &stage, &["one", "two"]).unwrap();
        assert_eq!(fs::read(root.join("one")).unwrap(), b"new");
        assert_eq!(fs::read(root.join("other")).unwrap(), b"old");
        restore(root, &stage, &["one", "two"]).unwrap();
        assert_eq!(fs::read(root.join("two")).unwrap(), b"old");
    }
    #[test]
    fn digest_covers_the_companion_and_disallows_redirected_packages() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for entry in FILES {
            fs::write(dir.join(entry), "before").unwrap()
        }
        let before = package_digest(dir, None).unwrap();
        fs::write(dir.join(FILES[0]), "after").unwrap();
        assert_ne!(before, package_digest(dir, None).unwrap());
        #[cfg(unix)]
        {
            fs::remove_file(dir.join(FILES[0])).unwrap();
            std::os::unix::fs::symlink(dir, dir.join(FILES[0])).unwrap();
            assert!(package_digest(dir, None).is_err());
        }
    }
}
