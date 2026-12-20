//! MCP contracts translate typed arguments into the shared business commands.
use crate::cli::{
    extraction_settings::Patch,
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
        let mut schema = schemars::schema_for!(T).to_value();
        if write {
            schema["properties"]["request_id"] = json!({
                "type":"string", "minLength":1, "maxLength":128,
                "pattern":"^[A-Za-z0-9_-]+$",
                "description":"Optional durable write ID. Reuse the same ID and arguments when retrying; changing the ID can repeat the operation. Generated if omitted."
            });
        }
        let mut tool = Tool::new(name, description, schema.as_object().unwrap().clone());
        tool.output_schema = Some(std::sync::Arc::new(
            json!({
                "type":"object", "required":["schema_version","ok"],
                "properties":{
                    "schema_version":{"type":"integer","const":1},
                    "ok":{"type":"boolean"},
                    "data":{},
                    "error":{"type":"object","required":["code","message"],"properties":{
                        "code":{"type":"string"},"message":{"type":"string"},"details":{}
                    }},
                    "request_id":{"type":"string"}
                }
            })
            .as_object()
            .unwrap()
            .clone(),
        ));
        tool.annotations = Some(
            ToolAnnotations::new()
                .read_only(!write)
                .destructive(write)
                .open_world(open_world),
        );
        Self {
            tool,
            write,
            decode: Box::new(move |value| {
                serde_json::from_value(value)
                    .map(&convert)
                    .map_err(|error| CliError::new("invalid_arguments", error))
            }),
        }
    }
    pub fn command(&self, mut arguments: Value) -> CliResult<(Command, Option<String>)> {
        let object = arguments
            .as_object_mut()
            .ok_or_else(|| CliError::new("invalid_arguments", "参数必须是对象"))?;
        let request_id = if self.write {
            match object.remove("request_id") {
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
    kind: Option<Kind>,
    id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Target {
    kind: Kind,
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
struct List {
    /// Set to true to include only tasks the verified agent leads or that belong to a project it leads.
    #[serde(default)]
    assigned: bool,
    kind: Kind,
    /// Project ID. Supported for sessions and tasks only.
    project: Option<String>,
    /// Agent tool identifier. Supported for sessions only; see runtime_list.
    tool: Option<String>,
    #[serde(default)]
    scope: Scope,
    title: Option<String>,
    /// Exact absolute workspace path filter.
    path: Option<String>,
    cursor: Option<String>,
    /// Page size, 1 to 50. Reuse filters with next_cursor.
    #[serde(default = "list_limit")]
    #[schemars(range(min = 1, max = 50))]
    limit: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Count {
    /// Set to true to include only tasks the verified agent leads or that belong to a project it leads.
    #[serde(default)]
    assigned: bool,
    kind: Kind,
    /// Project ID. Supported for sessions and tasks only.
    project: Option<String>,
    /// Agent tool identifier. Supported for sessions only.
    tool: Option<String>,
    #[serde(default)]
    scope: Scope,
    title: Option<String>,
    /// Exact absolute workspace path filter.
    path: Option<String>,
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
struct RoomTask {
    task: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RoomId {
    room: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RoomMessages {
    room: String,
    run: Option<String>,
    cursor: Option<String>,
    #[serde(default = "default_page_limit")]
    #[schemars(range(min = 1, max = 100))]
    limit: usize,
}
fn default_page_limit() -> usize {
    50
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RoomJoin {
    room: String,
    run: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RoomWait {
    room: String,
    run: String,
    timeout_seconds: Option<u64>,
    #[serde(default = "default_page_limit")]
    #[schemars(range(min = 1, max = 100))]
    limit: usize,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RoomAck {
    room: String,
    run: String,
    through_seq: i64,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RoomLeave {
    room: String,
    run: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Summary {
    kind: Kind,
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
    kind: Option<Kind>,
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
struct TaskItems {
    task: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskItemCreate {
    task: String,
    content: crate::workspace::task_items::CreateItem,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskItemUpdate {
    task: String,
    item_id: String,
    revision: i64,
    patch: crate::workspace::task_items::ItemPatch,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskItemDelete {
    task: String,
    item_id: String,
    revision: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskItemNote {
    task: String,
    item_id: String,
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExtractionContext {
    kind: Kind,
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
    session_id: Option<String>,
    /// Object with status completed, skipped (reason), or failed (error).
    reply: serde_json::Map<String, Value>,
    results: std::collections::HashMap<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskCreate {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    projects: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskUpdate {
    id: String,
    title: Option<String>,
    description: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskProjects {
    id: String,
    /// Complete desired project ID list. An empty list clears only the project links.
    projects: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Archive {
    kind: Kind,
    id: String,
    archived: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Rename {
    id: String,
    name: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SyncArgs {
    /// Sync a single source. Mutually exclusive with session; omit both for all sources.
    source: Option<String>,
    /// Refresh a single ingested session.
    session: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Config {
    /// codex, claude_code, pi, or none. Changing agent tool clears previous overrides.
    tool: Option<String>,
    /// Empty string clears the override and uses the agent tool default.
    model: Option<String>,
    provider: Option<String>,
    effort: Option<String>,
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
        (Op::Stop,"service_stop","Stop this Home's NoEnding process and close its window. Closes idle embedded terminals. Refused unless all are confirmed idle."),
        (Op::Restart,"service_restart","Restart the running NoEnding process for this Home. Closes idle embedded terminals. Refused if stopped or if any terminal is not confirmed idle."),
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

// Shared by the verified desktop catalog and the fallback for newer workspace
// operations. Process management, connector metadata and internal tools stay out.
pub(super) fn workspace_tool(spec: &Spec) -> bool {
    matches!(
        spec.tool.name.as_ref(),
        "schedule_list"
            | "schedule_get"
            | "schedule_create"
            | "schedule_update"
            | "schedule_control"
            | "session_resume"
            | "session_start"
            | "agent_session_start"
            | "session_terminals"
            | "agent_list"
            | "agent_get"
            | "agent_publish"
            | "agent_rename"
            | "agent_create"
            | "freshness"
            | "project_resolve"
            | "session_resolve"
            | "object_list"
            | "object_count"
            | "session_search"
            | "object_get"
            | "session_messages"
            | "summary_get"
            | "summary_search"
            | "task_items"
            | "task_create"
            | "task_update"
            | "object_archive"
            | "task_item_create"
            | "task_item_update"
            | "task_item_note"
            | "task_projects_set"
            | "project_rename"
            | "summary_context"
            | "summary_input"
            | "summary_submit"
            | "room_resolve"
            | "room_show"
            | "room_messages"
            | "room_send"
            | "room_stop"
            | "agent_self"
            | "team_self"
            | "team_show"
            | "team_dismiss"
            | "team_transfer"
            | "team_update"
            | "team_update_position"
            | "agent_templates"
            | "agent_health"
            | "agent_session_status"
            | "session_permissions"
            | "team_add_member"
            | "team_remove_member"
            | "team_appoint"
            | "mailbox_peers"
            | "mailbox_list"
            | "mailbox_read"
            | "mailbox_send"
            | "mailbox_mark"
            | "request_get"
    )
}

pub(super) fn catalog() -> Vec<Spec> {
    use crate::schedules::api::ScheduleCommand as Schedule;
    vec![
        Spec::new("status", "Read NoEnding Home, version and capabilities. Does not start the desktop app or synchronize.", false, false, |_: Empty| Command::Status),
        Spec::new("freshness", "Read persisted source/session sync checks and summary coverage for an optional kind+id. pending_messages is null for rewritten or unknown history; zero only describes ingested messages. Does not scan or extract.", false, false, |p: Freshness| Command::Freshness {kind:p.kind,id:p.id}),
        Spec::new("runtime_list", "Query local agent tool CLI availability and extraction capabilities. Does not verify login or model access.", false, false, |_: Empty| Command::RuntimeList),
        Spec::new("project_resolve", "Resolve an existing absolute directory to a registered project, without registration or synchronization. Always pass the target path explicitly.", false, false, |p: Directory| Command::ResolveProject { path:p.path }),
        Spec::new("session_resolve", "Resolve an exact agent tool and native session/thread ID to an ingested NoEnding Session, including archived sessions. Returns id (NoEnding ID), native_id and session metadata including project_id. Independent of the desktop app; does not scan, sync or launch. Returns not_found when absent from this Home. Use caller-provided native identity, never the MCP server's own session/environment or a rollout version ID. Only use the resolved id for NoEnding operations and from_session.", false, false, |p: NativeSession| Command::ResolveSession {tool:p.tool,native_id:p.native_id}),
        Spec::new("object_list", "List sessions, tasks or projects with filters and pagination. Task rows contain id, title and updated_at. Use object_get for details. Use scope=all to include archived objects. Read summaries separately.", false, false, |p: List| Command::List {filters:ObjectFilters {kind:p.kind,assigned:p.assigned,project:p.project,scope:p.scope.name(),tool:p.tool,title:p.title,path:p.path},cursor:p.cursor,limit:p.limit}),
        Spec::new("object_count", "Count sessions, tasks or projects in this Home, with the same filters as object_list and without pagination. Returns count and scope. Project counts include agent projects and report their subtotal as agent_count.", false, false, |p: Count| Command::Count {filters:ObjectFilters {kind:p.kind,assigned:p.assigned,project:p.project,scope:p.scope.name(),tool:p.tool,title:p.title,path:p.path}}),
        Spec::new("object_get", "Read one session, task or project by NoEnding ID. Full project and task details include responsible_agent ({id, name} or null) and paths or linked projects. For a task outside your normal scope, only id, title and description are returned.", false, false, |p: Target| Command::Show {kind:p.kind,id:p.id}),
        Spec::new("schedule_list","List ordinary prompts for this verified session only, without prompt bodies. Times are Unix seconds.",false,false,|_:Empty| Schedule::List.command()),
        Spec::new("schedule_get","Read one of your own prompt definitions and its current revision. Excludes heartbeats.",false,false,|p:Id| Schedule::Get{id:p.id}.command()),
        Spec::new("schedule_create","Create a prompt on this session only. Omit frequency for manual use. Requires a resumable terminal. Use only as authorized by the user.",true,true,|p:crate::schedules::PromptDefinition| Schedule::Create(p).command()),
        Spec::new("schedule_update","Replace your session prompt definition using the latest revision. Omitting frequency removes automatic delivery. Preserve user intent.",true,true,|p:crate::schedules::api::Update| Schedule::Update(p).command()),
        Spec::new("schedule_control","Pause, resume, trigger once or delete an ordinary prompt in this session using the latest revision. Trigger does not change the schedule. Use only as authorized by the user.",true,true,|p:crate::schedules::api::Control| Schedule::Control(p).command()),
        Spec::new("session_terminals", "List desktop terminals and exact identity revisions, lifecycle state and queue status. Requires the desktop app running on this Home; does not launch or send.", false, false, |p: SessionTerminals| Command::SessionControl {command: crate::session_control::ControlCommand::List {session:p.session}}),
        Spec::new("session_resume", "Resume another non-archived session of your own active agent profile, or an ordinary project session you manage. Use the NoEnding session ID.", true, true, |p: Id| Command::SessionControl {command:crate::session_control::ControlCommand::Resume {session:p.id}}),
        Spec::new("agent_session_start", "Start a fresh embedded session for your own active agent ID without a team role, or as chief assign work to another active team member. The host chooses the registered archive. Self-starts use your prompt unchanged. This does not read or resume earlier conversations. Reuse request_id on retries.", true, true, |p: crate::session_control::StartAgentSession| Command::SessionControl {command: crate::session_control::ControlCommand::StartAgent(p)}),
        Spec::new("session_start", "As chief or project lead, start an ordinary session in a project you manage. The required cwd must be an existing absolute project directory. Requires the desktop app on this Home. Messages over 2000 UTF-16 units use a private UTF-8 text file. Returns terminal ID with pending binding, not a fabricated session ID. Initial text is an ordinary startup prompt; subsequent cross-session messages use mailbox_send.", true, true, |p: crate::session_control::StartSession| Command::SessionControl {command: crate::session_control::ControlCommand::Start(p)}),
        Spec::new("agent_create", "As the workspace chief, create an agent in this NoEnding Home when requested by the user. Name is required. To initialize from an approved template pass template with id and revision from agent_templates. Optionally initialize its personality, public specialty (one line, up to 80 characters) and introduction (at most 200 characters). Returns its public ID and name. Reuse the same request_id when retrying.", true, false, Command::AgentCreate),
        Spec::new("agent_publish", "Publish your own verified agent's introduction and complete contact list using the revision from agent_get. Omit specialty to keep it, or send an empty string to clear it. Only active sessions in your archive may be made public. Empty contacts hides all. Do not include private details.", true, false, Command::AgentPublish),
        Spec::new("agent_rename", "With user authorization, rename your own active agent by ID, even outside the team. Only the current workspace chief may also rename any other active agent in this Home, regardless of membership. Supply name and the public card revision from agent_get. Keeps IDs, appointments, contacts and history. Reuse request_id and arguments on retries.", true, false, Command::AgentRename),
        Spec::new("agent_list", "Find unarchived agents in this NoEnding Home, optionally by name. Returns their public IDs and names. Use an ID to read the introduction or address a letter.", false, false, |p: AgentList| Command::AgentList { name:p.name }),
        Spec::new("agent_get", "Read a public agent card with name, ID, visible positions, specialty, intro and published contacts. Send mail to contacts[].session_id, not the agent ID. No private history or titles.", false, false, |p: Id| Command::AgentGet { id:p.id }),
        Spec::new("team_update", "With user authorization, the chief can edit the team name, display labels, introduction (description) or guidelines. Supply the team_show revision and only fields to change.", true,false,Command::TeamUpdate),
        Spec::new("team_update_position", "With user authorization, the chief can edit a position description or prompt. Supply the team_show revision. Does not change appointments.",true,false,Command::TeamUpdatePosition),
        Spec::new("agent_health", "Check initialization, skill, heartbeat and public contact readiness. Self or chief for active members. No private contents or session IDs.",false,false,|p:Id|Command::AgentHealth{id:p.id}),
        Spec::new("agent_templates", "As chief, list names and versions of user-approved initialization templates. Pass template {id,revision} to agent_create.",false,false,|_:Empty|Command::AgentTemplates),
        Spec::new("agent_session_status", "Check binding by your original agent_session_start request ID in id. The original target must still be allowed. Does not expose the member session or prove acceptance.",false,true,|p:Id|Command::SessionControl{command:crate::session_control::ControlCommand::AgentSessionStatus{id:p.id}}),
        Spec::new("session_permissions", "Check current verified session capabilities, optionally for one project or task ID. No grants.",false,false,Command::SessionPermissions),
        Spec::new("team_self", "Read your verified agent ID, membership, own appointments and team guidelines. For the roster or edit revision use team_show.", false, false, |_: Empty| Command::TeamSelf),
        Spec::new("team_show", "Read the workspace team, member_ids, revision, collaboration rules, positions, target project/task IDs and appointed agent IDs.", false, false, |_: Empty| Command::TeamShow),
        Spec::new("team_add_member", "With user authorization, the current chief can add an existing agent as a team member without appointing a position. Pass the revision from team_show.", true, false, Command::TeamAddMember),
        Spec::new("team_remove_member", "With user authorization, the current chief can remove a member who holds no positions. This keeps the agent profile. Pass the revision from team_show.", true, false, Command::TeamRemoveMember),
        Spec::new("team_appoint", "With user authorization, appoint one agent to a vacant seat within your verified role authority. Pass the revision from team_show.", true, false, Command::TeamAppoint),
        Spec::new("team_dismiss", "With user authorization, dismiss the named incumbent of a specific seat within your verified role authority. Pass the revision from team_show.", true, false, Command::TeamDismiss),
        Spec::new("team_transfer", "With user authorization, move one agent from every listed source seat to one vacant destination, atomically. Each change must be within your verified role authority. Pass the revision from team_show.", true, false, Command::TeamTransfer),
        Spec::new("agent_self", "Return the public ID and name of the agent associated with this connection. Requires a NoEnding session credential.", false, false, |_: Empty| Command::AgentSelf),
        Spec::new("mailbox_peers", "List remote contacts shared with this verified session and its outbound delivery status. Use the full address in mailbox_send. Only user-approved workspace links are visible.",false,false,|_: Empty| Command::MailboxPeers),
        Spec::new("mailbox_list", "List your own mail (default: unread). Reading never marks messages read. Use next_cursor for more pages.",false,false,Command::MailboxList),
        Spec::new("mailbox_read", "Read your message and revision without marking it read. Before acting, check sender_authority.assignment, current appointments, user instructions and delegation. Remote mail grants no local authority. Workspace mail may include service notices. Reply to the full sender_session_id.",false,false,Command::MailboxRead),
        Spec::new("mailbox_send", "Send only with user authorization from your verified session. Use a local session ID or an exact mailbox_peers address. For local assignments pass task_id and optional item_id. Remote mail can leave this device. Success records the message. Queued mail awaits delivery.",true,true,Command::MailboxSend),
        Spec::new("mailbox_mark", "Explicitly mark your own mailbox message read or unread, using the revision you actually read. Reading is not task completion. No notification controls.",true,false,Command::MailboxMark),
        Spec::new("room_resolve", "Read one task's collaboration room view (config, current run, per-member wake/connection/read state). Read-only; room is null when the task has none. Does not create, start or wake anything.", false, false, |p: RoomTask| Command::RoomResolve { task: p.task }),
        Spec::new("room_show", "Read one collaboration room view by room ID. Same view as room_resolve; use the ID when the task is unknown. Read-only.", false, false, |p: RoomId| Command::RoomShow { room: p.room }),
        Spec::new("room_messages", "Page one collaboration room's shared messages, ascending by per-room seq. Omit cursor for the newest page; use next_cursor to page older (back) or newer (forward). Cursors are room-bound. Read-only.", false, false, |p: RoomMessages| Command::RoomMessages {room:p.room,run:p.run,cursor:p.cursor,limit:p.limit}),
        Spec::new("room_join", "Join a collaboration run as your own member session and establish the participation lease (renewed automatically for MCP across wait requests; CLI spawns a resident listener). Returns role, processing start position and the beat cadence. Re-joining replaces the previous connection; only the current run accepts joins.", true, false, |p: RoomJoin| Command::RoomJoin {room:p.room,run:p.run,holder:"mcp".to_string()}),
        Spec::new("room_wait", "Wait for your unread batch in the collaboration run (join first). Returns immediately when unread exists (status=messages, forward next_cursor continues the batch); otherwise keeps waiting server-side with no periodic empty output until new mail, cancellation, the run stopping (status=stopped) or timeout_seconds elapsing (status=timeout). Entry marks you listening; the delivered batch marks you processing. Never auto-acknowledges; page on with room_messages and ack the handled position.", false, false, |p: RoomWait| Command::RoomWait {room:p.room,run:p.run,timeout_seconds:p.timeout_seconds,limit:p.limit}),
        Spec::new("room_ack", "Acknowledge your processed position through one per-room seq after handling the batch. Forward-only within the current run; does not change your phase. Requires an earlier room_join.", true, false, |p: RoomAck| Command::RoomAck {room:p.room,run:p.run,through_seq:p.through_seq}),
        Spec::new("room_leave", "End your own participation in this run's room. Idempotent, allowed on a stopped run, never touches other runs.", true, false, |p: RoomLeave| Command::RoomLeave {room:p.room,run:p.run}),
        Spec::new("room_send", "Send one message to a collaboration room's current run as your verified member session. Only run members may write. The run must not be stopped; retries reuse the request envelope.", true, false, Command::RoomSend),
        Spec::new("room_stop", "Stop a collaboration run. Only the room's current coordinator session may call this; the desktop user always can. Appends a stop notice with the real initiator and ends every waiter.", true, false, Command::RoomStop),
        Spec::new("mailbox_wait", "Wait for unread mail in one mailbox instead of re-polling mailbox_list. Existing unread mail returns immediately as a mailbox_list page with status=messages. Otherwise the server waits until unread mail arrives, cancellation, disconnect, recipient session deletion (not_found), or the optional timeout_seconds elapses (status=timeout). Use a timeout that fits the host for a short wait when a reply is expected soon. Stop when the expected reply arrives or the overall waiting window expires. For continuous listening requested by the user, follow their stopping condition. The tool never marks mail read. Use mailbox_list next_cursor for subsequent pages and mailbox_mark to mark a message.",false,false,Command::MailboxWait),
        Spec::new("session_search", "Search ingested session titles and message bodies. Returns evidence locations; use session_messages for full text and context.", false, false, |p: Search| Command::Search {query:p.query,project:p.project,scope:p.scope.name(),tool:p.tool,cursor:p.cursor,limit:p.limit}),
        Spec::new("session_messages", "Read the newest page of stored session messages, ordered oldest to newest within the page. Pass only id and cursor for the next page. Use from/to for an inclusive ordinal range, query for matching snippets, or content_cursor to continue one long message. Does not synchronize source files.", false, false, |p: messages::Request| Command::Messages(p)),
        Spec::new("summary_get", "Read a structured summary and its revision, or one item using item_id (preferred) or item plus revision. Does not trigger extraction.", false, false, |p: Summary| Command::Summary {kind:p.kind,id:p.id,item:p.item,item_id:p.item_id,revision:p.revision}),
        Spec::new("summary_search", "Search summary items across sessions, tasks and projects. Results include kind, object ID, item number and revision for summary_get.", false, false, |p: SummarySearch| Command::SearchSummaries {query:p.query,kind:p.kind.map(|k| serde_json::to_value(k).unwrap().as_str().unwrap().to_owned()),project:p.project,scope:p.scope.name(),cursor:p.cursor,limit:p.limit}),
        Spec::new("task_items", "List work items with IDs and revisions. Any active, verified session can read items of any task, including archived tasks, without gaining project or history access.", false, false, |p: TaskItems| Command::TaskItems {task:p.task}),
        Spec::new("task_item_create", "Create a work item with title and optional goal/acceptance description. Progress starts empty. Independent of summaries; does not start or notify an AgentTool.", true, false, |p: TaskItemCreate| Command::CreateTaskItem {task:p.task,content:p.content}),
        Spec::new("task_item_update", "Edit one work item at its current revision. Omitted fields stay unchanged; details replace the entire progress list and must retain valid existing facts. For one new note prefer task_item_note. Details record progress, results and blockers, not child tasks. Never changes summaries or extraction progress.", true, false, |p: TaskItemUpdate| Command::UpdateTaskItem {task:p.task,item_id:p.item_id,revision:p.revision,patch:p.patch}),
        Spec::new("task_item_note", "As an active verified session, append one progress note to a known active task item. The server adds your session ID. Supply plain text without a signature. No revision needed. Reuse request_id on retries. Rewriting details requires management rights and task_item_update.", true, false, |p: TaskItemNote| Command::AppendTaskItemNote {task:p.task,item_id:p.item_id,text:p.text}),
        Spec::new("task_item_delete", "Permanently remove a work item at its current revision. Used for explicitly abandoned work or duplicates whose useful content has been merged. A blocker alone does not authorize deletion.", true, false, |p: TaskItemDelete| Command::DeleteTaskItem {task:p.task,item_id:p.item_id,revision:p.revision}),
        Spec::new("summary_context", "Query extraction scope for the current session to perform itself. mode update reads retained summaries and pending history; regenerate exposes full history. Returns context_id, requirements and scoped input names. No AgentTool or worker starts.", false, false, |p: ExtractionContext| Command::ExtractionContext {kind:p.kind,id:p.id,mode:p.mode}),
        Spec::new("summary_input", "Read scoped extraction input pages. Start at cursor 0 and follow next_cursor to end. Optional query searches messages and does not count as complete reading. Never mix contexts.", false, false, |p: ExtractionRead| Command::ReadExtraction {context_id:p.context_id,input:p.input,cursor:p.cursor,limit:p.limit,query:p.query}),
        Spec::new("summary_submit", "Submit extraction produced by the calling session. Read all required scoped input first. results maps session-ID/task-ID/project-ID keys to {summary:{items:[...]}}. reply follows the extraction status protocol. For a project, pass session_id to submit one pending session immediately; omit it to submit the project after all pending sessions are saved. Backend validates versions and reading coverage.", true, false, |p: ExtractionSubmit| Command::SubmitExtraction {context_id:p.context_id,delegation:p.delegation,from_session:p.from_session,submission:crate::context::summary::Submission {session_id:p.session_id,reply:Value::Object(p.reply),results:p.results}}),
        Spec::new("task_create", "Create a task with optional description and project associations. Does not launch a session.", true, false, |p: TaskCreate| Command::CreateTask {title:p.title,description:p.description,projects:p.projects}),
        Spec::new("task_update", "Edit a task title or description. Supply at least one field; omitted fields are preserved.", true, false, |p: TaskUpdate| Command::UpdateTask {id:p.id,title:p.title,description:p.description}),
        Spec::new("task_projects_set", "Replace all project associations of a task. An empty projects list clears only the project links.", true, false, |p: TaskProjects| Command::SetTaskProjects {id:p.id,projects:p.projects}),
        Spec::new("object_archive", "Archive or restore a task (kind=task) within your task management scope. Archiving stops active collaboration. Session and project archival require the desktop user.", true, false, |p: Archive| Command::Archive {kind:p.kind,id:p.id,archived:p.archived}),
        Spec::new("project_rename", "Rename a registered project without moving its directories.", true, false, |p: Rename| Command::RenameProject {id:p.id,name:p.name}),
        Spec::new("path_register", "Register an existing absolute workspace directory and resolve/create its project using NoEnding's workspace rules.", true, false, |p: Directory| Command::RegisterPath {path:p.path}),
        Spec::new("source_list", "List configured session ingestion sources. Does not scan their contents.", false, false, |_: Empty| Command::Sources),
        Spec::new("sync", "Explicitly synchronize all sources, one source, or one session. Waits for ingestion; does not invoke a model. Partial failures retain successful updates.", true, false, |p: SyncArgs| Command::Sync {source:p.source,session:p.session}),
        Spec::new("summary_config_get", "Read extraction AgentTool, model, provider and reasoning overrides.", false, false, |_: Empty| Command::ExtractionSettings),
        Spec::new("summary_config_set", "Patch extraction configuration without invoking a model. At least one field is required. Empty runtime fields clear overrides; tool none disables extraction. Check runtime_list for local availability.", true, false, |p: Config| Command::ConfigureExtraction {patch:Patch {tool:p.tool,model:p.model,provider:p.provider,effort:p.effort}}),
        Spec::new("request_get", "Inspect a durable write receipt by its request ID after a timeout or disconnect. Running/interrupted requests must not be blindly repeated with a new ID.", false, false, |p: Id| Command::Receipt {id:p.id}),
    ]
}
