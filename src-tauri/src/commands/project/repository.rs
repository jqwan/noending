//! Display-only equivalence across authorized workspaces. Never an address,
//! access check, or a replacement for a local project's identity.
use crate::error::Result;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub(super) fn keys(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut statement = conn.prepare(
        "SELECT p.id,g.metadata FROM projects p JOIN git_identities g ON g.id=p.git_id
         WHERE p.visibility='normal' AND NOT EXISTS
            (SELECT 1 FROM project_agents a WHERE a.project_id=p.id)",
    )?;
    let mut keys = HashMap::new();
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        if let Some(key) = from_metadata(&row.get::<_, String>(1)?) {
            keys.insert(row.get(0)?, key);
        }
    }
    Ok(keys)
}

fn from_metadata(metadata: &str) -> Option<String> {
    let metadata: serde_json::Value = serde_json::from_str(metadata).ok()?;
    let remotes = metadata.get("remotes")?.as_object()?;
    // An arbitrary first remote may be a common upstream of different forks.
    let remote = match remotes.get("origin") {
        Some(origin) => origin,
        None if remotes.len() == 1 => remotes.values().next()?,
        _ => return None,
    };
    fingerprint(remote.as_str()?)
}

fn fingerprint(raw: &str) -> Option<String> {
    if raw.contains(['?', '#', '\\']) || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let (host, path, port) = if let Some((_, rest)) = raw.split_once("://") {
        let url = url::Url::parse(raw).ok()?;
        let path = rest.split_once('/')?.1;
        let port = match url.scheme() {
            "https" | "http" => url.port().map(|n| format!(":{}:{n}", url.scheme())),
            "ssh" if matches!(url.username(), "" | "git") => {
                url.port().filter(|n| *n != 22).map(|n| format!(":ssh:{n}"))
            }
            _ => return None,
        };
        (url.host_str()?.to_ascii_lowercase(), path, port)
    } else {
        let (host, path) = raw.strip_prefix("git@")?.split_once(':')?;
        (host.to_ascii_lowercase(), path, None)
    };
    // Reject relative/local paths, encoded separators and ambiguous aliases.
    if !host.contains('.')
        || host.split('.').any(|part| {
            part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        || host.parse::<std::net::IpAddr>().is_ok()
        || host.ends_with(".localhost")
    {
        return None;
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    if !path.contains('/')
        || path.split('/').any(|s| {
            matches!(s, "" | "." | "..")
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return None;
    }
    let path = if host == "github.com" {
        path.to_ascii_lowercase()
    } else {
        path.to_owned()
    };
    let identity = format!(
        "noending:repository:v1:{host}{}/{path}",
        port.unwrap_or_default()
    );
    Some(format!("{:x}", Sha256::digest(identity)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repository_identity_uses_the_fetch_origin_without_credentials_or_local_paths() {
        let key = fingerprint("https://alice:secret@Forge.EXAMPLE/org/lib.git/").unwrap();
        assert_eq!(key.len(), 64);
        assert!(key.bytes().all(|c| c.is_ascii_hexdigit()));
        for raw in [
            "git@forge.example:org/lib.git",
            "ssh://git@forge.example:22/org/lib",
            "https://forge.example/org/lib",
        ] {
            assert_eq!(fingerprint(raw).as_ref(), Some(&key));
        }
        for raw in [
            "ssh://git@forge.example:2222/org/lib",
            "https://other.example/org/lib",
            "https://forge.example/org/Lib",
            "https://forge.example/fork/lib",
        ] {
            assert_ne!(fingerprint(raw).unwrap(), key);
        }
        for raw in [
            "file:///org/lib",
            "/org/lib",
            "C:/org/lib",
            "git@alias:org/lib",
            "https://forge.example/org/../lib",
            "https://forge.example/org/lib?token=secret",
            "https://forge.example/org/%2Flib",
            "https://localhost/org/lib",
        ] {
            assert!(fingerprint(raw).is_none());
        }
        assert_eq!(
            from_metadata(r#"{"remotes":{"up":"git@forge.example:org/lib.git"}}"#),
            Some(key.clone())
        );
        assert_eq!(
            from_metadata(
                r#"{"remotes":{"origin":"https://forge.example/org/lib","up":"https://forge.example/team/lib"}}"#
            ),
            Some(key)
        );
        assert_eq!(
            from_metadata(
                r#"{"remotes":{"fork":"https://forge.example/org/lib","up":"https://forge.example/team/lib"}}"#
            ),
            None
        );
        assert_eq!(
            from_metadata(
                r#"{"remotes":{"origin":"/local","up":"https://forge.example/team/lib"}}"#
            ),
            None
        );
    }
}
