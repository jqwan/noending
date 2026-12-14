//! Schannel can fail to acquire credentials under a restricted token
//! (SEC_E_NO_CREDENTIALS). Codex selects its rustls client when given a
//! PEM bundle. Supply only existing Windows TLS roots, never personal keys.
use crate::error::Result;
use portable_pty::CommandBuilder;
use schannel::{cert_context::ValidUses, cert_store::CertStoreBuilder};
use std::{fs::File, io::Write, os::windows::fs::OpenOptionsExt, path::Path};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

const CA: &str = "CODEX_CA_CERTIFICATE";
const ROOTS: &str = "roots.pem";
const SERVER_AUTH: &str = "1.3.6.1.5.5.7.3.1";

pub(super) struct Bundle {
    // Keep both names stable until the terminal exits. Release the handles
    // before TempDir removes the files.
    _file: File,
    _parent: File,
    dir: tempfile::TempDir,
}

impl Bundle {
    pub(super) fn directory(&self) -> &Path {
        self.dir.path()
    }
}

fn windows_roots() -> std::io::Result<String> {
    let mut store = CertStoreBuilder::new();
    store.read_only();
    let blocked = store
        .open_current_user("Disallowed")?
        .certs()
        .map(|cert| cert.to_der().to_owned())
        .collect::<std::collections::HashSet<_>>();
    let mut pem = String::new();
    for cert in store.open_current_user("ROOT")?.certs() {
        let tls = match cert.valid_uses() {
            Ok(ValidUses::All) => true,
            Ok(ValidUses::Oids(uses)) => uses.iter().any(|oid| oid == SERVER_AUTH),
            Err(_) => false,
        };
        if tls && cert.is_time_valid()? && !blocked.contains(cert.to_der()) {
            pem.push_str(&cert.to_pem()?);
        }
    }
    Ok(pem)
}

pub(super) fn configure(
    cmd: &mut CommandBuilder,
    sandbox: Option<&Path>,
) -> Result<Option<Bundle>> {
    if [CA, "SSL_CERT_FILE"]
        .iter()
        .any(|key| cmd.get_env(key).is_some_and(|v| !v.is_empty()))
    {
        return Ok(None);
    }
    // An unavailable or empty store must not break local/offline commands.
    // Leave the CLI's default certificate verification in place in that case.
    let Ok(pem) = windows_roots() else {
        return Ok(None);
    };
    if pem.is_empty() {
        return Ok(None);
    }
    let bundle = write_bundle(sandbox, &pem)?;
    cmd.env(CA, bundle.directory().join(ROOTS));
    Ok(Some(bundle))
}

fn write_bundle(sandbox: Option<&Path>, pem: &str) -> Result<Bundle> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("ne-codex-ca-");
    let dir = match sandbox {
        Some(root) => builder.tempdir_in(root)?,
        None => builder.tempdir()?,
    };
    let parent = super::pin(dir.path(), true)?;
    let mut file = File::options()
        .create_new(true)
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .open(dir.path().join(ROOTS))?;
    file.write_all(pem.as_bytes())?;
    Ok(Bundle {
        _file: file,
        _parent: parent,
        dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn explicit_codex_and_openssl_certificates_take_precedence() {
        let root = tempfile::tempdir().unwrap();
        for key in [CA, "SSL_CERT_FILE"] {
            let mut cmd = CommandBuilder::new("codex");
            cmd.env_clear();
            cmd.env(key, "custom.pem");
            assert!(configure(&mut cmd, Some(root.path())).unwrap().is_none());
            assert_eq!(cmd.get_env(key).unwrap(), "custom.pem");
            if key != CA {
                assert!(cmd.get_env(CA).is_none());
            }
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn terminal_can_read_but_cannot_replace_the_temporary_roots() {
        let root = tempfile::tempdir().unwrap();
        let bundle = write_bundle(Some(root.path()), "original").unwrap();
        let path = bundle.directory().join(ROOTS);
        assert!(fs::write(&path, "replaced").is_err());
        assert!(fs::rename(&path, root.path().join("old.pem")).is_err());
        assert!(fs::rename(bundle.directory(), root.path().join("old")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        drop(bundle);
        assert!(!path.parent().unwrap().exists());
    }
}
