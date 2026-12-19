//! Bind Electron's session-producing scripts to the publisher's signed
//! distribution. Never execute a cached installer or unpack paths from it.
use super::{
    trust::{pinned, publisher, system},
    *,
};
use crate::external_session::ExternalHost;
use std::{
    io::{Read, Seek, SeekFrom},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub(super) const ZCODE_RUNTIME: &str = "resources/tools/runtime-host/zcode-runtime-host.exe";

pub(crate) struct Release {
    scheme: &'static str,
    image: &'static str,
    publisher: &'static str,
    updater: &'static str,
    resources: &'static [&'static str],
}

pub(crate) fn release(host: ExternalHost) -> Option<Release> {
    Some(match host {
        ExternalHost::ZCode => Release {
            scheme: "zcode",
            image: "ZCode.exe",
            publisher: "北京智谱华章科技股份有限公司",
            updater: "@zcodedesktop-updater",
            resources: &["resources/app.asar", "resources/glm/zcode.cjs"],
        },
        ExternalHost::QoderCn => Release {
            scheme: "qoder-cn",
            image: "Qoder CN.exe",
            publisher: "Alibaba Cloud Computing Co., Ltd.",
            updater: "qoder-cn-updater",
            resources: &["resources/app.asar"],
        },
        ExternalHost::Antigravity => Release {
            scheme: "antigravity",
            image: "Antigravity.exe",
            publisher: "Google LLC",
            updater: "antigravity-updater",
            resources: &["resources/app.asar", "resources/bin/language_server.exe"],
        },
        ExternalHost::WorkBuddy => Release {
            scheme: "workbuddy",
            image: "WorkBuddy.exe",
            publisher: "Tencent Technology (Shenzhen) Company Limited",
            updater: "workbuddy-updater",
            resources: &[
                "resources/app.asar",
                "resources/app.asar.unpacked/cli/dist/codebuddy-lite-wb.mjs",
            ],
        },
        ExternalHost::Dsh => Release {
            scheme: "dsh",
            image: "DeepSeek Harness.exe",
            publisher: "Hangzhou DeepSeek Artificial Intelligence Co., Ltd.",
            updater: "@deepseek-aidsh-desktop-updater",
            resources: &["resources/app.asar"],
        },
        _ => return None,
    })
}

impl Release {
    pub fn app(&self) -> Option<PathBuf> {
        let app = crate::platform::desktop::protocol_image(self.scheme)?;
        app.file_name()?
            .eq_ignore_ascii_case(self.image)
            .then_some(app)
    }

    // WorkBuddy registers a launcher while the signed desktop and its
    // resources are in versions/<version>. Do not select "latest" on disk.
    pub fn gui(&self, worker: &Path) -> Option<PathBuf> {
        let app = self.app()?;
        if self.scheme == "antigravity" {
            return (worker == app.parent()?.join("resources/bin/language_server.exe"))
                .then_some(app);
        }
        if self.scheme == "workbuddy" {
            let version = worker
                .parent()?
                .strip_prefix(app.parent()?.join("versions"))
                .ok()?;
            if version.components().count() != 1
                || !version.to_str()?.starts_with(|c: char| c.is_ascii_digit())
                || !version
                    .to_str()?
                    .bytes()
                    .all(|c| c.is_ascii_digit() || c == b'.')
                || worker.file_name()? != "WorkBuddy-app.exe"
            {
                return None;
            }
            return Some(worker.to_owned());
        }
        (worker == app).then_some(app)
    }

    fn installers(&self) -> Option<Vec<PathBuf>> {
        let root = dirs::data_local_dir()?.join(self.updater);
        let mut files = vec![root.join("installer.exe")];
        if let Ok(entries) = root.join("pending").read_dir() {
            files.extend(
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe")))
                    .take(2),
            );
        }
        // A fresh installation may not yet have an updater cache. Allow a
        // local copy of the official signed installer, never a user manifest.
        files.push(
            dirs::data_local_dir()?
                .join("NoEnding/installers")
                .join(format!("{}.exe", self.scheme)),
        );
        Some(files)
    }

