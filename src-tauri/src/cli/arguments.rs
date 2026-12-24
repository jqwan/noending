use super::service::Command;
use super::{CliError, CliResult};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

pub(super) enum Invocation {
    Help(Value),
    DevSchema(Vec<String>),
    Service {
        home: Option<PathBuf>,
        operation: crate::session_control::ServiceOperation,
        watch: bool,
    },
    Mcp {
        home: Option<PathBuf>,
    },
    Install {
        directory: PathBuf,
        action: String,
    },
    Request {
        home: Option<PathBuf>,
        command: Command,
    },
}
struct Options(HashMap<String, Vec<String>>);
impl Options {
    fn take(&mut self, key: &str) -> Option<String> {
        self.0.remove(key).map(|mut v| v.remove(0))
    }
    fn required(&mut self, key: &str) -> CliResult<String> {
        self.take(key)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid(format!("缺少 --{key}")))
    }
    fn finish(&self) -> CliResult<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(invalid(format!(
                "不支持的参数：{}",
                self.0.keys().cloned().collect::<Vec<_>>().join(", ")
            )))
        }
    }
}
fn invalid(message: impl ToString) -> CliError {
    CliError::new("invalid_arguments", message)
}
pub(super) fn parse(args: &[String]) -> CliResult<Invocation> {
    let mut words = Vec::new();
    let mut options = Options(HashMap::new());
    let mut help = args.is_empty();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--cli" && i == 0 {
            i += 1;
            continue;
        }
        if arg == "--help" || arg == "-h" {
            help = true;
            i += 1;
            continue;
        }
        if arg == "--version" {
            return Ok(Invocation::Help(
                json!({"version":env!("CARGO_PKG_VERSION"),"schema_version":1}),
            ));
        }
        if let Some(key) = arg.strip_prefix("--") {
            if options.0.contains_key(key) {
                return Err(invalid(format!("重复 --{key}")));
            }
            if matches!(key, "watch" | "json") {
                options.0.insert(key.into(), Vec::new());
                i += 1;
                continue;
            }
            let value = args
                .get(i + 1)
                .filter(|s| !s.starts_with("--"))
                .ok_or_else(|| invalid(format!("--{key} 缺少值")))?;
            options.0.entry(key.into()).or_default().push(value.clone());
            i += 2;
        } else {
            words.push(arg.clone());
            i += 1;
        }
    }
    let home = options.take("home").map(PathBuf::from);
    if help {
        return Ok(Invocation::Help(help_for(&words)?));
    }
    let resource = words
        .first()
        .map(String::as_str)
        .ok_or_else(|| invalid("缺少命令"))?;
    let action = words.get(1).map(String::as_str).unwrap_or("");
    if resource == "dev-schema" {
        if home.is_some() {
            return Err(invalid("dev-schema 只在内存中演练，不接受 --home"));
        }
        options.finish()?;
        return Ok(Invocation::DevSchema(words[1..].to_vec()));
    }
    if resource == "guide" {
        options.finish()?;
        if words.len() > 2 {
            return Err(invalid("使用 ne guide [PAGE]"));
        }
        return crate::packages::official::guide(words.get(1).map_or("index", String::as_str))
            .map(Invocation::Help);
    }
    if resource == "service" {
        use crate::session_control::ServiceOperation;
        if words.len() != 2 {
            return Err(invalid("使用 ne service start/stop/restart/status"));
        }
        let operation = match action {
            "status" => ServiceOperation::Status,
            "start" => ServiceOperation::Start,
            "stop" => ServiceOperation::Stop,
            "restart" => ServiceOperation::Restart,
            _ => return Err(invalid("使用 ne service start/stop/restart/status")),
        };
        let watch = if operation == ServiceOperation::Status {
            // The CLI envelope is already JSON.
            options.0.remove("json");
            options.0.remove("watch").is_some()
        } else {
            false
        };
        options.finish()?;
        return Ok(Invocation::Service {
            home,
            operation,
            watch,
        });
    }
    if resource == "mcp" && action == "serve" && words.len() == 2 {
        options.finish()?;
        return Ok(Invocation::Mcp { home });
    }
    if resource == "cli"
        && matches!(action, "install" | "status" | "update" | "uninstall")
        && words.len() == 2
    {
        let dir = PathBuf::from(options.required("dir")?);
        options.finish()?;
        return Ok(Invocation::Install {
            directory: dir,
            action: action.into(),
        });
    }
    let command = match (resource, action, words.len()) {
        ("status", _, 1) => Command::Status,
        ("runtime", "list", 2) => Command::RuntimeList,
        ("session", "identity", 2) => Command::SessionControl {
            command: crate::session_control::ControlCommand::Identity { claimed: None },
        },
        ("session", "permissions", 2) => {
            Command::SessionPermissions(super::authority::Permissions {
                task: options.take("task"),
                project: options.take("project"),
            })
        }
        _ => {
            return Err(invalid(
                "未知命令，请用 ne --help 查看诊断命令。工作区操作请通过 MCP 调用。",
            ))
        }
    };
    options.finish()?;
    Ok(Invocation::Request { home, command })
}

