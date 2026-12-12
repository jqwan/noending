//! A short-lived local hyperlink for an interactive CLI only. A debug executable
//! may have no installed URL handler. Keep the link tied to the exact resident
//! desktop, never dispatch it through a second app or the mobile/API server.
use http_body_util::Full;
use hyper::{body::Bytes, server::conn::http1, service::service_fn, Method, Request, Response};
use hyper_util::rt::TokioIo;
use std::{
    convert::Infallible,
    net::{Ipv4Addr, TcpListener},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

const LIFETIME: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Links(Mutex<Option<Link>>);
struct Link {
    port: u16,
    token: Uuid,
    created: Instant,
    opened: Arc<AtomicBool>,
}

impl Links {
    pub(super) fn offer(&self, app: &tauri::AppHandle) -> Option<(u16, Uuid)> {
        let mut active = self.0.lock().ok()?;
        // Repeated CLI attempts share one listener. It never follows the
        // workspace to another instance and can only focus this settings card.
        if let Some(link) = active.as_ref() {
            if !link.opened.load(Ordering::Acquire) && link.created.elapsed() < LIFETIME {
                return Some((link.port, link.token));
            }
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let port = listener.local_addr().ok()?.port();
        let token = Uuid::new_v4();
        let opened = Arc::new(AtomicBool::new(false));
        *active = Some(Link {
            port,
            token,
            opened: opened.clone(),
            created: Instant::now(),
        });
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                opened.store(true, Ordering::Release);
                return;
            };
            let host = format!("127.0.0.1:{port}");
            let path = format!("/settings/background/{token}");
            let _ = tokio::time::timeout(LIFETIME, async {
                while !opened.load(Ordering::Acquire) {
                    let Ok((socket, _)) = listener.accept().await else {
                        break;
                    };
                    let service = service_fn(|req| {
                        let status = resolve(&req, &host, &path);
                        if status == 204 && !opened.swap(true, Ordering::AcqRel) {
                            super::open_settings(&app);
                        }
                        std::future::ready(Ok::<_, Infallible>(response(status, req.method())))
                    });
                    let mut http = http1::Builder::new();
                    http.keep_alive(false).max_buf_size(8192);
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        http.serve_connection(TokioIo::new(socket), service),
                    )
                    .await;
                }
            })
            .await;
            opened.store(true, Ordering::Release);
        });
        Some((port, token))
    }
}

// Browsers without Fetch Metadata, pasted URLs and link preview clients
// must not trigger a window change just by fetching a page.
const CONFIRM: &str = r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="color-scheme" content="light dark"><title>NoEnding</title><form method="post"><button>打开 NoEnding 后台设置</button></form></html>"#;
const OPENED: &str = r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="color-scheme" content="light dark"><title>NoEnding</title><p>已请求打开 NoEnding 后台设置，可以关闭此页。</p></html>"#;

fn response(status: u16, method: &Method) -> Response<Full<Bytes>> {
    let (status, body) = match (status, method) {
        (200, _) => (200, CONFIRM),
        (204, &Method::POST) => (200, OPENED),
        _ => (status, ""),
    };
    Response::builder()
        .status(status)
        .header("Cache-Control", "no-store")
        // no-referrer would also strip the Origin of the same-origin form
        // POST. Keep the origin check and never send the path off-site.
        .header("Referrer-Policy", "same-origin")
        .header(
            "Content-Security-Policy",
            "default-src 'none'; form-action 'self'; frame-ancestors 'none'",
        )
        .header("Content-Type", "text/html; charset=utf-8")
        .body(Full::new(Bytes::from_static(body.as_bytes())))
        .unwrap()
}

fn resolve<B>(req: &Request<B>, host: &str, path: &str) -> u16 {
    let header = |key: &str| {
        req.headers()
            .get(key)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    if req.uri().to_string() != path
        || header("host") != host
        || req.headers().contains_key("purpose")
        || req.headers().contains_key("sec-purpose")
    {
        return 404;
    }
    match *req.method() {
        Method::GET
            if header("sec-fetch-mode") == "navigate"
                && header("sec-fetch-dest") == "document"
                && header("sec-fetch-site") == "none"
                && header("sec-fetch-user") == "?1" =>
        {
            204
        }
        Method::GET => 200,
        Method::POST if header("origin") == format!("http://{host}") => 204,
        _ => 404,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_requests_and_unrelated_links_do_not_activate_the_desktop() {
        let host = "127.0.0.1:1234";
        let path = "/settings/background/random";
        let request = || Request::get(path).header("host", host);
        let click = || {
            request()
                .header("Sec-Fetch-Mode", "navigate")
                .header("Sec-Fetch-User", "?1")
                .header("Sec-Fetch-Site", "none")
                .header("Sec-Fetch-Dest", "document")
        };
        let status = |r: hyper::http::request::Builder| resolve(&r.body(()).unwrap(), host, path);
        assert_eq!(status(request()), 200);
        assert_eq!(
            response(status(request()), &Method::GET).headers()["referrer-policy"],
            "same-origin"
        );
        assert_eq!(
            status(request().method("POST").header("Origin", "null")),
            404
        );
        assert_eq!(response(204, &Method::GET).status(), 204);
        assert_eq!(response(204, &Method::POST).status(), 200);
        assert_eq!(status(click()), 204);
        assert_eq!(status(click().header("Sec-Purpose", "prefetch")), 404);
        assert_eq!(status(click().uri("/settings/background/other")), 404);
        assert_eq!(status(click().uri("/stop")), 404);
        assert_eq!(
            status(
                request()
                    .method("POST")
                    .header("Origin", "http://example.test")
            ),
            404
        );
        assert_eq!(
            status(
                request()
                    .method("POST")
                    .header("Origin", format!("http://{host}"))
            ),
            204
        );
        assert_eq!(
            resolve(&click().body(()).unwrap(), "example.test", path),
            404
        );
    }
}
