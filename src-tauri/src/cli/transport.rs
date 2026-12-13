//! Private file IPC for run-scoped extraction tools and desktop terminal control.
use super::{CliError, CliResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_REQUEST: u64 = 4 * 1024 * 1024;
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Connection {
    pub version: u8,
    pub directory: PathBuf,
    pub token: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    token: String,
    command: Value,
}
pub(crate) fn private_dir(path: &Path) -> CliResult<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
pub(crate) fn private_write(path: &Path, content: &str) -> CliResult<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(content.as_bytes())?;
    Ok(())
}
/// Stage beside the destination. A failed replacement must leave the previous
/// credentials in place and remove the unpublished copy, including on Windows.
pub(crate) fn publish_private(path: &Path, content: &str) -> CliResult<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(content.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}
impl Connection {
    pub(crate) fn read(path: &Path) -> CliResult<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|_| CliError::new("connection_unavailable", "提取连接不可用或已结束"))?;
        let connection: Self = serde_json::from_str(&text)?;
        if connection.version != 1 {
            return Err(CliError::new("protocol_mismatch", "CLI 连接协议版本不匹配"));
        }
        Ok(connection)
    }

    pub fn create(directory: PathBuf) -> CliResult<Self> {
        private_dir(&directory)?;
        let connection = Self {
            version: 1,
            directory,
            token: crate::storage::new_id(),
        };
        private_write(&connection.directory.join("active"), &connection.token)?;
        Ok(connection)
    }
    pub fn publish(&self, path: &Path) -> CliResult<()> {
        publish_private(path, &serde_json::to_string(self)?)
    }
    pub fn deactivate(&self) {
        let _ = std::fs::remove_file(self.directory.join("active"));
    }
}

pub(crate) fn serve_pending(
    connection: &Connection,
    mut dispatch: impl FnMut(Value) -> CliResult<Value>,
) {
    serve_pending_with_notice(connection, |request, _| dispatch(request))
}

pub(crate) fn serve_pending_with_notice(
    connection: &Connection,
    mut dispatch: impl FnMut(Value, &mut bool) -> CliResult<Value>,
) {
    let Ok(entries) = std::fs::read_dir(&connection.directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("request") {
            continue;
        }
        let mut notice = false;
        let result = (|| {
            let metadata = std::fs::symlink_metadata(&path)?;
            if !metadata.file_type().is_file() || metadata.len() > MAX_REQUEST {
                return Err(CliError::new("invalid_request", "请求过长或不是普通文件"));
            }
            let request: Request = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
            if request.token != connection.token {
                return Err(CliError::new("invalid_connection", "连接凭据无效"));
            }
            dispatch(request.command, &mut notice)
        })();
        let mut response = super::envelope(result);
        if notice && response["ok"] == true {
            response["mailbox_hint"] = Value::Bool(true);
        }
        let output = path.with_extension("response");
        let temp = path.with_extension("tmp");
        if private_write(&temp, &response.to_string()).is_ok() {
            let _ = std::fs::rename(temp, output);
        }
        let _ = std::fs::remove_file(path);
    }
}

pub(crate) fn request(path: &Path, command: Value) -> CliResult<Value> {
    request_with_timeout(path, command, Duration::from_secs(5))
}

pub(crate) fn request_with_timeout(
    path: &Path,
    command: Value,
    timeout: Duration,
) -> CliResult<Value> {
    request_with_notice(path, command, timeout, &mut false)
}

pub(crate) fn request_with_notice(
    path: &Path,
    command: Value,
    timeout: Duration,
    notice: &mut bool,
) -> CliResult<Value> {
    let connection = Connection::read(path)?;
    let active = connection.directory.join("active");
    if std::fs::read_to_string(&active).ok().as_deref() != Some(connection.token.as_str()) {
        return Err(CliError::new("connection_expired", "连接已结束"));
    }
    let input = connection
        .directory
        .join(format!("{}.request", crate::storage::new_id()));
    let temp = input.with_extension("tmp");
    let output = input.with_extension("response");
    private_write(
        &temp,
        &serde_json::to_string(&Request {
            token: connection.token,
            command,
        })?,
    )?;
    std::fs::rename(temp, &input)?;
    let start = Instant::now();
    let result = loop {
        match std::fs::read_to_string(&output) {
            Ok(text) => {
                break (|| {
                    let response: Value = serde_json::from_str(&text)?;
                    if response["schema_version"] != 1 {
                        return Err(CliError::new("protocol_mismatch", "CLI 响应协议版本不匹配"));
                    }
                    if response["ok"] == true {
                        *notice = response["mailbox_hint"] == true;
                        Ok(response["data"].clone())
                    } else {
                        Err(serde_json::from_value(response["error"].clone())?)
                    }
                })();
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !active.exists() || start.elapsed() > timeout {
                    break Err(CliError::new(
                        "request_timeout",
                        "NoEnding 连接已结束或请求超时；写操作请查询当前状态后再决定是否重试",
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => break Err(error.into()),
        }
    };
    let _ = std::fs::remove_file(input);
    let _ = std::fs::remove_file(output);
    result
}
