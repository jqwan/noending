//! MCP contracts translate typed arguments into the shared business commands.
use crate::cli::{
    messages,
    service::{Command, Kind, ObjectFilters},
    CliError, CliResult,
};
use rmcp::{
    model::{Tool, ToolAnnotations},
    schemars::{self, JsonSchema},
};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};

pub(super) struct Spec {
    pub tool: Tool,
    pub write: bool,
    decode: Box<dyn Fn(Value) -> CliResult<Command> + Send + Sync>,
}
impl Spec {
    pub(super) fn new<T: DeserializeOwned + JsonSchema>(
        name: &'static str,
        description: &'static str,
        write: bool,
        open_world: bool,
        convert: impl Fn(T) -> Command + Send + Sync + 'static,
    ) -> Self {
        Self::try_new(name, description, write, open_world, move |input| {
            Ok(convert(input))
        })
    }

    fn try_new<T: DeserializeOwned + JsonSchema>(
        name: &'static str,
        description: &'static str,
        write: bool,
        open_world: bool,
        convert: impl Fn(T) -> CliResult<Command> + Send + Sync + 'static,
    ) -> Self {
        let mut schema = schemars::schema_for!(T).to_value();
        if write {
            schema["properties"]["request_id"] = json!({
                "type":"string", "minLength":1, "maxLength":128,
                "pattern":"^[A-Za-z0-9_-]+$",
                "description": if name == "mailbox_receive" {
                    "New ID per batch. Reuse only to retry that batch."
                } else {
                    "Generated if omitted. Reuse with identical arguments on retry."
                }
            });
        }
        if name == "mailbox_receive" {
            schema["required"] = json!(["request_id"]);
        }
        let mut tool = Tool::new(name, description, schema.as_object().unwrap().clone());
        tool.annotations = Some(
            ToolAnnotations::new()
                .read_only(!write)
                .destructive(write && name != "mailbox_receive")
                .open_world(open_world),
        );
        Self {
            tool,
            write,
            decode: Box::new(move |value| {
                let input = serde_json::from_value(value)
                    .map_err(|error| CliError::new("invalid_arguments", error))?;
                convert(input)
            }),
        }
    }
    pub fn command(&self, mut arguments: Value) -> CliResult<(Command, Option<String>)> {
        let object = arguments
            .as_object_mut()
            .ok_or_else(|| CliError::new("invalid_arguments", "参数必须是对象"))?;
        let request_id = if self.write {
            match object.remove("request_id") {
                None if self.tool.name == "mailbox_receive"
                    || (self.tool.name == "workspace_write"
                        && object
                            .get("name")
                            .is_some_and(|name| name == "mailbox_receive")) =>
                {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "mailbox_receive 需要 request_id",
                    ));
                }
                None => Some(crate::storage::new_id()),
                Some(Value::String(id))
                    if !id.is_empty()
                        && id.len() <= 128
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') =>
                {
                    Some(id)
                }
                _ => {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "request_id 需为 1～128 个字母、数字、短横线或下划线",
                    ))
                }
            }
        } else {
            None
        };
        Ok(((self.decode)(arguments)?, request_id))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Id {
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentList {
    /// Optional case-insensitive substring of an agent's name.
    name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Freshness {
    /// Omit kind and id together for local database/source coverage.
    kind: Option<ObjectKind>,
    id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SummaryKind {
    Session,
}
impl From<SummaryKind> for Kind {
    fn from(kind: SummaryKind) -> Self {
        match kind {
            SummaryKind::Session => Self::Session,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ObjectKind {
    Session,
    Project,
}
impl From<ObjectKind> for Kind {
    fn from(value: ObjectKind) -> Self {
        match value {
            ObjectKind::Session => Self::Session,
            ObjectKind::Project => Self::Project,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Target {
    kind: ObjectKind,
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Directory {
    /// Existing absolute directory; always pass the agent tool's target directory.
    /// The MCP server's startup directory is not assumed to be the project.
    path: String,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
enum Scope {
    #[default]
    Unarchived,
    Archived,
    All,
}
impl Scope {
    fn name(self) -> String {
        match self {
            Self::Unarchived => "unarchived",
            Self::Archived => "archived",
            Self::All => "all",
        }
        .into()
    }
}
fn list_limit() -> usize {
    20
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentLookup {
    /// Omit for your own agent ID and name.
    id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    /// Return counts instead of a page. Omit cursor and limit.
    #[serde(default)]
    count_only: bool,

    kind: ObjectKind,
    /// Project ID. Supported for sessions only.
    project: Option<String>,
    /// Agent tool identifier. Supported for sessions only; see runtime_list.
    tool: Option<String>,
    #[serde(default)]
    scope: Scope,
    title: Option<String>,
    /// Exact absolute workspace path filter.
    path: Option<String>,
    cursor: Option<String>,
    /// Page size, 1 to 50, default 20. Reuse filters with next_cursor.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
}

impl List {
    fn command(self) -> CliResult<Command> {
        let filters = ObjectFilters {
            kind: self.kind.into(),

            project: self.project,
            scope: self.scope.name(),
            tool: self.tool,
            title: self.title,
            path: self.path,
        };
        if self.count_only {
            if self.limit.is_some() || self.cursor.is_some() {
                return Err(CliError::new("invalid_arguments", "仅统计时不接受分页参数"));
            }
            Ok(Command::Count { filters })
        } else {
            Ok(Command::List {
                filters,
                cursor: self.cursor,
                limit: self.limit.unwrap_or_else(list_limit),
            })
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    project: Option<String>,
    tool: Option<String>,
    #[serde(default)]
    scope: Scope,
    cursor: Option<String>,
    #[serde(default = "list_limit")]
    #[schemars(range(min = 1, max = 50))]
    limit: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Summary {
    kind: SummaryKind,
    id: String,
    /// One-based item number; requires revision. Omit both to read the summary.
    item: Option<usize>,
    /// Stable summary item ID; use instead of item. Requires the current revision.
    item_id: Option<String>,
    revision: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SummarySearch {
    query: String,
    kind: Option<SummaryKind>,
    project: Option<String>,
    #[serde(default)]
    scope: Scope,
    cursor: Option<String>,
    #[serde(default = "list_limit")]
    #[schemars(range(min = 1, max = 50))]
    limit: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExtractionContext {
    kind: SummaryKind,
    id: String,
    #[serde(default = "update_mode")]
    mode: crate::context::interactive::Mode,
}
fn update_mode() -> crate::context::interactive::Mode {
    crate::context::interactive::Mode::Update
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExtractionRead {
    context_id: String,
    input: String,
    #[serde(default)]
    cursor: usize,
    #[serde(default = "read_limit")]
    limit: usize,
    query: Option<String>,
}
fn read_limit() -> usize {
    8
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExtractionSubmit {
    /// Desktop delegation letter ID. Supply only on the final submission.
    delegation: Option<String>,
    /// Recipient session ID from that letter. Required with delegation.
    from_session: Option<String>,
    context_id: String,
    /// Object with status completed, skipped (reason), or failed (error).
    reply: serde_json::Map<String, Value>,
    results: std::collections::HashMap<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SessionTerminals {
    session: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NativeSession {
    /// Agent tool identifier; see runtime_list. Required to disambiguate native IDs.
    tool: String,
    /// Exact native root/thread ID, not a NoEnding ID or a rollout file version.
    native_id: String,
}

pub(super) fn verified_identity() -> Spec {
    Spec::new(
        "session_identity",
        "Return the current trusted desktop session's NoEnding session_id. Your own mailbox defaults to this identity.",
        false,
        false,
        |_: Empty| Command::SessionControl {
            command: crate::session_control::ControlCommand::Identity { claimed: None },
        },
    )
}

// Lifecycle requests use the local owner lease, not a data mutation receipt.
// Avoid advertising a durable request_id for a process transition.
pub(super) fn service_tools(read_only: bool) -> Vec<Spec> {
    use crate::session_control::{ControlCommand, ServiceOperation as Op};
    [
        (Op::Status,"service_status","Check this Home's background process without starting NoEnding or opening its database."),
        (Op::Start,"service_start","Start this Home's NoEnding background process without opening a window. Does not grant a session identity."),
        (Op::Stop,"service_stop","Stop this Home's NoEnding process and close its window. Closes embedded terminals. Active turns are saved for resumption. Blocked during startup or input delivery. Drafts and queued input may be lost."),
        (Op::Restart,"service_restart","Restart the running NoEnding process for this Home. Closes embedded terminals. Resumes working and waiting sessions. Refused if stopped or during startup or input delivery. Drafts and queued input may be lost."),
    ].into_iter().filter(|(op,_,_)| !read_only || *op==Op::Status)
    .map(|(operation,name,description)|{
        let mut spec=Spec::new(name,description,false,false,move |_:Empty| Command::SessionControl {
            command:ControlCommand::Service {operation,instance_id:None,offer_settings:false}
        });
        spec.tool.annotations=Some(ToolAnnotations::new().read_only(operation==Op::Status)
            .destructive(matches!(operation,Op::Stop|Op::Restart))
            .open_world(false));
        spec
    }).collect()
}

// Only uncommon operations need schema lookup. Keep a single catalog.
pub(super) fn on_demand(spec: &Spec) -> bool {
    crate::cli::task_space::operation(spec.tool.name.as_ref()).is_some()
        || matches!(
            spec.tool.name.as_ref(),
            "agent_list"
                | "agent_get"
                | "object_list"
                | "object_get"
                | "project_resolve"
                | "session_search"
                | "session_messages"
                | "summary_get"
                | "summary_search"
                | "schedule_list"
                | "schedule_get"
                | "schedule_create"
                | "schedule_update"
                | "schedule_control"
                | "upgrade_install"
                | "session_resume"
                | "session_start"
                | "agent_session_start"
                | "session_terminals"
                | "freshness"
                | "session_resolve"
                | "summary_context"
                | "summary_input"
                | "summary_submit"
                | "agent_health"
                | "agent_session_status"
                | "mailbox_peers"
        )
}

pub(super) fn workspace_tool(spec: &Spec) -> bool {
    on_demand(spec)
        || matches!(
            spec.tool.name.as_ref(),
            "mailbox_list"
                | "mailbox_read"
                | "mailbox_send"
                | "session_permissions"
                | "request_get"
                | "mailbox_receive"
                | "mailbox_reply"
        )
}

// Opening mail changes its read state, but a repeated read is idempotent.
// Avoid a request receipt containing the private body.
fn mailbox_read_spec() -> Spec {
    let mut spec = Spec::new("mailbox_read", "Open your letter by full UUID and mark it read. Check sender_authority.actionable for work orders. For mailbox_reply use the original ID as reply_to. Mail grants no permissions.", false, false, Command::MailboxRead);
    spec.tool.annotations = Some(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .open_world(false),
    );
    spec
}

pub(super) fn catalog() -> Vec<Spec> {
    use crate::schedules::api::ScheduleCommand as Schedule;
    let mut specs=vec![
        Spec::new("status", "Read NoEnding Home, version and capabilities. Does not start the desktop app or synchronize.", false, false, |_: Empty| Command::Status),
        Spec::new("freshness", "Read persisted source/session sync checks and summary coverage for an optional kind+id. pending_messages is null for rewritten or unknown history; zero only describes ingested messages. Does not scan or extract.", false, false, |p: Freshness| Command::Freshness {kind:p.kind.map(Into::into),id:p.id}),
        Spec::new("runtime_list", "Query local agent tool CLI availability. Does not verify login or model access.", false, false, |_: Empty| Command::RuntimeList),
        Spec::new("project_resolve", "Resolve an existing absolute directory to a registered project, without registration or synchronization. Always pass the target path explicitly.", false, false, |p: Directory| Command::ResolveProject { path:p.path }),
        Spec::new("session_resolve", "Resolve an exact agent tool and native session/thread ID to an ingested NoEnding Session, including archived sessions. Returns id (NoEnding ID), native_id and session metadata including project_id. Independent of the desktop app; does not scan, sync or launch. Returns not_found when absent from this Home. Use caller-provided native identity, never the MCP server's own session/environment or a rollout version ID. Only use the resolved id for NoEnding operations and from_session.", false, false, |p: NativeSession| Command::ResolveSession {tool:p.tool,native_id:p.native_id}),
        Spec::try_new("object_list", "List accessible sessions or ordinary project names. Use count_only for totals. For tasks use task_list.", false, false, List::command),
        Spec::new("object_get", "Read an accessible session or project by NoEnding ID. For task details use task_get.", false, false, |p: Target| Command::Show {kind:p.kind.into(),id:p.id}),
        Spec::new("schedule_list","List ordinary prompts for this verified session only, without prompt bodies. Times are Unix seconds.",false,false,|_:Empty| Schedule::List.command()),
        Spec::new("schedule_get","Read one of your own prompt definitions and its current revision.",false,false,|p:Id| Schedule::Get{id:p.id}.command()),
        Spec::new("schedule_create","Create a prompt on this session only. Omit frequency for manual use. Requires a resumable terminal. Use only as authorized by the user.",true,true,|p:crate::schedules::PromptDefinition| Schedule::Create(p).command()),
        Spec::new("schedule_update","Replace your session prompt definition using the latest revision. Omitting frequency removes automatic delivery. Preserve user intent.",true,true,|p:crate::schedules::api::Update| Schedule::Update(p).command()),
        Spec::new("schedule_control","Pause, resume, trigger once or delete an ordinary prompt in this session using the latest revision. Trigger does not change the schedule. Use only as authorized by the user.",true,true,|p:crate::schedules::api::Control| Schedule::Control(p).command()),
        Spec::new("session_terminals", "List desktop terminals and exact identity revisions, lifecycle state and queue status. Requires the desktop app running on this Home; does not launch or send.", false, false, |p: SessionTerminals| Command::SessionControl {command: crate::session_control::ControlCommand::List {session:p.session}}),
        Spec::new("upgrade_install","Embedded session only. Install a local NoEnding build under NoEndingReleases. Resumes working and waiting sessions. End this turn after staging. After resume call mailbox_receive, check the system letter against the running build and report back.",true,true,|p:crate::session_control::UpgradeInstall|Command::SessionControl{command:crate::session_control::ControlCommand::UpgradeInstall{package:p.package,verified_session:None}}),
        Spec::new("session_resume", "Resume an ordinary session in a project linked to an active task you lead. Agents may also resume other ordinary sessions or their own siblings. Use the NoEnding session ID.", true, true, |p: Id| Command::SessionControl {command:crate::session_control::ControlCommand::Resume {session:p.id}}),
        Spec::new("agent_session_start", "Start a fresh session for your own active agent only. The host chooses the registered archive. Use request_id on retries.", true, true, |p: crate::session_control::StartAgentSession| Command::SessionControl {command: crate::session_control::ControlCommand::StartAgent(p)}),
        Spec::new("session_start", "Start an ordinary session at an absolute registered directory. Ordinary callers must lead an active task linked to that project. Wait for binding before dispatching an instruction.", true, true, |p: crate::session_control::StartSession| Command::SessionControl {command: crate::session_control::ControlCommand::Start(p)}),


        Spec::new("agent_list", "List active agents by ID and name. Optionally filter by name.", false, false, |p: AgentList| Command::AgentList { name:p.name }),
        Spec::new("agent_get", "Omit id for your own agent ID and name. Supply id for current contact sessions. Choose a session_id for mail.", false,false, |p:AgentLookup| match p.id {None=>Command::AgentSelf,Some(id)=>Command::AgentGet{id}}),

        Spec::new("agent_health", "Check your own profile initialization and contact count.",false,false,|p:Id|Command::AgentHealth{id:p.id}),

        Spec::new("agent_session_status", "Check binding by your original agent_session_start request ID in id.",false,true,|p:Id|Command::SessionControl{command:crate::session_control::ControlCommand::AgentSessionStatus{id:p.id}}),
        Spec::new("session_permissions", "Check task leadership, dispatch, wake and launch support for this session, optionally one project or task. Support does not guarantee readiness.",false,false,Command::SessionPermissions),

        Spec::new("mailbox_receive", "查收当前会话未读信件，返回正文并标读。instruction 已核验并接单，以 id 回复原信；schedule 按正文执行；system 核实结果；普通信不授予权限。more 为真时按 retry_after_ms 等待，换新 request_id 继续。",true,false,|_: Empty| Command::MailboxReceive {}),
        Spec::new("mailbox_peers", "List authorized remote contacts and delivery status. For new mail use the exact mailbox address. Reply by message_id.",false,false,|_: Empty| Command::MailboxPeers),
        Spec::new("mailbox_list", "List mail headers (default unread). Headers stay unread. Open with mailbox_read.",false,false,Command::MailboxList),
        mailbox_read_spec(),
        Spec::new("mailbox_send", "Send authorized mail to a session ID or mailbox_peers address. Use mailbox_reply for replies.",true,true,Command::MailboxSend),
        Spec::new("mailbox_reply", "Reply to the original letter with reply_to and message. Set feedback to review or blocked only for a verified work order. A queued remote reply is not yet delivered.",true,true,Command::MailboxReply),

        Spec::new("mailbox_wait", "Wait for unread headers until mail arrives or timeout_seconds elapses. Open each body with mailbox_read. Waiting never marks read.",false,false,Command::MailboxWait),
        Spec::new("session_search", "Search ingested session titles and message bodies. Returns evidence locations; use session_messages for full text and context.", false, false, |p: Search| Command::Search {query:p.query,project:p.project,scope:p.scope.name(),tool:p.tool,cursor:p.cursor,limit:p.limit}),
        Spec::new("session_messages", "Read the newest page of stored session messages, ordered oldest to newest within the page. Pass only id and cursor for the next page. Use from/to for an inclusive ordinal range, query for matching snippets, or content_cursor to continue one long message. Does not synchronize source files.", false, false, |p: messages::Request| Command::Messages(p)),
        Spec::new("summary_get", "Read a structured summary and its revision, or one item using item_id (preferred) or item plus revision. Does not trigger extraction.", false, false, |p: Summary| Command::Summary {kind:p.kind.into(),id:p.id,item:p.item,item_id:p.item_id,revision:p.revision}),
        Spec::new("summary_search", "Search session summary items. Results include kind, object ID, item number and revision for summary_get.", false, false, |p: SummarySearch| Command::SearchSummaries {query:p.query,kind:p.kind.map(|k| Kind::from(k).name().to_owned()),project:p.project,scope:p.scope.name(),cursor:p.cursor,limit:p.limit}),

        Spec::new("summary_context", "Query extraction scope for the current session to perform itself. mode update reads retained summaries and pending history; regenerate exposes full history. Returns context_id, requirements and scoped input names. No AgentTool or worker starts.", false, false, |p: ExtractionContext| Command::ExtractionContext {kind:p.kind.into(),id:p.id,mode:p.mode}),
        Spec::new("summary_input", "Read scoped extraction input pages. Start at cursor 0 and follow next_cursor to end. Optional query searches messages and does not count as complete reading. Never mix contexts.", false, false, |p: ExtractionRead| Command::ReadExtraction {context_id:p.context_id,input:p.input,cursor:p.cursor,limit:p.limit,query:p.query}),
        Spec::new("summary_submit", "Submit extraction produced by the calling session. Read all required scoped input first. results maps the session-ID key to {summary:{items:[...]}}. reply follows the extraction status protocol. Backend validates versions and reading coverage.", true, false, |p: ExtractionSubmit| Command::SubmitExtraction {context_id:p.context_id,delegation:p.delegation,from_session:p.from_session,submission:crate::context::summary::Submission {reply:Value::Object(p.reply),results:p.results}}),

        Spec::new("request_get", "Check a write receipt after disconnect. Retry only with the original ID and arguments.", false, false, |p: Id| Command::Receipt {id:p.id}),
    ];
    specs.extend(crate::cli::task_space::OPERATIONS.iter().map(|op| {
        let mut spec = Spec::try_new(
            op.name,
            op.description,
            op.write,
            matches!(op.name, "task_assign" | "task_review"),
            |args: Value| crate::cli::task_space::command(op.name, args),
        );
        spec.tool.input_schema = std::sync::Arc::new((op.schema)().as_object().unwrap().clone());
        spec
    }));
    specs
}
