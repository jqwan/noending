//! A Windows process container can deny Codex its own stdio named pipes.
//! Give only that launch a loopback MCP endpoint. The token authorizes this
//! transport only; every tool still goes through the terminal RPC verifier.
use super::{Backend, Server};
use crate::session_control::terminal_rpc::Client;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header, Method, Request, Response, StatusCode,
};
use rmcp::{
    model::ClientJsonRpcMessage,
    service::{serve_directly, RoleServer},
    transport::OneshotTransport,
};
use sha2::{Digest, Sha256};
use std::{
    convert::Infallible,
    io,
    net::{Ipv4Addr, TcpListener},
    sync::Arc,
};
use tokio::sync::watch;

pub(crate) const TOKEN_ENV: &str = "NOENDING_TERMINAL_MCP_TOKEN";

pub(crate) struct Endpoint {
    pub address: String,
    pub token: String,
    _stop: watch::Sender<bool>,
}

impl Endpoint {
    pub fn start(client: Arc<Client>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?.to_string();
        let token =
            uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string();
        let auth = Sha256::digest(format!("Bearer {token}")).into();
        let (stop, rx) = watch::channel(false);
        let host = address.clone();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("terminal-mcp".into())
            .spawn(move || {
                let server = Arc::new(Server::new(Backend::Terminal(client.clone())));
                runtime.block_on(crate::remote::accept_loop(listener, rx, move |req| {
                    handle(req, host.clone(), auth, server.clone())
                }));
                client.close();
                runtime.shutdown_background();
            })?;
        Ok(Self {
            address,
            token,
            _stop: stop,
        })
    }
}

type ResponseBody = Response<Full<Bytes>>;
fn empty(status: StatusCode) -> Result<ResponseBody, Infallible> {
    let mut response = Response::new(Full::default());
    *response.status_mut() = status;
    Ok(response)
}

async fn handle(
    req: Request<Incoming>,
    host: String,
    auth: [u8; 32],
    server: Arc<Server>,
) -> Result<ResponseBody, Infallible> {
    let headers = req.headers();
    if req.uri().path() != "/mcp"
        || headers.contains_key(header::ORIGIN)
        || !headers
            .get(header::HOST)
            .is_some_and(|h| h.as_bytes() == host.as_bytes())
        || !headers
            .get(header::AUTHORIZATION)
            .is_some_and(|h| <[u8; 32]>::from(Sha256::digest(h.as_bytes())) == auth)
    {
        return empty(StatusCode::FORBIDDEN);
    }
    if req.method() != Method::POST {
        return empty(StatusCode::METHOD_NOT_ALLOWED);
    }
    let Ok(bytes) = Limited::new(req.into_body(), 4 * 1024 * 1024)
        .collect()
        .await
    else {
        return empty(StatusCode::PAYLOAD_TOO_LARGE);
    };
    let Ok(message) = serde_json::from_slice::<ClientJsonRpcMessage>(&bytes.to_bytes()) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    match message {
        ClientJsonRpcMessage::Notification(_) => return empty(StatusCode::ACCEPTED),
        ClientJsonRpcMessage::Request(_) => {}
        _ => return empty(StatusCode::BAD_REQUEST),
    }
    let (transport, mut rx) = OneshotTransport::<RoleServer>::new(message);
    let _running = serve_directly(server, transport, None);
    let Some(reply) = rx.recv().await else {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let Ok(body) = serde_json::to_vec(&reply) else {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut response = Response::new(Full::new(Bytes::from(body)));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    Ok(response)
}

#[test]
fn loopback_requires_launch_token_and_rejects_browser_requests() {
    use std::{
        io::{Read, Write},
        net::TcpStream,
    };
    let client = Client::new(
        std::env::temp_dir().join("unused"),
        "test".into(),
        "test".into(),
        None,
        true,
    );
    let endpoint = Endpoint::start(client).unwrap();
    let request = |token: &str, host: &str, extra: &str| {
        let mut s = TcpStream::connect(&endpoint.address).unwrap();
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
        write!(s,"POST /mcp HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        let mut response = String::new();
        s.read_to_string(&mut response).unwrap();
        response
    };
    assert!(request("wrong", &endpoint.address, "").starts_with("HTTP/1.1 403"));
    assert!(request(&endpoint.token, "another.host", "").starts_with("HTTP/1.1 403"));
    assert!(request(
        &endpoint.token,
        &endpoint.address,
        "Origin: https://example.invalid\r\n"
    )
    .starts_with("HTTP/1.1 403"));
    let tools = request(&endpoint.token, &endpoint.address, "");
    assert!(tools.contains("session_identity") && !tools.contains("service_restart"));
    let address = endpoint.address.clone();
    drop(endpoint);
    for _ in 0..100 {
        if TcpStream::connect(&address).is_err() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("listener outlived the terminal");
}
