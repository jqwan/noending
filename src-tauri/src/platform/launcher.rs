//! Desktop URI dispatch and literal argv transport to system terminals.

use serde::Serialize;

use crate::error::{other, Result};

#[derive(Debug, Clone, Serialize)]
pub struct LaunchOutcome {
    pub launched_via: String,
    pub command_line: String,
    pub pid: Option<u32>,
    pub terminal_id: String,
}

/// POSIX shell quoting: wrap in single quotes, escape embedded quotes.
/// Inside single quotes every other character (space, `$`, backtick, `&`,
/// newline, unicode) is literal.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// PowerShell treats U+2018 through U+201B as single quotes too. Double
/// each delimiter in place so the original path or argument survives.
pub fn ps_quote(s: &str) -> String {
    let mut quoted = String::with_capacity(s.len() + 2);
    quoted.push('\'');
    for ch in s.chars() {
        if matches!(ch, '\'' | '\u{2018}'..='\u{201b}') {
            quoted.push(ch);
        }
        quoted.push(ch);
    }
    quoted.push('\'');
    quoted
}

/// Set this inside the script, after any login-shell startup files ran.
#[cfg(target_os = "macos")]
pub(crate) fn use_cli_node_in_shell(script: &mut String, program: &str) {
    if let Some(bin) = super::exec_resolver::cli_node_bin(std::path::Path::new(program)) {
        if std::env::join_paths([&bin]).is_ok() {
            script.push_str(&format!(
                "export PATH={}\"${{PATH:+:$PATH}}\"\n",
                shell_quote(&bin.to_string_lossy()),
            ));
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    pub fn open_uri(uri: &str) -> Result<()> {
        let status = std::process::Command::new("open")
            .arg(uri)
            .status()
            .map_err(|e| other(format!("open {} 失败: {}", uri, e)))?;
        if !status.success() {
            return Err(other("无法打开桌面应用"));
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;

    pub fn open_uri(uri: &str) -> Result<()> {
        if uri.contains('\0') {
            return Err(other("桌面地址含 NUL"));
        }
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = uri.encode_utf16().chain(std::iter::once(0)).collect();
        // Pass the URI as one shell target, never as cmd.exe source text.
        let result = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        if result as isize <= 32 {
            return Err(other("无法打开桌面应用，请检查安装与协议关联"));
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod imp {
    use super::*;

    pub fn open_uri(uri: &str) -> Result<()> {
        std::process::Command::new("xdg-open")
            .arg(uri)
            .status()
            .map_err(|e| other(format!("xdg-open {} 失败: {}", uri, e)))?;
        Ok(())
    }
}

pub use imp::open_uri;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_keeps_every_character_literal() {
        assert_eq!(shell_quote("plain"), "'plain'");
        assert_eq!(shell_quote("path with spaces"), "'path with spaces'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote("$(rm -rf /)"), "'$(rm -rf /)'");
        assert_eq!(shell_quote("a\nb"), "'a\nb'");
        assert_eq!(shell_quote("中文✅"), "'中文✅'");
    }

    #[test]
    fn ps_quote_keeps_every_character_literal() {
        assert_eq!(ps_quote("plain"), "'plain'");
        assert_eq!(
            ps_quote("C:\\Program Files\\x.exe"),
            "'C:\\Program Files\\x.exe'"
        );
        assert_eq!(ps_quote("it''s"), "'it''''s'");
        assert_eq!(ps_quote("$var & `b"), "'$var & `b'");
        assert_eq!(ps_quote("a\nb"), "'a\nb'");
    }
}

/// Open a real system console. Only argv and private generated scripts cross
/// the platform boundary; caller text never becomes cmd.exe or AppleScript.
pub(crate) fn open_terminal(
    command: &crate::adapters::AgentToolCommand,
    mut files: Vec<crate::platform::runtime_file::RuntimeFile>,
    home: &crate::workspace::home::NoEndingHome,
) -> Result<std::path::PathBuf> {
    if command.program.contains('\0') || command.args.iter().any(|a| a.contains('\0')) {
        return Err(other("启动参数含 NUL"));
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = crate::platform::runtime_file::RuntimeFile::create(b"", "command")?;
        files.push(file);
        let cleanup = files
            .iter()
            .map(|f| shell_quote(&f.path().parent().unwrap().to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        let script = terminal_script(command, home, &cleanup);
        let path = files.last().unwrap().path().to_owned();
        std::fs::write(&path, script)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        let status = std::process::Command::new("/usr/bin/open")
            .args(["-a", "Terminal"])
            .arg(&path)
            .status()?;
        if !status.success() {
            return Err(other("无法打开系统终端"));
        }
        // The terminal script now owns cleanup, including long first messages.
        for file in files {
            let _ = file.persist();
        }
        Ok(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = command.clone();
        if std::path::Path::new(&command.program)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        {
            let (node, entry) =
                super::exec_resolver::npm_entry(std::path::Path::new(&command.program))
                    .ok_or_else(|| {
                        other("该批处理启动器无法安全传递参数，请安装原生或已识别的 npm 启动器")
                    })?;
            command.program = node.to_string_lossy().into_owned();
            command.args.insert(0, entry.to_string_lossy().into_owned());
        }
        let mut script = String::from("$ErrorActionPreference='Stop'\nRemove-Item Env:NOENDING_TERMINAL_ID,Env:NOENDING_SESSION_ACCESS,Env:NOENDING_TERMINAL_RPC_SOCKET -ErrorAction SilentlyContinue\n$p = New-Object System.Diagnostics.ProcessStartInfo\n$p.UseShellExecute=$false\n");
        script.push_str(&format!(
            "$p.EnvironmentVariables['NOENDING_HOME']={}\n",
            ps_quote(&home.root_str())
        ));
        script.push_str(&format!(
            "$p.FileName={}\n$p.Arguments={}\n",
            ps_quote(&command.program),
            ps_quote(&windows_argv(&command.args))
        ));
        if let Some(cwd) = &command.cwd {
            script.push_str(&format!(
                "$p.WorkingDirectory={}\n",
                ps_quote(&cwd.to_string_lossy())
            ));
        }
        script.push_str("$child=[System.Diagnostics.Process]::Start($p)\n$child.WaitForExit()\nexit $child.ExitCode\n");
        let file = crate::platform::runtime_file::RuntimeFile::create(script.as_bytes(), "ps1")?;
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(
            script
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let marker = file.path().to_owned();
        let program = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut child = std::process::Command::new(program)
            .args(["-NoLogo", "-NoProfile", "-EncodedCommand", &encoded])
            .creation_flags(0x00000010)
            .spawn()?;
        files.push(file);
        std::thread::spawn(move || {
            let _ = child.wait();
            drop(files);
        });
        Ok(marker)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (files, home);
        Err(other("此平台尚不支持外部系统终端"))
    }
}

#[cfg(any(windows, test))]
fn windows_argv(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            let mut out = String::from("\"");
            let mut slashes = 0;
            for ch in arg.chars() {
                if ch == '\\' {
                    slashes += 1;
                    continue;
                }
                if ch == '"' {
                    out.push_str(&"\\".repeat(slashes * 2 + 1));
                } else {
                    out.push_str(&"\\".repeat(slashes));
                }
                out.push(ch);
                slashes = 0;
            }
            out.push_str(&"\\".repeat(slashes * 2));
            out.push('"');
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn external_windows_arguments_quote_empty_values_quotes_and_trailing_backslashes() {
    assert_eq!(
        windows_argv(&["".into(), "two words".into()]),
        r#""" "two words""#
    );
    assert_eq!(
        windows_argv(&["a\"b".into(), r"C:\with spaces\".into()]),
        r#""a\"b" "C:\with spaces\\""#
    );
    let literal = "$(id) & %PATH% \n中文";
    assert_eq!(windows_argv(&[literal.into()]), format!("\"{literal}\""));
}

#[cfg(target_os = "macos")]
fn terminal_script(
    command: &crate::adapters::AgentToolCommand,
    home: &crate::workspace::home::NoEndingHome,
    cleanup: &str,
) -> String {
    let mut script = String::from("#!/bin/sh\nunset NOENDING_TERMINAL_ID NOENDING_SESSION_ACCESS NOENDING_TERMINAL_RPC_SOCKET\n");
    script.push_str(&format!(
        "trap {} EXIT\n",
        shell_quote(&format!("/bin/rm -rf -- {cleanup}"))
    ));
    if let Some(cwd) = &command.cwd {
        script.push_str(&format!(
            "cd {} || exit 1\n",
            shell_quote(&cwd.to_string_lossy())
        ));
    }
    script.push_str(&format!(
        "export NOENDING_HOME={}\n",
        shell_quote(&home.root_str())
    ));
    use_cli_node_in_shell(&mut script, &command.program);
    script.push_str(&shell_quote(&command.program));
    for arg in &command.args {
        script.push(' ');
        script.push_str(&shell_quote(arg));
    }
    script.push_str("\nexit $?\n");
    script
}

#[test]
#[cfg(target_os = "macos")]
fn system_terminal_script_preserves_literal_arguments_and_cleans_only_its_files() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("must-not-exist");
    let cwd = root.path().join("spaces ' and 中文");
    std::fs::create_dir(&cwd).unwrap();
    let home =
        crate::workspace::home::NoEndingHome::new(root.path().to_str().unwrap(), None).unwrap();
    let payload = format!(
        "$(touch {}) `echo unsafe` \n中文 ' \" &",
        sentinel.display()
    );
    let command = crate::adapters::AgentToolCommand {
        program: "/usr/bin/printf".into(),
        args: vec!["%s\\0".into(), payload.clone(), "".into()],
        cwd: Some(cwd),
    };
    let cleanup = shell_quote(&root.path().to_string_lossy());
    let script = terminal_script(&command, &home, &cleanup);
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, [payload.as_bytes(), b"\0\0"].concat());
    assert!(!sentinel.exists());
    assert!(outside.path().exists());
    assert!(!root.path().exists());
}
