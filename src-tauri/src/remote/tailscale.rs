//! Read-only detection; configuring Serve is a separate, explicit user action.
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Serialize)]
pub(super) struct Status {
    pub state: &'static str,
    pub message: &'static str,
    pub dns_name: Option<String>,
}
impl Status {
    pub fn new(state: &'static str, message: &'static str) -> Self {
        Self {
            state,
            message,
            dns_name: None,
        }
    }
}
pub(super) fn probe(port: Option<u16>) -> (Status, Option<String>) {
    let status = match run(&["status", "--json"]) {
        Ok(v) => v,
        Err(state) => return (state, None),
    };
    if status["BackendState"] != "Running" {
        return (
            Status::new(
                "not_logged_in",
                "Tailscale 未登录或未连接，请在 Tailscale 中检查。",
            ),
            None,
        );
    }
    let serve = match run(&["serve", "status", "--json"]) {
        Ok(v) => v,
        Err(_) => {
            return (
                Status::new("unavailable", "无法确认 Tailscale Serve 状态。"),
                None,
            )
        }
    };
    inspect(&status, &serve, port)
}

fn run(args: &[&str]) -> Result<Value, Status> {
    use std::{
        io::Read,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    // No shell, no config writes, no interactive login. GUI installs may not
    // populate the desktop process PATH.
    let mut candidates = vec![std::path::PathBuf::from("tailscale")];
    #[cfg(target_os = "macos")]
    candidates.extend(
        [
            "/opt/homebrew/bin/tailscale",
            "/usr/local/bin/tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ]
        .map(Into::into),
    );
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("ProgramFiles") {
        candidates.push(
            std::path::PathBuf::from(path)
                .join("Tailscale")
                .join("tailscale.exe"),
        );
    }
    let unavailable = || Status::new("unavailable", "Tailscale 当前不可用，请检查应用状态。");
    let mut child = None;
    for executable in candidates {
        let mut cmd = Command::new(executable);
        // The macOS app bundle selects GUI or CLI mode from its environment.
        #[cfg(target_os = "macos")]
        cmd.env("TAILSCALE_BE_CLI", "1");
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        match cmd.spawn() {
            Ok(process) => {
                child = Some(process);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(unavailable()),
        }
    }
    let Some(mut child) = child else {
        return Err(Status::new(
            "not_installed",
            "未找到 Tailscale 命令，请安装并确认 CLI 可用。",
        ));
    };
    const LIMIT: u64 = 4 * 1024 * 1024;
    let stdout = child.stdout.take().ok_or_else(unavailable)?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let exit = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(unavailable());
            }
        }
    };
    let bytes = reader
        .join()
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    if !exit.success() || bytes.len() as u64 > LIMIT {
        return Err(unavailable());
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| Status::new("unavailable", "无法读取 Tailscale 状态。"))
}

fn inspect(status: &Value, serve: &Value, port: Option<u16>) -> (Status, Option<String>) {
    let Some(dns) = status["Self"]["DNSName"]
        .as_str()
        .map(|s| s.trim_end_matches('.'))
        .filter(|s| valid_dns(s))
    else {
        return (Status::new("unavailable", "无法确认私网 DNS 名称。"), None);
    };
    let mut verdict = Status {
        state: "serve_needed",
        message: "请在 Tailscale 中配置此回环端口的私有 HTTPS Serve。",
        dns_name: Some(dns.into()),
    };
    let Some(port) = port else {
        return (verdict, None);
    };
    let host = format!("{dns}:443");
    let proxy = format!("http://127.0.0.1:{port}");
    // Conservative: only recognize the default private HTTPS root mapping.
    // A user-owned different route is not ours to modify.
    // Inspect both persistent and reported foreground sessions. A matching
    // proxy proves routing only, never ownership of the rule.
    let foreground = &serve["Foreground"];
    if !(foreground.is_null() || foreground.is_object()) {
        return (
            Status::new("unavailable", "无法确认前台 Serve 配置结构。"),
            None,
        );
    }
    let configs =
        std::iter::once(serve).chain(foreground.as_object().into_iter().flat_map(|v| v.values()));
    let mut relevant = Vec::new();
    for config in configs {
        if !(config.is_object() || config.is_null()) {
            return (
                Status::new("unavailable", "无法确认 Serve 配置结构。"),
                None,
            );
        }
        let web_at_port = config["Web"]
            .as_object()
            .is_some_and(|entries| entries.keys().any(|key| key.ends_with(":443")));
        let funnel_at_port = config["AllowFunnel"].as_object().is_some_and(|entries| {
            entries
                .iter()
                .any(|(key, v)| key.ends_with(":443") && v.as_bool() == Some(true))
        });
        if funnel_at_port {
            verdict.state = "conflict";
            verdict.message = "检测到该 HTTPS 端口使用 Funnel，不能用于 NoEnding 私有联机。";
            return (verdict, None);
        }
        if !config["TCP"]["443"].is_null() || web_at_port {
            relevant.push(config);
        }
    }
    if relevant.is_empty() {
        return (verdict, None);
    }
    if let [config] = relevant.as_slice() {
        let handlers = &config["Web"][&host]["Handlers"];
        if config["TCP"]["443"]["HTTPS"].as_bool() == Some(true)
            && handlers.as_object().is_some_and(|h| h.len() == 1)
            && handlers["/"]["Proxy"].as_str() == Some(&proxy)
        {
            verdict.state = "ready";
            verdict.message = "检测到此回环端口的私有 HTTPS Serve 配置。";
            return (verdict, Some(format!("https://{dns}")));
        }
    }
    verdict.state = "conflict";
    verdict.message = "此 HTTPS 端口已有其他配置，请勿覆盖。";
    (verdict, None)
}

fn valid_dns(s: &str) -> bool {
    s.ends_with(".ts.net")
        && s.len() <= 253
        && s.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn foreground_rules_are_not_mistaken_for_an_unconfigured_port() {
        let dns = "sample.tail.ts.net";
        let status = json!({"Self":{"DNSName":format!("{dns}.")}});
        let matched = json!({"TCP":{"443":{"HTTPS":true}},"Web":{(format!("{dns}:443")):{"Handlers":{"/":{"Proxy":"http://127.0.0.1:17863"}}}}});
        let foreground = json!({"Foreground":{"session":matched.clone()}});
        assert_eq!(inspect(&status, &foreground, Some(17863)).0.state, "ready");
        assert_eq!(
            inspect(&status, &foreground, Some(17864)).0.state,
            "conflict"
        );
        let mut two = matched.clone();
        two["Foreground"] = json!({"session":matched});
        assert_eq!(inspect(&status, &two, Some(17863)).0.state, "conflict");
    }

    #[test]
    fn only_matching_private_https_is_ready() {
        let name = "sample.tail.ts.net";
        let state = json!({"Self":{"DNSName":format!("{name}.")}});
        let mut serve = json!({"TCP":{"443":{"HTTPS":true}},"Web":{(format!("{name}:443")):{"Handlers":{"/":{"Proxy":"http://127.0.0.1:17863"}}}}});
        assert_eq!(
            inspect(&state, &serve, Some(17863)).1,
            Some(format!("https://{name}"))
        );
        assert_eq!(inspect(&state, &serve, Some(17862)).0.state, "conflict");
        serve["AllowFunnel"] = json!({(format!("{name}:443")):true});
        assert_eq!(inspect(&state, &serve, Some(17863)).0.state, "conflict");
        assert!(inspect(&state, &serve, Some(17863)).1.is_none());
    }
}
