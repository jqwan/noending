use super::service::{Command, Kind, ObjectFilters};
use super::{CliError, CliResult};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

pub(super) enum Invocation {
    Help(Value),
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
        connection: Option<PathBuf>,
        command: Value,
        request_id: Option<String>,
    },
}
struct Options(HashMap<String, Vec<String>>);
impl Options {
    fn object_filters(&mut self, kind: Kind) -> ObjectFilters {
        ObjectFilters {
            kind,
            project: self.take("project"),
            scope: self.take("scope").unwrap_or_else(|| "unarchived".into()),
            tool: self.take("tool"),
            title: self.take("title"),
            path: self.take("path"),
        }
    }

    fn take(&mut self, key: &str) -> Option<String> {
        self.0.remove(key).map(|mut v| v.remove(0))
    }
    fn required(&mut self, key: &str) -> CliResult<String> {
        self.take(key)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid(format!("缺少 --{key}")))
    }
    fn number<T: std::str::FromStr>(&mut self, key: &str, default: T) -> CliResult<T> {
        Ok(self.optional_number(key)?.unwrap_or(default))
    }
    fn optional_number<T: std::str::FromStr>(&mut self, key: &str) -> CliResult<Option<T>> {
        self.take(key)
            .map(|s| s.parse().map_err(|_| invalid(format!("--{key} 无效"))))
            .transpose()
    }
    fn message(&mut self) -> CliResult<Option<String>> {
        let message = self.take("message");
        let file = self.take("file");
        if message.is_some() && file.is_some() {
            return Err(invalid("--message 与 --file 不能同时指定"));
        }
        if let Some(file) = file {
            let mut reader = std::fs::File::open(file)?;
            let mut text = String::new();
            use std::io::Read;
            reader.read_to_string(&mut text)?;
            Ok(Some(text))
        } else {
            Ok(message)
        }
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
fn id(words: &[String]) -> CliResult<String> {
    if words.len() != 3 || words[2].trim().is_empty() {
        return Err(invalid("需要一个目标 ID"));
    }
    Ok(words[2].clone())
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
            if matches!(key, "mine" | "pending-changes" | "watch" | "json") {
                options.0.insert(key.into(), Vec::new());
                i += 1;
                continue;
            }
            let value = args
                .get(i + 1)
                .filter(|s| matches!(key, "message" | "text") || !s.starts_with("--"))
                .ok_or_else(|| invalid(format!("--{key} 缺少值")))?;
            options.0.entry(key.into()).or_default().push(value.clone());
            i += 2;
        } else {
            words.push(arg.clone());
            i += 1;
        }
    }
    let connection = options.take("connection").map(PathBuf::from);
    let home = options.take("home").map(PathBuf::from);
    if help {
        return Ok(Invocation::Help(help_for(&words)?));
    }
    let resource = words
        .first()
        .map(String::as_str)
        .ok_or_else(|| invalid("缺少命令"))?;
    let action = words.get(1).map(String::as_str).unwrap_or("");
    if resource == "service" {
        use crate::session_control::ServiceOperation;
        if words.len() != 2 || connection.is_some() {
            return Err(invalid(
                "使用 ne service start/stop/restart/status，不接受 --connection",
            ));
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
        if connection.is_some() {
            return Err(invalid("MCP 使用 --home，不接受 --connection"));
        }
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
    if resource != "extraction" && connection.is_some() {
        return Err(invalid("--connection 仅用于受限提取；业务命令使用 --home"));
    }
    if resource == "extraction" && home.is_some() {
        return Err(invalid("受限提取不能使用 --home"));
    }
    let requested_id = options.take("request-id");
    let command = if resource == "extraction" {
        if words.len() != 2 {
            return Err(invalid("使用 extraction inputs/read/search/submit"));
        }
        if connection.is_none() {
            return Err(invalid("提取命令需要 --connection"));
        }
        match action {
            "inputs" => json!({"action":"inputs"}),
            "read" | "search" => {
                let name = options.required("input")?;
                let cursor = options.number("cursor", 0usize)?;
                let limit = options.number("limit", 8usize)?;
                if !(1..=50).contains(&limit) {
                    return Err(invalid("limit 必须在 1 到 50 之间"));
                }
                let mut v = json!({"action":action,"name":name,"cursor":cursor,"limit":limit});
                if action == "search" {
                    v["query"] = json!(options.required("query")?);
                }
                v
            }
            "submit" => json!({"action":"submit","submission":read_submission(&mut options)?}),
            _ => return Err(invalid("提取命令仅支持 inputs、read、search、submit")),
        }
    } else {
        let c = match resource {
            "status" if words.len() == 1 => Command::Status,
            "freshness" if words.len() == 1 => {
                let targets = [
                    (Kind::Session, options.take("session")),
                    (Kind::Task, options.take("task")),
                    (Kind::Project, options.take("project")),
                ]
                .into_iter()
                .filter_map(|(kind, id)| id.map(|id| (kind, id)))
                .collect::<Vec<_>>();
                if targets.len() > 1 {
                    return Err(invalid("只能指定一个会话、任务或项目"));
                }
                let (kind, id) = targets
                    .into_iter()
                    .next()
                    .map(|(kind, id)| (Some(kind), Some(id)))
                    .unwrap_or((None, None));
                Command::Freshness { kind, id }
            }
            "runtime" if action == "list" && words.len() == 2 => Command::RuntimeList,
            "session" if action == "resolve" && words.len() == 2 => Command::ResolveSession {
                tool: options.required("tool")?,
                native_id: options.required("native-id")?,
            },
            "schedule" => schedule(&words, &mut options)?,
            "session" if action == "identity" && words.len() == 2 => Command::SessionControl {
                command: crate::session_control::ControlCommand::Identity { claimed: None },
            },
            "request" if action == "show" => Command::Receipt { id: id(&words)? },
            "search" if words.len() == 1 => Command::Search {
                query: options.required("query")?,
                project: options.take("project"),
                scope: options.take("scope").unwrap_or_else(|| "unarchived".into()),
                tool: options.take("tool"),
                cursor: options.take("cursor"),
                limit: options.number("limit", 20)?,
            },
            "session" if action == "resume" => Command::SessionControl {
                command: crate::session_control::ControlCommand::Resume {
                    session: id(&words)?,
                },
            },
            "session" if action == "terminals" && words.len() == 2 => Command::SessionControl {
                command: crate::session_control::ControlCommand::List {
                    session: options.take("session"),
                },
            },
            "session" if action == "new" && words.len() == 2 => {
                let runtime = crate::agent_runtime::AgentRuntimeOverrides {
                    model: options.take("model"),
                    provider: options.take("provider"),
                    effort: options.take("effort"),
                };
                let runtime = (runtime.model.is_some()
                    || runtime.provider.is_some()
                    || runtime.effort.is_some())
                .then_some(runtime);
                Command::SessionControl {
                    command: crate::session_control::ControlCommand::Start(
                        crate::session_control::StartSession {
                            tool: options.required("tool")?,
                            cwd: options.required("cwd")?,
                            message: options.message()?,
                            runtime,
                            member_origin: None,
                        },
                    ),
                }
            }
            "agent" if action == "start" => Command::SessionControl {
                command: crate::session_control::ControlCommand::StartAgent(
                    crate::session_control::StartAgentSession {
                        agent_id: id(&words)?,
                        tool: options.required("tool")?,
                        message: options
                            .message()?
                            .filter(|s| !s.trim().is_empty())
                            .ok_or_else(|| invalid("需要 --message 或 --file 提供任务内容"))?,
                    },
                ),
            },
            "agent" if action == "list" && words.len() == 2 => Command::AgentList {
                name: options.take("name"),
            },
            "session" if action == "permissions" && words.len() == 2 => {
                Command::SessionPermissions(super::authority::Permissions {
                    task: options.take("task"),
                    project: options.take("project"),
                })
            }
            "agent" if action == "health" => Command::AgentHealth { id: id(&words)? },
            "agent" if action == "session-status" => Command::SessionControl {
                command: crate::session_control::ControlCommand::AgentSessionStatus {
                    id: id(&words)?,
                },
            },
            "agent" if action == "show" => Command::AgentGet { id: id(&words)? },
            "agent" if action == "self" && words.len() == 2 => Command::AgentSelf,
            "wake" if action == "pull" && words.len() == 2 => {
                if requested_id.is_none() {
                    return Err(invalid("ne wake pull 需要 --request-id ID"));
                }
                Command::WakePull {}
            }
            "mailbox" if action == "peers" && words.len() == 2 => Command::MailboxPeers,
            "mailbox" if action == "list" && words.len() == 2 => {
                Command::MailboxList(crate::mailbox::List {
                    session: options.take("session"),
                    state: options.take("state").unwrap_or_else(|| "unread".into()),
                    cursor: options
                        .take("cursor")
                        .map(|s| s.parse().map_err(|_| invalid("cursor 无效")))
                        .transpose()?,
                    limit: options.number("limit", 50)?,
                })
            }
            "mailbox" if action == "read" && words.len() == 2 => {
                Command::MailboxRead(crate::mailbox::Read {
                    session: options.take("session"),
                    message_id: options.required("message-id")?,
                })
            }
            "mailbox" if action == "send" && words.len() == 2 => {
                Command::MailboxSend(crate::mailbox::Send {
                    session: options.required("session")?,
                    message: options
                        .message()?
                        .ok_or_else(|| invalid("缺少 --message 或 --file"))?,
                })
            }
            "mailbox" if action == "reply" && words.len() == 2 => {
                Command::MailboxReply(crate::mailbox::Reply {
                    message_id: options.required("message-id")?,
                    message: options
                        .message()?
                        .ok_or_else(|| invalid("缺少 --message 或 --file"))?,
                })
            }
            "mailbox" if action == "mark" && words.len() == 2 => {
                Command::MailboxMark(crate::mailbox::Mark {
                    session: options.take("session"),
                    message_id: options.required("message-id")?,
                    revision: options.number("revision", -1)?,
                    state: options.required("state")?,
                })
            }
            "mailbox" if action == "wait" && words.len() == 2 => {
                Command::MailboxWait(crate::mailbox::Wait {
                    session: options.take("session"),
                    timeout_seconds: options
                        .take("timeout")
                        .map(|s| s.parse().map_err(|_| invalid("--timeout 无效")))
                        .transpose()?,
                    limit: options.number("limit", 50)?,
                })
            }
            "task" if action != "summary" => task(&words, &mut options)?,
            "session" | "task" | "project" => {
                let kind = match resource {
                    "session" => Kind::Session,
                    "task" => Kind::Task,
                    _ => Kind::Project,
                };
                match action {
                    "resolve" if kind == Kind::Project && words.len() == 2 => {
                        Command::ResolveProject {
                            path: options.take("path").map(Ok).unwrap_or_else(|| {
                                std::env::current_dir().map(|p| p.to_string_lossy().into_owned())
                            })?,
                        }
                    }
                    "list" if words.len() == 2 => Command::List {
                        filters: options.object_filters(kind),
                        cursor: options.take("cursor"),
                        limit: options.number("limit", 20)?,
                    },
                    "count" if words.len() == 2 => Command::Count {
                        filters: options.object_filters(kind),
                    },
                    "show" => Command::Show {
                        kind,
                        id: id(&words)?,
                    },
                    "summary" if kind != Kind::Project => Command::Summary {
                        kind,
                        id: id(&words)?,
                        item_id: options.take("item-id"),
                        item: options
                            .take("item")
                            .map(|s| s.parse().map_err(|_| invalid("--item 无效")))
                            .transpose()?,
                        revision: options
                            .take("revision")
                            .map(|s| s.parse().map_err(|_| invalid("--revision 无效")))
                            .transpose()?,
                    },
                    "messages" | "search" if kind == Kind::Session => {
                        let cursor = options.take("cursor");
                        let (query, content_cursor) = if action == "search" {
                            let query = if cursor.is_none() {
                                Some(options.required("query")?)
                            } else {
                                options.take("query")
                            };
                            (query, None)
                        } else {
                            (None, options.take("content-cursor"))
                        };
                        Command::Messages(super::messages::Request {
                            id: id(&words)?,
                            cursor,
                            content_cursor,
                            query,
                            from: options.optional_number("from")?,
                            to: options.optional_number("to")?,
                            limit: options.optional_number("limit")?,
                        })
                    }
                    _ => return Err(invalid("命令无效，使用 --help 查看用法")),
                }
            }
            "summary" if action == "context" && words.len() == 4 => {
                let kind = match words[2].as_str() {
                    "session" => Kind::Session,
                    "task" => Kind::Task,
                    _ => return Err(invalid("目标类型必须为 session/task")),
                };
                let mode = match options.take("mode").as_deref().unwrap_or("update") {
                    "update" => crate::context::interactive::Mode::Update,
                    "regenerate" => crate::context::interactive::Mode::Regenerate,
                    _ => return Err(invalid("mode 必须为 update/regenerate")),
                };
                Command::ExtractionContext {
                    kind,
                    id: words[3].clone(),
                    mode,
                }
            }
            "summary" if matches!(action, "read" | "search-input") && words.len() == 3 => {
                Command::ReadExtraction {
                    context_id: words[2].clone(),
                    input: options.required("input")?,
                    cursor: options.number("cursor", 0)?,
                    limit: options.number("limit", 8)?,
                    query: if action == "search-input" {
                        Some(options.required("query")?)
                    } else {
                        None
                    },
                }
            }
            "summary" if action == "submit" && words.len() == 3 => Command::SubmitExtraction {
                context_id: words[2].clone(),
                delegation: options.take("delegation"),
                from_session: options.take("from-session"),
                submission: read_submission(&mut options)?,
            },
            "summary" if action == "search" && words.len() == 2 => Command::SearchSummaries {
                query: options.required("query")?,
                kind: options.take("kind"),
                project: options.take("project"),
                scope: options.take("scope").unwrap_or_else(|| "unarchived".into()),
                cursor: options.take("cursor"),
                limit: options.number("limit", 20)?,
            },
            "summary" => return Err(invalid("使用 ne summary --help 查看用法")),
            _ => return Err(invalid("未知命令，使用 ne --help 查看用法")),
        };
        serde_json::to_value(c)?
    };
    let (command, request_id) = if resource != "extraction"
        && serde_json::from_value::<Command>(command.clone())?.is_write()
    {
        let id = requested_id.unwrap_or_else(crate::storage::new_id);
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(invalid("请求编号需为 1～128 个字母、数字、短横线或下划线"));
        }
        (
            json!({"action":"execute_once","request_id":id,"command":command}),
            Some(id),
        )
    } else {
        if requested_id.is_some() {
            return Err(invalid("--request-id 只支持写操作"));
        }
        (command, None)
    };
    options.finish()?;
    Ok(Invocation::Request {
        home,
        connection,
        command,
        request_id,
    })
}
fn task(words: &[String], options: &mut Options) -> CliResult<Command> {
    let words = words.iter().map(String::as_str).collect::<Vec<_>>();
    let (name, task_id) = match words.as_slice() {
        ["task", "list"] => {
            let mut args = json!({});
            if options.0.remove("mine").is_some() {
                args["mine"] = json!(true);
            }
            if options.0.remove("pending-changes").is_some() {
                args["pending_changes"] = json!(true);
            }
            if let Some(project) = options.take("project") {
                args["project_id"] = json!(project);
            }
            for (key, field) in [
                ("status", "status"),
                ("visibility", "visibility"),
                ("dispatch-id", "dispatch_id"),
            ] {
                if let Some(value) = options.take(key) {
                    args[field] = json!(value);
                }
            }
            for key in ["after", "limit"] {
                if let Some(number) = options.optional_number::<u64>(key)? {
                    args[key] = json!(number);
                }
            }
            return super::task_space::command("task_list", args);
        }
        ["task", "projects"] => return super::task_space::command("task_projects", json!({})),
        ["task", "targets", id] if !id.trim().is_empty() => {
            let project = options
                .take("project")
                .ok_or_else(|| invalid("请指定 --project PROJECT_ID"))?;
            return super::task_space::command(
                "task_targets",
                json!({"task_id":id,"project_id":project,"after":options.optional_number::<u64>("after")?,"limit":options.optional_number::<u32>("limit")?}),
            );
        }
        ["task", "show", id] if !id.trim().is_empty() => {
            return super::task_space::command(
                "task_get",
                json!({"task_id":id,"before":options.optional_number::<i64>("before")?,"limit":options.optional_number::<u32>("limit")?}),
            )
        }
        ["task", "create"] => ("task_create".to_owned(), None),
        ["task", action @ ("update" | "transfer" | "close" | "assign" | "review" | "stop"), id] => {
            (format!("task_{action}"), Some(*id))
        }
        ["task", group @ ("item" | "document"), action, id] => {
            (format!("{group}_{action}"), Some(*id))
        }
        _ => return Err(invalid("请使用 ne task --help 查看用法")),
    };
    let mut args: Value = match (options.take("input"), options.take("file")) {
        (Some(text), None) => serde_json::from_str(&text)?,
        (None, Some(path)) => serde_json::from_slice(&std::fs::read(path)?)?,
        (None, None) => json!({}),
        _ => return Err(invalid("--input 和 --file 只能使用一个")),
    };
    if !args.is_object() || args.get("task_id").is_some() {
        return Err(invalid(
            "参数必须为 JSON 对象，任务 ID 仅通过命令行位置参数指定",
        ));
    }
    if let Some(id) = task_id {
        if id.trim().is_empty() {
            return Err(invalid("任务 ID 不能为空"));
        }
        args["task_id"] = json!(id);
    }
    super::task_space::command(&name, args)
}

