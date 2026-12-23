//! Desktop URI dispatch and quoting for embedded commands.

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
pub(crate) fn use_nvm_node_in_shell(script: &mut String, program: &str) {
    if let Some(bin) = super::exec_resolver::nvm_node_bin(std::path::Path::new(program)) {
        if std::env::join_paths([bin]).is_ok() {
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
        std::process::Command::new("open")
            .arg(uri)
            .status()
            .map_err(|e| other(format!("open {} 失败: {}", uri, e)))?;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;

    pub fn open_uri(uri: &str) -> Result<()> {
        let status = std::process::Command::new("cmd")
            .args(["/C", "start", "", uri])
            .status()
            .map_err(|e| other(format!("start {} 失败: {}", uri, e)))?;
        if !status.success() {
            return Err(other(format!("无法打开桌面应用: {uri}")));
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
