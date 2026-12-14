//! Personal clients share the mobile business routes but never the cookie
//! credential or the signed workspace-to-workspace transport.
use super::{header, response, tailscale, HttpResponse, Method, StatusCode};

pub(super) const CLIENT: &str = "x-noending-client";
pub(super) const DEVICE: &str = "x-noending-device";
const DESKTOP: &str = "tauri://localhost";

pub(super) fn verified(origin: &str, status: &tailscale::Status) -> bool {
    origin == DESKTOP || status.client_addresses(origin).is_some()
}

fn one<'a>(headers: &'a header::HeaderMap, key: &str) -> Option<&'a str> {
    let mut values = headers.get_all(key).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

// A browser sends the requested header *names*, not their values. It cannot
// present this preflight as a pairing or as an authenticated operation.
fn preflight(headers: &header::HeaderMap) -> bool {
    if headers.contains_key(CLIENT)
        || headers.contains_key(DEVICE)
        || headers.contains_key(header::AUTHORIZATION)
        || !matches!(
            one(headers, "access-control-request-method"),
            Some("GET" | "POST")
        )
    {
        return false;
    }
    let Some(names) = one(headers, "access-control-request-headers") else {
        return false;
    };
    let mut client = false;
    for name in names.split(',').map(str::trim) {
        if name.eq_ignore_ascii_case(CLIENT) {
            client = true;
        } else if !name.eq_ignore_ascii_case(DEVICE)
            && !name.eq_ignore_ascii_case("authorization")
            && !name.eq_ignore_ascii_case("content-type")
        {
            return false;
        }
    }
    client
}

pub(super) fn origin<'a>(
    headers: &'a header::HeaderMap,
    method: &Method,
    status: &tailscale::Status,
) -> Option<&'a str> {
    let origin = one(headers, "origin")?;
    if !verified(origin, status) || headers.contains_key(header::COOKIE) {
        return None;
    }
    if origin == DESKTOP {
        // The native Rust client never uses a browser request or preflight.
        if headers
            .keys()
            .any(|key| key.as_str().starts_with("sec-fetch-"))
            || method == Method::OPTIONS
        {
            return None;
        }
    } else if headers.contains_key("sec-fetch-mode")
        && one(headers, "sec-fetch-mode") != Some("cors")
    {
        return None;
    }
    if method == Method::OPTIONS {
        return preflight(headers).then_some(origin);
    }
    (matches!(*method, Method::GET | Method::POST)
        && one(headers, CLIENT) == Some("v1")
        && !headers.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
        && !headers.contains_key(header::ACCESS_CONTROL_REQUEST_HEADERS))
    .then_some(origin)
}

// A stale tab may now share the replacement device's credential. Its
// optional expected ID can only narrow access, never authenticate a device.
pub(super) fn matches_device(headers: &header::HeaderMap, id: &str) -> bool {
    !headers.contains_key(DEVICE) || one(headers, DEVICE) == Some(id)
}

pub(super) fn bearer(headers: &header::HeaderMap) -> Option<&str> {
    let secret = one(headers, "authorization")?.strip_prefix("Bearer ")?;
    (secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit())).then_some(secret)
}

pub(super) fn options() -> HttpResponse {
    let mut reply = response(StatusCode::NO_CONTENT, "text/plain", "");
    let fields = reply.headers_mut();
    fields.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        header::HeaderValue::from_static("GET, POST"),
    );
    fields.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        header::HeaderValue::from_static(
            "X-NoEnding-Client, X-NoEnding-Device, Authorization, Content-Type",
        ),
    );
    reply
}

pub(super) fn cors(mut reply: HttpResponse, origin: &str) -> HttpResponse {
    if origin != DESKTOP {
        if let Ok(value) = header::HeaderValue::from_str(origin) {
            reply
                .headers_mut()
                .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
            reply.headers_mut().insert(
                header::VARY,
                header::HeaderValue::from_static(
                    "Origin, Access-Control-Request-Method, Access-Control-Request-Headers",
                ),
            );
        }
    }
    reply
}

// A page must be able to reconnect after the network changes. Restrict the
// browser to HTTPS API paths on this tailnet, without exposing a peer list in
// unauthenticated headers. The API still verifies exact origins on each call.
pub(super) fn mobile_policy(mut reply: HttpResponse, local: &str) -> HttpResponse {
    let Some((_, suffix)) = local
        .strip_prefix("https://")
        .and_then(|host| host.split_once('.'))
    else {
        return reply;
    };
    if !tailscale::valid_dns(suffix) {
        return reply;
    }
    if let Some(policy) = reply.headers_mut().get_mut(header::CONTENT_SECURITY_POLICY) {
        if let Ok(raw) = policy.to_str() {
            let updated = raw.replace(
                "connect-src 'self';",
                &format!("connect-src 'self' https://*.{suffix}/api/v1/;"),
            );
            if let Ok(value) = header::HeaderValue::from_str(&updated) {
                *policy = value;
            }
        }
    }
    reply
}

#[cfg(test)]
mod tests;