    pub fn present(&self) -> bool {
        if self.scheme == "qoder-cn" {
            return self.app().is_some_and(|app| {
                app.parent().is_some_and(|dir| {
                    dir.join("resources/fast-update/qoder-fast-update-trust.exe")
                        .is_file()
                })
            });
        }
        self.app().is_some()
            && self
                .installers()
                .is_some_and(|paths| paths.iter().any(|p| p.is_file()))
    }

    pub fn verify(mut self, desktop: &super::trust::Desktop) -> Option<Vec<File>> {
        let app = desktop.app.as_path();
        if desktop.zcode_runtime.is_some() {
            if self.scheme != "zcode" {
                return None;
            }
            self.resources = &[
                "resources/app.asar",
                "resources/glm/zcode.cjs",
                ZCODE_RUNTIME,
            ];
        }
        let dir = app.parent()?;
        let registered = self.app()?;
        if self.scheme == "qoder-cn" {
            let images = super::qoder::verify_installation(app).ok()?;
            return (app == registered && self.app()? == registered).then_some(images);
        }
        let root = if self.scheme == "workbuddy" {
            registered.parent()?
        } else {
            dir
        };
        let files = self
            .installers()?
            .into_iter()
            .find_map(|source| self.check(root, dir, &source).ok())?;
        (self.app()? == registered).then_some(files)
    }