fn help_for(words: &[String]) -> CliResult<Value> {
    let mut usage = match words.first().map(String::as_str) {
        None => vec![
            "ne status",
            "ne dev-schema [ALTER_CLAUSE ...]",
            "ne service --help",
            "ne runtime list",
            "ne session --help",
            "ne guide [PAGE]",
            "ne mcp serve [--home ABSOLUTE_DIRECTORY]",
            "ne cli --help",
        ],
        Some("guide") => vec!["ne guide [PAGE]"],
        Some("mcp") => vec!["ne mcp serve [--home ABSOLUTE_DIRECTORY]"],
        Some("session") => vec![
            "ne session identity",
            "ne session permissions [--project ID] [--task ID]",
        ],
        Some("runtime") => vec!["ne runtime list"],
        Some("status") => vec!["ne status"],
        Some("dev-schema") => vec!["ne dev-schema [ALTER_CLAUSE ...]"],
        Some("service") => vec![
            "ne service status [--watch] [--json]",
            "ne service start",
            "ne service stop",
            "ne service restart",
        ],
        Some("cli") => vec![
            "ne cli install --dir <PATH目录>",
            "ne cli status --dir <PATH目录>",
            "ne cli update --dir <PATH目录>",
            "ne cli uninstall --dir <PATH目录>",
        ],
        _ => return Err(invalid("未知命令")),
    };
    if words.len() > 1 {
        usage.retain(|line| {
            let Some(command) = line.strip_prefix("ne ") else {
                return false;
            };
            command
                .split_whitespace()
                .take(words.len())
                .eq(words.iter().map(String::as_str))
        });
        if usage.is_empty() {
            return Err(invalid("未知子命令，使用 ne <命令> --help 查看用法"));
        }
    }
    let mut help = json!({"usage":usage});
    if words.is_empty() {
        help["output"] =
            json!("JSON，失败时 ok=false 且退出码非零。用 ne <命令> --help 查看参数。");
        help["home"] = json!("--home 指定 NoEnding 数据目录。工作区操作通过 MCP 调用。");
    }
    Ok(help)
}

#[cfg(test)]
#[test]
fn help_scopes_to_an_operation_and_rejects_unknown_paths() {
    for name in [
        "session identity",
        "session permissions",
        "service stop",
        "mcp serve",
        "cli install",
        "runtime list",
        "guide",
    ] {
        let args = name
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let help = help_for(&args).unwrap();
        assert_eq!(help["usage"].as_array().unwrap().len(), 1);
        assert!(help["usage"][0].as_str().unwrap().contains(name));
    }
    for name in [
        "unknown",
        "task list",
        "summary context",
        "agent self",
        "project list",
        "search",
        "freshness",
        "mailbox read",
        "schedule list",
        "request show",
        "mailbox receive",
        "session resume",
        "session list",
        "mailbox mark",
        "extraction",
        "extraction inputs",
    ] {
        assert!(help_for(
            &name
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        )
        .is_err());
    }
}
