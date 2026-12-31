use super::*;
use url::Host;

pub(crate) fn local(label: &str, url: &Url) -> bool {
    (label == "main" || label.starts_with("panel-"))
        && (matches!(
            (url.scheme(), url.host_str()),
            ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
        ) && url.port().is_none()
            || cfg!(debug_assertions)
                && url.origin().ascii_serialization() == "http://localhost:1420")
}

fn text(raw: &str, max: usize) -> bool {
    !raw.trim().is_empty()
        && raw.chars().count() <= max
        && !raw
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

fn address(raw: Option<&str>, kind: AppKind) -> CliResult<()> {
    let bad = || invalid("地址无效，不能包含凭据或指向 NoEnding 宿主");
    let raw = raw
        .filter(|s| text(s, 4096) && !s.contains('\\'))
        .ok_or_else(bad)?;
    let checked = if kind == AppKind::Service {
        if raw.contains("{port}") {
            let authority = raw
                .split_once("://")
                .ok_or_else(bad)?
                .1
                .split(['/', '?', '#'])
                .next()
                .ok_or_else(bad)?;
            if !authority.ends_with(":{port}") || raw.matches("{port}").count() != 1 {
                return Err(invalid("动态端口占位符只能用于服务端口"));
            }
        }
        raw.replace("{port}", "54321")
    } else {
        raw.to_owned()
    };
    let url = Url::parse(&checked).map_err(|_| bad())?;
    let host = url.host_str().ok_or_else(bad)?.trim_end_matches('.');
    if !url.username().is_empty()
        || url.password().is_some()
        || host.is_empty()
        || host.eq_ignore_ascii_case("tauri.localhost")
        || host.ends_with(".localhost")
        || url.port() == Some(0)
    {
        return Err(bad());
    }
    let sensitive = |key: &str| {
        let key = key.to_ascii_lowercase();
        matches!(
            key.as_str(),
            "code" | "key" | "sig" | "auth" | "session" | "jwt"
        ) || [
            "token",
            "secret",
            "password",
            "credential",
            "signature",
            "api_key",
            "apikey",
            "api-key",
        ]
        .iter()
        .any(|p| key.contains(p))
    };
    if url.query_pairs().any(|(key, _)| sensitive(&key))
        || url.fragment().is_some_and(|f| {
            url::form_urlencoded::parse(f.as_bytes()).any(|(key, _)| sensitive(&key))
        })
    {
        return Err(invalid("请勿保存带认证信息的地址"));
    }
    if kind == AppKind::Mcp {
        if !raw.starts_with("ui://") || url.scheme() != "ui" {
            return Err(invalid("MCP App 需要 ui:// 资源地址"));
        }
        return Ok(());
    }
    let loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some_and(|v| v.is_loopback())
        }
        _ => host == "localhost",
    };
    if !matches!(url.scheme(), "http" | "https") || loopback && url.port() == Some(1420) {
        return Err(bad());
    }
    if kind == AppKind::Service
        && !matches!(url.host(), Some(Host::Domain("localhost")))
        && !matches!(url.host(),Some(Host::Ipv4(ip)) if ip.is_loopback())
        && !matches!(url.host(),Some(Host::Ipv6(ip)) if ip.is_loopback())
    {
        return Err(invalid("服务地址必须是本机回环 HTTP 或 HTTPS 地址"));
    }
    Ok(())
}

impl App {
    pub(super) fn validate(&self) -> CliResult<()> {
        if !text(&self.name, 100) {
            return Err(invalid("应用名称需为 1 至 100 个字符"));
        }
        if self.kind != AppKind::Web {
            let path = self
                .directory
                .as_deref()
                .ok_or_else(|| invalid("缺少应用目录"))?;
            let directory = std::path::Path::new(path);
            #[cfg(windows)]
            let local = matches!(directory.components().next(),
                Some(std::path::Component::Prefix(p)) if matches!(p.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)));
            #[cfg(not(windows))]
            let local = !path.starts_with("//");
            if !text(path, 4096)
                || !local
                || !directory.is_absolute()
                || directory.parent().is_none()
                || directory
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
            {
                return Err(invalid(
                    "应用目录必须为本机绝对路径，不能指向根目录或包含 ..",
                ));
            }
        } else if self.directory.is_some() {
            return Err(invalid("网页不接受应用目录"));
        }
        if matches!(self.kind, AppKind::Service | AppKind::Mcp) {
            if !self.start.as_ref().is_some_and(|args| {
                !args.is_empty()
                    && args.len() <= 128
                    && args.iter().all(|arg| text(arg, 4096))
                    && args.iter().map(String::len).sum::<usize>() <= 16384
            }) {
                return Err(invalid("请提供启动程序与参数数组"));
            }
        } else if self.start.is_some() {
            return Err(invalid("网页和静态目录不能配置启动命令"));
        }
        if self.kind != AppKind::Static {
            address(self.url.as_deref(), self.kind)?;
        } else if self.url.is_some() {
            return Err(invalid("静态目录不接受外部地址"));
        }
        Ok(())
    }
}

impl Panel {
    pub(super) fn validate(&self, catalog: &Catalog, actor: Option<&Access>) -> CliResult<()> {
        if !text(&self.title, 200) {
            return Err(invalid("面板标题需为 1 至 200 个字符"));
        }
        match self.kind {
            PanelKind::Web if self.app_id.is_none() => address(self.url.as_deref(), AppKind::Web),
            PanelKind::App if self.url.is_none() => {
                let app = &catalog
                    .find(
                        self.app_id
                            .as_deref()
                            .ok_or_else(|| invalid("缺少应用 ID"))?,
                    )?
                    .app;
                if !allowed(app, actor) {
                    return Err(access::denied());
                }
                Ok(())
            }
            PanelKind::Terminal if actor.is_some() => Err(access::denied()),
            PanelKind::Terminal if self.app_id.is_none() && self.url.is_none() => Ok(()),
            _ => Err(invalid("面板参数与类型不符")),
        }
    }
}
