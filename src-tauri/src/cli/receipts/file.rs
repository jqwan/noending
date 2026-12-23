// File-scoped requests belong to remote API and delegation protocols.
// They do not participate in the verified session request namespace.
use super::*;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom, Write};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    command_hash: String,
    result: Option<CliResult<Value>>,
}
fn read(file: &mut File) -> CliResult<Receipt> {
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    serde_json::from_str(&text).map_err(|_| {
        CliError::new(
            "request_interrupted",
            "请求记录不完整，请核对业务状态，不要直接重复写入",
        )
    })
}
fn save(file: &mut File, receipt: &Receipt) -> CliResult<()> {
    file.seek(SeekFrom::Start(0))?;
    let bytes = serde_json::to_vec(receipt)?;
    file.write_all(&bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()?;
    Ok(())
}
pub(crate) fn show_at(id: &str, path: &std::path::Path) -> CliResult<Value> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                CliError::new("not_found", "请求记录不存在")
            } else {
                error.into()
            }
        })?;
    match file_lock::try_lock(&file) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            return Ok(json!({"request_id":id,"status":"running"}))
        }
        Err(error) => return Err(error.into()),
    }
    Ok(status(id, read(&mut file)?.result))
}
pub(crate) fn execute_at(
    path: &std::path::Path,
    command: &[u8],
    run: impl FnOnce() -> CliResult<Value>,
) -> CliResult<Value> {
    transport::private_dir(path.parent().unwrap())?;
    let mut file = file_lock::exclusive(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::WouldBlock {
            CliError::new("request_running", "请求正在执行，请查询 request show")
        } else {
            error.into()
        }
    })?;
    let command_hash = format!("{:x}", Sha256::digest(command));
    if file.metadata()?.len() > 0 {
        let receipt = read(&mut file)?;
        if receipt.command_hash != command_hash {
            return Err(CliError::new(
                "request_conflict",
                "此请求编号已用于其他操作",
            ));
        }
        return receipt.result.unwrap_or_else(|| Err(interrupted()));
    }
    let mut receipt = Receipt {
        command_hash,
        result: None,
    };
    save(&mut file, &receipt)?;
    let result = invoke(run)?;
    receipt.result = Some(result.clone());
    save(&mut file, &receipt)?;
    result
}