    fn check(&self, dir: &Path, runtime: &Path, source: &Path) -> io::Result<Vec<File>> {
        let mut installer = pinned(source)?;
        if publisher(source)? != self.publisher {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let (offset, length) = payload(&mut installer).ok_or(io::ErrorKind::InvalidData)?;
        // bsdtar needs a seekable archive. Keep a single non-replaceable file
        // handle throughout verification and only read fixed entries to stdout.
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("payload.7z");
        let mut archive = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(1)
            .open(&path)?;
        installer.seek(SeekFrom::Start(offset))?;
        if io::copy(&mut installer.take(length), &mut archive)? != length {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut files = Vec::new();
        let sys = system()?;
        let prefix = runtime
            .strip_prefix(dir)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let mut names = vec![PathBuf::from(self.image)];
        if self.scheme == "workbuddy" {
            names.push(prefix.join("WorkBuddy-app.exe"))
        }
        names.extend(self.resources.iter().map(|p| prefix.join(p)));
        // Solid archives can cost a full decompression for each resource.
        // Ask the system reader for their signed order and boundaries, then
        // compare a single stdout stream. Reject duplicate or missing members.
        let names = names
            .iter()
            .map(|n| {
                n.to_str()
                    .ok_or(io::ErrorKind::InvalidData)
                    .map(|n| n.replace('\\', "/"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let tar = |mode: &str| {
            let mut cmd = Command::new(sys.join("tar.exe"));
            cmd.current_dir(&sys)
                .env_clear()
                .env("SystemRoot", sys.parent().unwrap())
                .arg(mode)
                .arg(&path)
                .arg("--")
                .args(&names)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW);
            cmd
        };
        let listing = tar("-tvf").output()?;
        let mut remaining = names.clone();
        if !listing.status.success() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for line in String::from_utf8_lossy(&listing.stdout).lines() {
            let index = remaining
                .iter()
                .position(|n| line.ends_with(&format!(" {n}")))
                .ok_or(io::ErrorKind::InvalidData)?;
            let name = remaining.swap_remove(index);
            let size = line
                .split_ascii_whitespace()
                .nth(4)
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or(io::ErrorKind::InvalidData)?;
            let file = dir.join(&name);
            if !line.starts_with('-') || size == 0 || file.canonicalize()? != file {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let handle = pinned(&file)?;
            if handle.metadata()?.len() != size {
                return Err(io::ErrorKind::InvalidData.into());
            }
            files.push(handle);
        }
        if !remaining.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut child = tar("-xOf").spawn()?;
        let mut stream = child.stdout.take().unwrap();
        let same = files.iter_mut().all(|file| {
            file.metadata()
                .is_ok_and(|m| identical(file, &mut stream, m.len()))
        }) && matches!(stream.read(&mut [0]), Ok(0));
        drop(stream);
        if !child.wait()?.success() || !same {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(files)
    }
}

fn identical(local: &mut File, mut original: impl Read, mut left: u64) -> bool {
    let mut a = vec![0; 128 * 1024];
    let mut b = vec![0; a.len()];
    if left == 0 {
        return false;
    }
    while left != 0 {
        let count = left.min(a.len() as u64) as usize;
        if local.read_exact(&mut a[..count]).is_err()
            || original.read_exact(&mut b[..count]).is_err()
            || a[..count] != b[..count]
        {
            return false;
        }
        left -= count as u64;
    }
    true
}

// PE's certificate table is excluded from Authenticode. Only accept a
// complete embedded 7z body between the PE headers and the certificate.
fn payload(file: &mut File) -> Option<(u64, u64)> {
    let mut prefix = vec![0; 8 * 1024 * 1024];
    file.read_exact(&mut prefix).ok()?;
    let u32_at = |i: usize| {
        Some(u32::from_le_bytes(
            prefix.get(i..i.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    let pe = u32_at(60)? as usize;
    if prefix.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let opt = pe + 24;
    let start = u32_at(opt + 60)? as usize;
    let data = opt
        + match prefix.get(opt..opt + 2)? {
            [11, 1] => 96,
            [11, 2] => 112,
            _ => return None,
        };
    let cert = u32_at(data + 32)? as u64;
    if start < data + 40 || cert >= file.metadata().ok()?.len() {
        return None;
    }
    let i = start
        + prefix
            .get(start..)?
            .windows(6)
            .position(|sig| sig == b"7z\xbc\xaf\x27\x1c")?;
    let u64_at = |at| Some(u64::from_le_bytes(prefix.get(at..at + 8)?.try_into().ok()?));
    let len = 32u64
        .checked_add(u64_at(i + 12)?)?
        .checked_add(u64_at(i + 20)?)?;
    ((i as u64).checked_add(len)? <= cert).then_some((i as u64, len))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "needs a signed local ZCode installation and NE_TEST_ZCODE_INSTALLER"]
    fn zcode_runtime_matches_signed_distribution() {
        let spec = release(ExternalHost::ZCode).unwrap();
        let installer = PathBuf::from(std::env::var_os("NE_TEST_ZCODE_INSTALLER").unwrap());
        let app = spec.app().expect("registered ZCode protocol");
        let files = spec
            .check(app.parent().unwrap(), app.parent().unwrap(), &installer)
            .unwrap();
        assert_eq!(files.len(), 3);
    }
    #[test]
    #[ignore = "requires NE_TEST_RELEASES containing signed installers and extracted runtime fixtures"]
    fn desktop_workers_and_scripts_match_the_vendor_package() {
        let base = PathBuf::from(std::env::var_os("NE_TEST_RELEASES").unwrap());
        for (name, host) in [
            ("dsh", ExternalHost::Dsh),
            ("agy-hub", ExternalHost::Antigravity),
            ("workbuddy", ExternalHost::WorkBuddy),
        ] {
            let spec = release(host).unwrap();
            let dir = base.join("fixtures").join(name).canonicalize().unwrap();
            let runtime = if host == ExternalHost::WorkBuddy {
                dir.join("versions")
                    .read_dir()
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path()
            } else {
                dir.clone()
            };
            let images = spec
                .check(&dir, &runtime, &base.join(format!("{name}.exe")))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(
                images.len(),
                1 + spec.resources.len() + usize::from(host == ExternalHost::WorkBuddy)
            );
        }
    }

    #[test]
    fn a_payload_ending_inside_the_unsigned_certificate_is_not_a_release() {
        use std::io::Write;
        let mut bytes = vec![0; 8 * 1024 * 1024];
        bytes[60] = 64;
        bytes[64..68].copy_from_slice(b"PE\0\0");
        bytes[88..90].copy_from_slice(&[11, 2]);
        bytes[148..152].copy_from_slice(&512u32.to_le_bytes());
        bytes[232..236].copy_from_slice(&1024u32.to_le_bytes());
        bytes[512..518].copy_from_slice(b"7z\xbc\xaf\x27\x1c");
        let mut file = tempfile::tempfile().unwrap();
        for (size, expected) in [(480, Some((512, 512))), (481, None), (u64::MAX, None)] {
            bytes[524..532].copy_from_slice(&size.to_le_bytes());
            file.rewind().unwrap();
            file.write_all(&bytes).unwrap();
            file.rewind().unwrap();
            assert_eq!(payload(&mut file), expected)
        }
    }
}
