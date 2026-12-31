//! A read-only, per-app origin. The random prefix is a capability, not a path
//! provided by the caller. Never publish the directory on an external interface.
use cap_std::fs::Dir;
use http_body_util::Full;
use hyper::{
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::TokioIo;
use std::{convert::Infallible, io::Read, net::TcpListener, path::Path, sync::Arc, time::Duration};

type Reply = Response<Full<Bytes>>;
const MAX_FILE: u64 = 32 * 1024 * 1024;

pub(super) struct Site(tauri::async_runtime::JoinHandle<()>);
impl Drop for Site {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Root {
    dir: Dir,
    host: String,
    prefix: String,
}

pub(super) fn serve(path: &Path) -> Result<(String, Site), String> {
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority()).map_err(super::err)?;
    if !dir.metadata("index.html").is_ok_and(|m| m.is_file()) {
        return Err("静态应用目录中缺少 index.html".into());
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(super::err)?;
    listener.set_nonblocking(true).map_err(super::err)?;
    let host = listener.local_addr().map_err(super::err)?.to_string();
    let prefix = format!("/{}/", uuid::Uuid::new_v4());
    let url = format!("http://{host}{prefix}");
    let root = Arc::new(Root { dir, host, prefix });
    let server = tauri::async_runtime::spawn(async move {
        let Ok(socket) = tokio::net::TcpListener::from_std(listener) else {
            return;
        };
        let mut clients = tokio::task::JoinSet::new();
        loop {
            while clients.try_join_next().is_some() {}
            if clients.len() >= 16 {
                clients.join_next().await;
                continue;
            }
            let Ok((stream, _)) = socket.accept().await else {
                break;
            };
            let root = root.clone();
            clients.spawn(async move {
                let service = service_fn(move |req| reply(root.clone(), req));
                let connection = http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(TokioIo::new(stream), service);
                let _ = tokio::time::timeout(Duration::from_secs(15), connection).await;
            });
        }
    });
    Ok((url, Site(server)))
}

async fn reply(root: Arc<Root>, req: Request<Incoming>) -> Result<Reply, Infallible> {
    let missing = || {
        let mut response = Response::new(Full::default());
        *response.status_mut() = StatusCode::NOT_FOUND;
        response
    };
    if req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        != Some(root.host.as_str())
        || !matches!(*req.method(), Method::GET | Method::HEAD)
    {
        return Ok(missing());
    }
    let Some(path) = req.uri().path().strip_prefix(&root.prefix) else {
        return Ok(missing());
    };
    let path = path.to_owned();
    let head = req.method() == Method::HEAD;
    Ok(
        tokio::task::spawn_blocking(move || file(&root.dir, &path, head))
            .await
            .ok()
            .flatten()
            .unwrap_or_else(missing),
    )
}

fn file(dir: &Dir, path: &str, head: bool) -> Option<Reply> {
    let mut decoded = Vec::with_capacity(path.len());
    let mut input = path.bytes();
    while let Some(b) = input.next() {
        decoded.push(if b == b'%' {
            let hi = (input.next()? as char).to_digit(16)?;
            let lo = (input.next()? as char).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    let mut name = String::from_utf8(decoded).ok()?;
    if name.is_empty() || name.ends_with('/') {
        name.push_str("index.html");
    }
    if name.contains(['\\', ':'])
        || name.chars().any(char::is_control)
        || name
            .split('/')
            .any(|s| s.is_empty() || s.starts_with('.') || s.ends_with([' ', '.']))
    {
        return None;
    }
    let mime = match Path::new(&name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "wasm" => "application/wasm",
        "txt" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "gif" => "image/gif",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    };
    // cap-std confines path resolution (including symlinks) to the opened root.
    let meta = dir.metadata(&name).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    if !head {
        dir.open(name)
            .ok()?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_FILE {
            return None;
        }
    }
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(
            header::CONTENT_LENGTH,
            if head { meta.len() } else { bytes.len() as u64 },
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .body(Full::new(Bytes::from(bytes)))
        .ok()
}