fn schedule(words: &[String], options: &mut Options) -> CliResult<Command> {
    use crate::schedules::{
        api::{Action, Control, ScheduleCommand as Op, Update},
        Frequency, PromptDefinition,
    };
    let definition = |opt: &mut Options| -> CliResult<PromptDefinition> {
        if let Some(file) = opt.take("file") {
            return Ok(serde_json::from_str(&std::fs::read_to_string(file)?)?);
        }
        let frequency = if let Some(at) = opt.take("at") {
            let at = chrono::DateTime::parse_from_rfc3339(&at)
                .map_err(|_| invalid("--at 需要带时区的 RFC3339 时间"))?
                .timestamp();
            Some(Frequency::Once { at })
        } else {
            opt.take("frequency")
                .map(|raw| serde_json::from_str(&raw))
                .transpose()?
        };
        Ok(PromptDefinition {
            name: opt.required("name")?,
            description: opt.required("message")?,
            frequency,
        })
    };
    let op = match words.get(1).map(String::as_str) {
        Some("list") if words.len() == 2 => Op::List,
        Some("get") => Op::Get { id: id(words)? },
        Some("create") if words.len() == 2 => Op::Create(definition(options)?),
        Some("update") => Op::Update(Update {
            id: id(words)?,
            revision: options.required("revision")?,
            definition: definition(options)?,
        }),
        Some(action @ ("pause" | "resume" | "trigger" | "delete")) => Op::Control(Control {
            id: id(words)?,
            revision: options.required("revision")?,
            action: match action {
                "pause" => Action::Pause,
                "resume" => Action::Resume,
                "trigger" => Action::Trigger,
                "delete" => Action::Delete,
                _ => unreachable!(),
            },
        }),
        _ => return Err(invalid("使用 ne schedule --help 查看用法")),
    };
    Ok(op.command())
}
fn read_submission(options: &mut Options) -> CliResult<crate::context::summary::Submission> {
    Ok(serde_json::from_str(&std::fs::read_to_string(
        options.required("file")?,
    )?)?)
}

