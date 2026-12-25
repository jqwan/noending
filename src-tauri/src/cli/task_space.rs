//! One public contract for CLI arguments, the live MCP catalog and raw RPC.
//! Authorization and optimistic concurrency are rechecked by the domain service.
use super::{service::Command, CliError, CliResult};
use crate::{
    storage::Db,
    workspace::{home::NoEndingHome, task_space},
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct CreateItem {
    title: String,
}

pub(crate) struct Operation {
    pub name: &'static str,
    pub description: &'static str,
    pub write: bool,
    pub manager_only: bool,
    pub schema: fn() -> Value,
    validate: fn(&Value) -> CliResult<()>,
}

// Keep the original JSON when validating so an absent field remains distinct
// from explicitly clearing it. The same bytes also identify request retries.
macro_rules! operations {
    ($( $name:literal, $description:literal, $write:literal, $manager:literal, $args:ident { $($field:ident:$ty:ty),* $(,)? } );* $(;)?) => {
        $(
            #[derive(Deserialize,JsonSchema)]
            #[serde(deny_unknown_fields)]
            #[allow(dead_code)]
            struct $args { $($field:$ty),* }
        )*
        pub(crate) static OPERATIONS: &[Operation] = &[
            $(Operation {
                name:$name, description:$description,write:$write,manager_only:$manager,
                schema:|| schemars::schema_for!($args).to_value(),
                validate:|value| $args::deserialize(value).map(|_|()).map_err(|e|CliError::new("invalid_arguments",e)),
            }),*
        ];
    };
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Assignment {
    item_id: String,
    /// Exact letter body. Include the work and checks for this round.
    instruction: String,
    project_id: Option<String>,
    tool: Option<String>,
    /// Sessions to skip this round for automatic assignment by project_id only.
    exclude_session_ids: Option<Vec<String>>,
    session_id: Option<String>,
    revision: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ReportAction {
    Progress,
    Help,
    Submit,
}

operations! {
    "task_report","仅执行方使用已接单的 dispatch_id。progress 替换临时进度，help 请求负责人协助，submit 正式交付并锁定本轮。交付后用 mailbox_send 补充说明。",true,false,TaskReport {dispatch_id:String,action:ReportAction,message:String};
    "task_list", "List tasks visible to this session. Use mine only for personal status, omit it when checking for duplicate work. Set pending_changes for unreviewed changes. Continue with next_cursor as after.",false,false,TaskList {
        project_id:Option<String>, mine:Option<bool>, pending_changes:Option<bool>, status:Option<String>, visibility:Option<Visibility>,
        dispatch_id:Option<String>, after:Option<u64>, limit:Option<u32>
    };
    "task_projects","List online personal workspaces and ordinary projects. Use workspace_id for task_targets, or link a project id for automatic assignment.",false,true,TaskProjects {};
    "task_targets","List eligible sessions for explicit assignment by the active task lead. Default local, or filter by project_id or a personal workspace_id from task_projects. No project link required. Continue with next_cursor as after.",false,true,TaskTargets {task_id:String,project_id:Option<String>,workspace_id:Option<String>,after:Option<u64>,limit:Option<u32>};
    "task_get","Read a task, shared items, current versions, activity and dispatch rounds. Active items can include temporary progress. Only formal submissions can be reviewed. Each round has an optional approved verdict. Private mail is excluded.",false,false,TaskGet {task_id:String,before:Option<i64>,limit:Option<u32>};
    "task_create","Create and lead a task. At least one local project is required. Ordinary sessions include their own. Agents default to their own internal project unless ordinary projects are specified. Unbound sessions must supply a local ordinary project in project_ids.",true,true,TaskCreate {
        title:String,description:String,project_ids:Option<Vec<String>>,items:Option<Vec<CreateItem>>
    };
    "task_update","Edit at the current version. Keep at least one local project. Agent projects are exclusive and fixed at creation. Acknowledge changes with reviewed_through alone. Use task_close for delivery.",true,true,TaskUpdate {
        task_id:String,version:i64,title:Option<String>,description:Option<String>,project_ids:Option<Vec<String>>,
        priority:Option<String>,
        status:Option<String>,visibility:Option<String>,due_at:Option<String>,text:Option<String>,reviewed_through:Option<i64>
    };
    "task_transfer","Hand off to an eligible lead_session_id with context and pending work in text. Internal tasks stay within the same agent.",true,true,TaskTransfer {
        task_id:String,version:i64,lead_session_id:String,text:String
    };
    "task_close","Record a verified delivery conclusion after review and resolution of outstanding dispatches.",true,true,TaskClose {
        task_id:String,version:i64,conclusion:String
    };
    "item_create","Add one title to a task you lead. Write instructions when assigning.",true,true,ItemCreate {
        task_id:String,title:String
    };
    "item_update","Rename or change status at the current revision. Use active to start or reopen, completed for your own work, cancelled to cancel. Resolve outstanding assignments first.",true,true,ItemUpdate {
        task_id:String,item_id:String,revision:i64,title:Option<String>,status:Option<ItemStatus>
    };
    "task_assign","Provide item_id, instruction and either project_id (linked project, own siblings for internal tasks) or session_id (explicit). External assignees of internal tasks receive only instruction. Check each result.",true,true,TaskAssign {
        task_id:String,assignments:Vec<Assignment>,version:Option<i64>
    };
    "task_append","Add instructions to an accepted round before review. The worker reports against the original dispatch_id.",true,true,TaskAppend {
        task_id:String,dispatch_id:String,instruction:String
    };
    "task_review","Review only a formal submission (feedback=review) by its reply_id. Approve without text, or return it with text as the next letter body to the same session.",true,true,TaskReview {
        task_id:String,item_id:String,reply_id:String,approved:bool,text:Option<String>
    };
    "task_stop","End an exceptional assignment after verifying the original session has stopped.",true,true,TaskStop {
        task_id:String,dispatch_id:String,reason:Option<String>,verified_stop:Option<String>
    };
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ItemStatus {
    Active,
    Completed,
    Cancelled,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    Normal,
    Archived,
}

pub(crate) fn operation(name: &str) -> Option<&'static Operation> {
    OPERATIONS.iter().find(|op| op.name == name)
}
pub(super) fn retired() -> CliError {
    CliError::new("invalid_arguments", "请使用 task_list 或 task_get 读取任务")
}
fn validate(name: &str, args: &Value, write: bool) -> CliResult<()> {
    let op = operation(name)
        .filter(|op| op.write == write && args.is_object())
        .ok_or_else(|| CliError::new("invalid_arguments", "任务操作、参数或读写入口错误"))?;
    (op.validate)(args)?;
    if name == "task_targets" {
        let project = args["project_id"].as_str();
        let workspace = args["workspace_id"].as_str();
        if project.is_some() && workspace.is_some()
            || project.or(workspace).is_some_and(|id| id.trim().is_empty())
        {
            return Err(CliError::new(
                "invalid_arguments",
                "project_id 与 workspace_id 最多指定一个，且不能留空",
            ));
        }
    }
    if name == "task_transfer"
        && ["lead_session_id", "text"]
            .iter()
            .any(|key| args[*key].as_str().is_none_or(|v| v.trim().is_empty()))
    {
        return Err(CliError::new(
            "invalid_arguments",
            "交接须指定新的 lead_session_id 并填写交接说明 text",
        ));
    }
    Ok(())
}
pub(crate) fn command(name: &str, args: Value) -> CliResult<Command> {
    let op = operation(name).ok_or_else(|| CliError::new("invalid_arguments", "未知任务操作"))?;
    validate(name, &args, op.write)?;
    Ok(if op.write {
        Command::TaskSpaceWrite {
            name: name.into(),
            args,
        }
    } else {
        Command::TaskSpaceRead {
            name: name.into(),
            args,
        }
    })
}

pub(crate) fn error(err: crate::error::AppError) -> CliError {
    if let crate::error::AppError::Other(message) = &err {
        if let Some((code, description)) = message.split_once(':') {
            if matches!(
                code,
                "permission_denied"
                    | "version_conflict"
                    | "invalid_state"
                    | "unsupported_target"
                    | "request_conflict"
                    | "invalid_arguments"
                    | "not_found"
            ) {
                return CliError::new(code, description.trim());
            }
        }
    }
    err.into()
}

pub(super) fn read(db: &Db, session: &str, name: &str, args: &Value) -> CliResult<Value> {
    validate(name, args, false)?;
    task_space::read(db, Some(session), name, args).map_err(error)
}

pub(super) fn write(
    home: &NoEndingHome,
    db: &Db,
    session: &str,
    id: &str,
    name: &str,
    args: &Value,
) -> CliResult<Value> {
    validate(name, args, true)?;
    // Progress must never enter durable receipts. Help and delivery reuse
    // mailbox receipts, including confirmed retries across process restarts.
    if name == "task_report" {
        return crate::mailbox::report(db, home, session, args, id);
    }
    let digest = Sha256::digest(serde_json::to_vec(&(name, args))?);
    super::receipts::execute_task(
        super::receipts::Request {
            home,
            db,
            session,
            id,
        },
        name,
        &digest,
        args["task_id"].as_str(),
        || task_space::write(db, Some(session), name, args, id).map_err(error),
    )
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Scope {
    pub agent: bool,
    pub can_lead: bool,
    pub tasks: bool,
    pub manages: bool,
}

impl Scope {
    pub(crate) fn verified(access: &super::access::Access) -> CliResult<Self> {
        access.require(access.active_session)?;
        let tasks = access.scoped_ids(super::service::Kind::Task);
        Ok(Self {
            agent: access.active_agent,
            can_lead: access.can_lead(),
            tasks: access.active_agent || !tasks.is_empty(),
            manages: !access.managed.is_empty(),
        })
    }
    pub(crate) fn allows(self, name: &str) -> bool {
        if let Some(op) = operation(name) {
            if op.manager_only {
                return match name {
                    "task_create" | "task_projects" => self.can_lead,
                    _ => self.manages,
                };
            }
            if name == "task_list" || name == "task_report" {
                return self.can_lead;
            }
            return !op.write && self.tasks;
        }
        if matches!(name, "session_start" | "session_resume") {
            return self.agent || self.manages;
        }
        self.agent
            || !matches!(
                name,
                "agent_health" | "agent_session_start" | "agent_session_status"
            )
    }
}

#[test]
fn task_assign_preserves_exclusions_per_assignment() {
    use serde_json::json;

    let assignments = json!([
        {"instruction":"check","item_id":"a","project_id":"p","exclude_session_ids":["s1","s2"]},
        {"instruction":"check","item_id":"b","project_id":"p"},
        {"instruction":"check","item_id":"c","session_id":"s1"}
    ]);
    let Command::TaskSpaceWrite { name, args } = command(
        "task_assign",
        json!({"task_id":"t","assignments":assignments}),
    )
    .unwrap() else {
        panic!("expected a task assignment request")
    };
    assert_eq!(name, "task_assign");
    assert_eq!(args["assignments"], assignments);
}
