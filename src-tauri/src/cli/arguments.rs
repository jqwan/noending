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
            assigned: self.0.remove("assigned").is_some(),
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
            if options.0.contains_key(key)
                && !matches!(
                    key,
                    "path" | "path-id" | "task" | "project" | "from-position"
                )
            {
                return Err(invalid(format!("重复 --{key}")));
            }
            if matches!(key, "assigned" | "watch" | "json") {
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
    if options.0.get("path").is_some_and(|p| p.len() > 1)
        && !(resource == "task" && action == "create")
    {
        return Err(invalid("此命令只接受一个 --path"));
    }
    if options.0.get("task").is_some_and(|v| v.len() > 1)
        && !(resource == "session" && action == "new")
    {
        return Err(invalid("此命令只接受一个 --task"));
    }
    if options.0.get("project").is_some_and(|v| v.len() > 1)
        && !(resource == "task"
            && (action == "create"
                || (action == "project" && words.get(2).is_some_and(|s| s == "set"))))
    {
        return Err(invalid("此命令只接受一个 --project"));
    }
    if options.0.get("path-id").is_some_and(|p| p.len() > 1)
        && !(resource == "task" && action == "path" && words.get(2).is_some_and(|s| s == "reorder"))
    {
        return Err(invalid("此命令只接受一个 --path-id"));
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
            "agent" if action == "create" && words.len() == 2 => {
                let input = if let Some(file) = options.take("file") {
                    serde_json::from_slice(&std::fs::read(file)?)?
                } else {
                    crate::agent::AgentProfileInput {
                        template: None,
                        name: options.required("name")?,
                        soul_md: None,
                        specialty: None,
                    }
                };
                Command::AgentCreate(input)
            }
            "agent" if action == "publish" && words.len() == 2 => Command::AgentPublish(
                serde_json::from_slice(&std::fs::read(options.required("file")?)?)?,
            ),
            "agent" if action == "rename" => Command::AgentRename(crate::agent::RenameAgent {
                id: id(&words)?,
                name: options.required("name")?,
                revision: options.required("revision")?,
            }),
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
            "agent" if action == "templates" && words.len() == 2 => Command::AgentTemplates,
            "agent" if action == "session-status" => Command::SessionControl {
                command: crate::session_control::ControlCommand::AgentSessionStatus {
                    id: id(&words)?,
                },
            },
            "team" if action == "update" && words.len() == 2 => {
                Command::TeamUpdate(super::team::TeamUpdate {
                    revision: options.required("revision")?,
                    name: options.take("name"),
                    description: options.take("description"),
                    guidelines: options.take("guidelines"),
                    user_label: options.take("user-label"),
                    chief_label: options.take("chief-label"),
                    member_label: options.take("member-label"),
                    project_lead_label: options.take("project-lead-label"),
                    task_lead_label: options.take("task-lead-label"),
                })
            }
            "team" if action == "update-position" => {
                Command::TeamUpdatePosition(super::team::PositionUpdate {
                    position_id: id(&words)?,
                    revision: options.required("revision")?,
                    description: options.take("description"),
                    prompt: options.take("prompt"),
                })
            }
            "agent" if action == "show" => Command::AgentGet { id: id(&words)? },
            "team" if action == "self" && words.len() == 2 => Command::TeamSelf,
            "team" if action == "show" && words.len() == 2 => Command::TeamShow,
            "team" if matches!(action, "add-member" | "remove-member") => {
                let input = super::team::Membership {
                    agent_id: id(&words)?,
                    revision: options.required("revision")?,
                };
                if action == "add-member" {
                    Command::TeamAddMember(input)
                } else {
                    Command::TeamRemoveMember(input)
                }
            }
            "team" if matches!(action, "appoint" | "dismiss") => {
                let input = super::team::Appointment {
                    position_id: id(&words)?,
                    agent_id: options.required("agent")?,
                    revision: options.required("revision")?,
                };
                if action == "appoint" {
                    Command::TeamAppoint(input)
                } else {
                    Command::TeamDismiss(input)
                }
            }
            "team" if action == "transfer" => {
                let from_position_ids = options
                    .0
                    .remove("from-position")
                    .ok_or_else(|| invalid("调任需要至少一个 --from-position 原职位 ID"))?;
                Command::TeamTransfer(super::team::Transfer {
                    to_position_id: id(&words)?,
                    agent_id: options.required("agent")?,
                    revision: options.required("revision")?,
                    from_position_ids,
                })
            }
            "agent" if action == "self" && words.len() == 2 => Command::AgentSelf,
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
                    task_id: options.take("task"),
                    item_id: options.take("item"),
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
            "room" if action == "resolve" && words.len() == 2 => Command::RoomResolve {
                task: options.required("task")?,
            },
            "room" if action == "show" && words.len() == 3 => {
                Command::RoomShow { room: id(&words)? }
            }
            "room" if action == "messages" && words.len() == 3 => Command::RoomMessages {
                room: id(&words)?,
                run: options.take("run"),
                cursor: options
                    .take("cursor")
                    .map(|s| s.parse().map_err(|_| invalid("cursor 无效")))
                    .transpose()?,
                limit: options.number("limit", 50)?,
            },
            "room" if action == "send" && words.len() == 3 => {
                Command::RoomSend(crate::collaboration::RoomSend {
                    room: id(&words)?,
                    run: options.required("run")?,
                    message: options
                        .message()?
                        .ok_or_else(|| invalid("缺少 --message 或 --file"))?,
                })
            }
            "room" if action == "stop" && words.len() == 3 => {
                Command::RoomStop(crate::collaboration::RoomStop {
                    room: id(&words)?,
                    run: options.required("run")?,
                })
            }
            "room" if action == "join" && words.len() == 3 => Command::RoomJoin {
                room: id(&words)?,
                run: options.required("run")?,
                holder: "cli".to_string(),
            },
            "room" if action == "wait" && words.len() == 3 => Command::RoomWait {
                room: id(&words)?,
                run: options.required("run")?,
                timeout_seconds: options
                    .take("timeout")
                    .map(|s| s.parse().map_err(|_| invalid("--timeout 无效")))
                    .transpose()?,
                limit: options.number("limit", 50)?,
            },
            "room" if action == "ack" && words.len() == 3 => Command::RoomAck {
                room: id(&words)?,
                run: options.required("run")?,
                through_seq: options.number("through-seq", -1)?,
            },
            "room" if action == "leave" && words.len() == 3 => Command::RoomLeave {
                room: id(&words)?,
                run: options.required("run")?,
            },
            "room" if action == "listen" && words.len() == 3 => Command::RoomListen {
                room: id(&words)?,
                run: options.required("run")?,
                connection: options.required("lease-id")?,
            },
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
            "task" if action == "space" && (3..=4).contains(&words.len()) => {
                let task = words.get(3).cloned();
                let payload = match (options.take("input"), options.take("file")) {
                    (Some(_), Some(_)) => return Err(invalid("--input 和 --file 只能使用一个")),
                    (Some(text), None) => Some(serde_json::from_str(&text)?),
                    (None, Some(path)) => {
                        Some(serde_json::from_reader(std::fs::File::open(path)?)?)
                    }
                    (None, None) => None,
                };
                match words[2].as_str() {
                    "read" => Command::TaskSpaceRead {
                        query: payload.unwrap_or_else(
                            || json!({"kind":if task.is_some() {"overview"} else {"changes"}}),
                        ),
                        task,
                    },
                    "write" => Command::TaskSpaceWrite {
                        task: task.ok_or_else(|| invalid("需要任务 ID"))?,
                        operation: payload
                            .ok_or_else(|| invalid("请提供 --input JSON 或 --file FILE"))?,
                    },
                    _ => return Err(invalid("使用 task space read/write")),
                }
            }
            "task" if action == "item" && words.len() == 4 => {
                let task = words[3].clone();
                match words[2].as_str() {
                    "list" => Command::TaskItems { task },
                    "create" => Command::CreateTaskItem {
                        task,
                        content: serde_json::from_str(&std::fs::read_to_string(
                            options.required("file")?,
                        )?)?,
                    },
                    "update" => Command::UpdateTaskItem {
                        task,
                        item_id: options.required("item-id")?,
                        revision: options.number("revision", -1)?,
                        patch: serde_json::from_str(&std::fs::read_to_string(
                            options.required("file")?,
                        )?)?,
                    },
                    "note" => Command::AppendTaskItemNote {
                        task,
                        item_id: options.required("item-id")?,
                        text: options.required("text")?,
                    },
                    _ => return Err(invalid("使用 task item list/create/update/note TASK_ID")),
                }
            }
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
                    "project" if kind == Kind::Task && words.len() == 4 => {
                        let id = words[3].clone();
                        match words[2].as_str() {
                            "list" => Command::TaskProjects { id },
                            "set" => Command::SetTaskProjects {
                                id,
                                projects: options.0.remove("project").unwrap_or_default(),
                            },
                            _ => return Err(invalid("任务项目命令无效")),
                        }
                    }
                    "update" if kind == Kind::Task => {
                        let id = id(&words)?;
                        let title = options.take("title");
                        let description = options.take("description");
                        if title.is_none() && description.is_none() {
                            return Err(invalid("需要提供 --title 或 --description"));
                        }
                        Command::UpdateTask {
                            id,
                            title,
                            description,
                        }
                    }
                    "archive" | "unarchive" if kind == Kind::Task => Command::Archive {
                        kind,
                        id: id(&words)?,
                        archived: action == "archive",
                    },
                    "rename" if kind == Kind::Project => Command::RenameProject {
                        id: id(&words)?,
                        name: options.required("name")?,
                    },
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
                    "summary" => Command::Summary {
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
                    "create" if kind == Kind::Task && words.len() == 2 => Command::CreateTask {
                        title: options.required("title")?,
                        description: options.take("description").unwrap_or_default(),
                        projects: options.0.remove("project").unwrap_or_default(),
                    },
                    _ => return Err(invalid("命令无效，使用 --help 查看用法")),
                }
            }
            "summary" if action == "context" && words.len() == 4 => {
                let kind = match words[2].as_str() {
                    "session" => Kind::Session,
                    "task" => Kind::Task,
                    "project" => Kind::Project,
                    _ => return Err(invalid("目标类型必须为 session/task/project")),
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
        None => vec!["ne status", "ne service --help", "ne freshness --help", "ne mcp serve [--home ABSOLUTE_DIRECTORY]", "ne runtime list", "ne mailbox --help", "ne schedule --help", "ne agent --help", "ne team --help", "ne search --help", "ne session --help", "ne task --help", "ne project --help", "ne room --help", "ne summary --help", "ne request --help", "ne cli --help"],
        Some("mcp") => vec!["ne mcp serve [--home ABSOLUTE_DIRECTORY]"],
        Some("room") => vec!["ne room resolve --task TASK", "ne room show ROOM", "ne room messages ROOM [--run RUN] [--cursor CURSOR] [--limit 50]", "ne room join ROOM --run RUN", "ne room wait ROOM --run RUN [--timeout SECONDS] [--limit 50]", "ne room ack ROOM --run RUN --through-seq N", "ne room send ROOM --run RUN --message TEXT (or --file FILE)", "ne room leave ROOM --run RUN", "ne room stop ROOM --run RUN"],
        Some("team") => vec!["ne team self", "ne team show", "ne team update --revision REV [--name NAME] [--description TEXT] [--guidelines TEXT] [--user-label TEXT] [--chief-label TEXT] [--member-label TEXT] [--project-lead-label TEXT] [--task-lead-label TEXT]", "ne team update-position ID --revision REV [--description TEXT] [--prompt TEXT]", "ne team add-member AGENT_ID --revision TEAM_REV [--request-id ID]", "ne team remove-member AGENT_ID --revision TEAM_REV [--request-id ID]", "ne team appoint POSITION --agent AGENT --revision TEAM_REV [--request-id ID]", "ne team dismiss POSITION --agent AGENT --revision TEAM_REV [--request-id ID]", "ne team transfer TO_POSITION --from-position FROM_POSITION ... --agent AGENT --revision TEAM_REV [--request-id ID]"],
        Some("agent") => vec!["ne agent create (--name NAME | --file PROFILE.json) [--request-id ID]", "ne agent start AGENT_ID --tool TOOL (--message TEXT | --file FILE) [--request-id ID]", "ne agent list [--name TEXT]", "ne agent show ID", "ne agent rename AGENT_ID --name NAME --revision CARD_REV [--request-id ID]", "ne agent self", "ne agent templates", "ne agent health ID", "ne agent session-status REQUEST_ID", "ne agent publish --file CARD.json [--request-id ID]"],
        Some("mailbox") => vec!["ne mailbox peers", "ne mailbox list [--session ID] [--state unread|read|all] [--cursor N] [--limit 50]", "ne mailbox read [--session ID] --message-id ID", "ne mailbox send --session ID_OR_PEER_ADDRESS --message TEXT (or --file FILE) [--task ID [--item ID]]", "ne mailbox reply --message-id ID --message TEXT (or --file FILE)", "ne mailbox mark [--session ID] --message-id ID --revision N --state read|unread", "ne mailbox wait [--session ID] [--timeout SECONDS] [--limit 50]"],
        Some("schedule") => vec![
            "仅当前核验会话的普通指令。写入可带 --request-id，重试时保持不变。",
            "ne schedule list", "ne schedule get ID",
            "ne schedule create --name NAME --message TEXT [--at RFC3339 | --frequency JSON]",
            "ne schedule update ID --revision REV --name NAME --message TEXT [--at RFC3339 | --frequency JSON]",
            "创建和完整替换也可改用 --file FILE 提交定义 JSON。省略频率即手动。at/start 为 Unix 秒。",
            "ne schedule pause ID --revision REV","ne schedule resume ID --revision REV","ne schedule trigger ID --revision REV","ne schedule delete ID --revision REV",
        ],
        Some("session") => vec!["ne session identity", "ne session permissions [--task ID | --project ID]", "ne session resolve --tool TOOL --native-id NATIVE_ID", "ne session new --tool TOOL --cwd ABSOLUTE_PATH [--message TEXT | --file FILE] [--model MODEL] [--provider PROVIDER] [--effort EFFORT]", "ne session terminals [--session ID]", "ne session resume SESSION_ID", "ne session list [--project ID] [--tool TOOL] [--scope unarchived|archived|all] [--title TEXT] [--path PATH] [--cursor CURSOR] [--limit 20]", "ne session count [--project ID] [--tool TOOL] [--scope unarchived|archived|all] [--title TEXT] [--path PATH]", "ne session show ID", "ne session summary ID [--item-id ID | --item NUMBER] [--revision REVISION]", "ne session messages ID [--from ORDINAL] [--to ORDINAL] [--limit 8]", "ne session messages ID --cursor CURSOR", "ne session messages ID --content-cursor CURSOR", "ne session search ID --query TEXT [--from ORDINAL] [--to ORDINAL] [--limit 8]", "ne session search ID --cursor CURSOR"],
        Some("task") => vec!["ne task space read [ID] [--input JSON | --file FILE]", "ne task space write ID (--input JSON | --file FILE)", "ne task item list ID", "ne task item create ID --file FILE", "ne task item note ID --item-id ID --text TEXT", "ne task item update ID --item-id ID --revision N --file FILE", "ne task list [--project ID] [--assigned] [--scope unarchived|archived|all] [--title TEXT] [--path PATH] [--cursor CURSOR] [--limit 20]", "ne task count [--project ID] [--assigned] [--scope unarchived|archived|all] [--title TEXT] [--path PATH]", "ne task show ID", "ne task summary ID [--item-id ID | --item NUMBER] [--revision REVISION]", "ne task create --title TEXT [--description TEXT] [--project ID ...]", "ne task update ID [--title TEXT] [--description TEXT]", "ne task archive ID", "ne task unarchive ID", "ne task project list ID", "ne task project set ID [--project ID ...]"],
        Some("project") => vec!["ne project resolve [--path ABSOLUTE_DIRECTORY]", "ne project rename ID --name TEXT", "ne project list [--scope unarchived|archived|all] [--title TEXT] [--path PATH] [--cursor CURSOR] [--limit 20]", "ne project count [--scope unarchived|archived|all] [--title TEXT] [--path PATH]", "ne project show ID", "ne project summary ID [--item-id ID | --item NUMBER] [--revision REVISION]"],
        Some("summary") => vec!["ne summary context session|task|project ID [--mode update|regenerate]", "ne summary read CONTEXT_ID --input NAME [--cursor 0] [--limit 8]", "ne summary search-input CONTEXT_ID --input NAME --query TEXT [--cursor 0] [--limit 8]", "ne summary submit CONTEXT_ID --file FILE [--delegation LETTER --from-session SELF]","ne summary search --query TEXT [--kind session|task|project] [--project ID] [--scope unarchived|archived|all] [--cursor CURSOR] [--limit 20]"],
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
        "task item note",
        "schedule trigger",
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