fn help_for(words: &[String]) -> CliResult<Value> {
    let mut usage = match words.first().map(String::as_str) {
        None => vec!["ne status", "ne service --help", "ne freshness --help", "ne mcp serve [--home ABSOLUTE_DIRECTORY]", "ne runtime list", "ne wake --help", "ne mailbox --help", "ne schedule --help", "ne agent --help", "ne search --help", "ne session --help", "ne task --help", "ne project --help", "ne summary --help", "ne request --help", "ne cli --help"],
        Some("wake") => vec!["ne wake pull --request-id ID"],
        Some("mcp") => vec!["ne mcp serve [--home ABSOLUTE_DIRECTORY]"],
        Some("agent") => vec!["ne agent start AGENT_ID --tool TOOL (--message TEXT | --file FILE) [--request-id ID]", "ne agent list [--name TEXT]", "ne agent show ID", "ne agent self", "ne agent health ID", "ne agent session-status REQUEST_ID"],
        Some("mailbox") => vec!["ne mailbox peers", "ne mailbox list [--session ID] [--state unread|read|all] [--cursor N] [--limit 50]", "ne mailbox read [--session ID] --message-id FULL_UUID", "ne mailbox send --session ID_OR_PEER_ADDRESS --message TEXT (or --file FILE)", "ne mailbox reply --message-id FULL_UUID --message TEXT (or --file FILE)", "ne mailbox mark [--session ID] --message-id FULL_UUID --revision N --state read|unread", "ne mailbox wait [--session ID] [--timeout SECONDS] [--limit 50]"],
        Some("schedule") => vec![
            "仅当前核验会话的普通指令。写入可带 --request-id，重试时保持不变。",
            "ne schedule list", "ne schedule get ID",
            "ne schedule create --name NAME --message TEXT [--at RFC3339 | --frequency JSON]",
            "ne schedule update ID --revision REV --name NAME --message TEXT [--at RFC3339 | --frequency JSON]",
            "创建和完整替换也可改用 --file FILE 提交定义 JSON。省略频率即手动。at/start 为 Unix 秒。",
            "ne schedule pause ID --revision REV","ne schedule resume ID --revision REV","ne schedule trigger ID --revision REV","ne schedule delete ID --revision REV",
        ],
        Some("session") => vec!["ne session identity", "ne session permissions [--task ID | --project ID]", "ne session resolve --tool TOOL --native-id NATIVE_ID", "ne session new --tool TOOL --cwd ABSOLUTE_PATH [--message TEXT | --file FILE] [--model MODEL] [--provider PROVIDER] [--effort EFFORT]", "ne session terminals [--session ID]", "ne session resume SESSION_ID", "ne session list [--project ID] [--tool TOOL] [--scope unarchived|archived|all] [--title TEXT] [--path PATH] [--cursor CURSOR] [--limit 20]", "ne session count [--project ID] [--tool TOOL] [--scope unarchived|archived|all] [--title TEXT] [--path PATH]", "ne session show ID", "ne session summary ID [--item-id ID | --item NUMBER] [--revision REVISION]", "ne session messages ID [--from ORDINAL] [--to ORDINAL] [--limit 8]", "ne session messages ID --cursor CURSOR", "ne session messages ID --content-cursor CURSOR", "ne session search ID --query TEXT [--from ORDINAL] [--to ORDINAL] [--limit 8]", "ne session search ID --cursor CURSOR"],
        Some("task") => vec![
            "ne task list [--project ID] [--mine] [--pending-changes] [--status STATUS] [--visibility normal|archived] [--dispatch-id ID] [--after CURSOR] [--limit N]",
            "ne task targets TASK_ID --project PROJECT_ID [--after CURSOR] [--limit N]",
            "ne task show TASK_ID [--before CURSOR] [--limit N]",
            "ne task summary TASK_ID [--item-id ID | --item NUMBER] [--revision REVISION]",
            "ne task create (--input JSON | --file FILE) [--request-id ID]  title, description, project_ids?, items?",
            "ne task update TASK_ID (--input JSON | --file FILE) [--request-id ID]  version 及变更字段",
            "当前负责会话可单独提交 version 与 reviewed_through 核对变化，或 version 与 reconcile_message_id 核对原信。原信完整 UUID 取自 task show 返回的 reconcile_pending[].message_id。",
            "ne task transfer TASK_ID (--input JSON | --file FILE) [--request-id ID]  version, action, text",
            "ne task close TASK_ID (--input JSON | --file FILE) [--request-id ID]  version, conclusion",
            "ne task item create TASK_ID (--input JSON | --file FILE) [--request-id ID]  title, description?",
            "ne task item update TASK_ID (--input JSON | --file FILE) [--request-id ID]  item_id, revision, title?, description?, status? (active 开工或重开，cancelled 取消时须传 text 说明原因)",
            "ne task document list TASK_ID [--input JSON | --file FILE]",
            "ne task document get TASK_ID (--input JSON | --file FILE)  id, version?, section?",
            "ne task document save TASK_ID (--input JSON | --file FILE) [--request-id ID]  title, body，更新需 id, base_version",
            "ne task document restore TASK_ID (--input JSON | --file FILE) [--request-id ID]  id, version, base_version",
            "ne task assign TASK_ID (--input JSON | --file FILE) [--request-id ID]  assignments: [{item_id, project_id, tool?, exclude_session_ids?, revision?}] 或 [{item_id, session_id, revision?}]",
            "ne task review TASK_ID (--input JSON | --file FILE) [--request-id ID]  派工传 item_id, reply_id, approved, text。自办传 item_id, revision, approved=true, text",
            "ne task stop TASK_ID (--input JSON | --file FILE) [--request-id ID]  dispatch_id, reason?, verified_stop?",
        ],
        Some("project") => vec!["ne project resolve [--path ABSOLUTE_DIRECTORY]", "ne project list [--scope unarchived|archived|all] [--title TEXT] [--path PATH] [--cursor CURSOR] [--limit 20]", "ne project count [--scope unarchived|archived|all] [--title TEXT] [--path PATH]", "ne project show ID"],
        Some("summary") => vec!["ne summary context session|task ID [--mode update|regenerate]", "ne summary read CONTEXT_ID --input NAME [--cursor 0] [--limit 8]", "ne summary search-input CONTEXT_ID --input NAME --query TEXT [--cursor 0] [--limit 8]", "ne summary submit CONTEXT_ID --file FILE [--delegation LETTER --from-session SELF]","ne summary search --query TEXT [--kind session|task] [--project ID] [--scope unarchived|archived|all] [--cursor CURSOR] [--limit 20]"],
        Some("runtime") => vec!["ne runtime list"],
        Some("search")=>vec!["ne search --query TEXT [--project ID] [--tool TOOL] [--scope unarchived|archived|all] [--cursor CURSOR] [--limit 20]"],
        Some("request")=>vec!["ne request show ID", "写操作可用 --request-id ID 重试相同操作；查询操作不接受该选项"],
        Some("freshness")=>vec!["ne freshness [--session ID | --task ID | --project ID]"],
        Some("status")=>vec!["ne status"],
        Some("service")=>vec!["ne service status [--watch] [--json]", "ne service start","ne service stop","ne service restart"],
        Some("cli")=>vec!["ne cli install --dir <PATH目录>", "ne cli status --dir <PATH目录>", "ne cli update --dir <PATH目录>", "ne cli uninstall --dir <PATH目录>"],
        Some("extraction")=>vec!["ne --connection FILE extraction inputs", "ne --connection FILE extraction read --input NAME [--cursor 0] [--limit 8]", "ne --connection FILE extraction search --input NAME --query TEXT [--cursor 0] [--limit 8]", "ne --connection FILE extraction submit --file FILE"],
        _=>return Err(invalid("未知命令")),
    };
    if words.len() > 1 {
        usage.retain(|line| {
            let Some(command) = line
                .strip_prefix("ne --connection FILE ")
                .or_else(|| line.strip_prefix("ne "))
            else {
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
        help["home"] = json!("--home 指定 NoEnding 数据目录。工作区操作需要已核验会话。");
    }
    Ok(help)
}

#[cfg(test)]
#[test]
fn help_scopes_to_an_operation_and_omits_retired_commands() {
    for name in [
        "task item update",
        "task review",
        "task assign",
        "schedule trigger",
        "wake pull",
        "mailbox read",
        "extraction inputs",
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
        "sync",
        "path register",
        "task item delete",
        "task item review",
        "summary config",
        "project archive",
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
