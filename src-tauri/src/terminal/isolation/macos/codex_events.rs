//! Keep both Codex processes under the original sandbox and process group.
//! The private CLI server gets the same hook, trust and MCP configuration as
//! the foreground CLI. No shared daemon, shell interpolation or TCP listener.
use super::*;
use crate::adapters::codex::events::endpoint;

const RUN: &str = r#"
exe=$1
socket=$2
server_count=$3
shift 3
start_server() {
  # Only the foreground client owns the PTY. The server emits JSON on stderr.
  "$exe" "$@" app-server --listen "unix://$socket" </dev/null >/dev/null 2>&1 &
  server=$!
}
__START__
shift "$server_count"
stop_server() { kill "$server" 2>/dev/null || :; wait "$server" 2>/dev/null || :; }
trap stop_server EXIT
trap 'exit 1' HUP TERM
i=0
while [ ! -S "$socket" ]; do
  if ! kill -0 "$server" 2>/dev/null; then
    trap - EXIT
    wait "$server"
    echo "Codex 本地事件服务未就绪（退出码 $?）" >&2
    exit 1
  fi
  i=$((i+1))
  if [ "$i" -gt 200 ]; then echo 'Codex 本地服务启动超时' >&2; exit 1; fi
  /bin/sleep 0.05
done
"#;

pub(super) fn launch_args(
    cmd: &AgentToolCommand,
    state: &NativeState,
    profile: &mut String,
    exe: &Path,
) -> Result<Vec<OsString>> {
    let mut server = state
        .store
        .as_ref()
        .map(|s| s.args.clone())
        .unwrap_or_default();
    let mut tui = server.clone();
    let mut iter = cmd.args.iter();
    let mut policy = None;
    let mut resuming = false;
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-c" => {
                let Some(value) = iter.next() else {
                    return Err(other("Codex 本地事件服务启动参数无效。"));
                };
                server.extend([arg.clone(), value.clone()]);
                if value.starts_with("check_for_update_on_startup=") {
                    tui.extend([arg.clone(), value.clone()]);
                }
            }
            "-m" | "--model" => {
                let Some(value) = iter.next() else {
                    return Err(other("Codex 本地事件服务启动参数无效。"));
                };
                tui.extend([arg.clone(), value.clone()]);
            }
            "--dangerously-bypass-approvals-and-sandbox" => policy = Some(arg),
            "--" => {
                tui.push(arg.clone());
                tui.extend(iter.cloned());
                break;
            }
            "resume" => {
                resuming = true;
                tui.push(arg.clone());
            }
            _ if uuid::Uuid::parse_str(arg).is_ok() => tui.push(arg.clone()),
            _ => return Err(other("Codex 本地事件服务启动参数无效。")),
        }
    }
    let policy = policy.ok_or_else(|| other("Codex 本地事件服务启动参数无效。"))?;
    // A new remote TUI can override the server default. Remote resume rejects policy flags.
    if !resuming {
        tui.insert(0, policy.clone());
    }
    server.extend([
        "-c".into(),
        "approval_policy=\"never\"".into(),
        "-c".into(),
        "sandbox_mode=\"danger-full-access\"".into(),
    ]);
    let link = state.base.join("tmp/events.sock");
    let socket = endpoint(&link);
    let dir = socket.parent().unwrap();
    // CLI resolves its long socket name to a per-user hash. Permit just
    // this launch's two nodes, never the user's normal control socket.
    if !dir.exists() {
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
    }
    use std::os::unix::fs::MetadataExt;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(other("Codex 本地事件服务的套接字目录不安全，已停止启动。"));
    }
    rule(profile, "allow file-read-metadata", "literal", dir)?;
    for path in [&socket, &socket.with_extension("lock")] {
        rule(profile, "allow file-read* file-write*", "literal", path)?;
    }
    profile.push_str(&format!(
        "(allow network-outbound (remote unix-socket (literal {})))\n",
        serde_json::to_string(&socket)?
    ));
    // Keep user data as positional arguments, including strings beginning
    // with '-' and multiline prompts. Only a numeric count enters the script.
    let positional = (1..=server.len())
        .map(|i| format!(r#""${{{i}}}""#))
        .collect::<Vec<_>>()
        .join(" ");
    // The private server and TUI share the verified PTY directory. Remote
    // resume with tui.resume_cwd = "current" requires an explicit --cd.
    let script = RUN.replace("__START__", &format!("start_server {positional}"))
        + r#"
"$exe" --remote "unix://$socket" --cd "$PWD" "$@"
"#;
    let mut args = vec![
        OsString::from("/bin/sh"),
        "-c".into(),
        script.into(),
        "noending-codex".into(),
        exe.into(),
        link.clone().into_os_string(),
        server.len().to_string().into(),
    ];
    args.extend(server.into_iter().chain(tui).map(OsString::from));
    state
        .events
        .set(link)
        .map_err(|_| other("不能重复启动同一个 Codex 终端"))?;
    Ok(args)
}

// Reap only the randomized path allocated by this terminal. Never follow
// links from its writable scratch directory when removing socket debris.
pub(super) fn cleanup(link: &Path) {
    let path = endpoint(link);
    let Some(parent) = path.parent() else { return };
    if parent.canonicalize().ok().as_deref() != Some(parent) {
        return;
    }
    let lock = path.with_extension("lock");
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&lock)
    else {
        return;
    };
    for attempt in 0..=10 {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if attempt < 10 => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => return,
        }
    }
    if !matches!(std::os::unix::net::UnixStream::connect(&path),Err(e) if matches!(e.kind(),std::io::ErrorKind::ConnectionRefused|std::io::ErrorKind::NotFound))
    {
        return;
    }
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(lock);
}

#[test]
fn private_server_diagnostics_never_overwrite_the_terminal() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("codex");
    fs::write(
        &exe,
        r#"#!/bin/sh
echo '{"level":"WARN","message":"stale_db_path_retained"}' >&2
exit 23
"#,
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let result = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            &RUN.replace("__START__", "start_server"),
            "noending-codex",
        ])
        .arg(exe)
        .arg(temp.path().join("events.sock"))
        .arg("0")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert_eq!(
        String::from_utf8(result.stderr).unwrap().trim(),
        "Codex 本地事件服务未就绪（退出码 23）"
    );
}
