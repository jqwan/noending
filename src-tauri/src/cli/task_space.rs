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
    description: Option<String>,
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
    project_id: Option<String>,
    tool: Option<String>,
    /// Sessions to skip this round for automatic assignment by project_id only.
    exclude_session_ids: Option<Vec<String>>,
    session_id: Option<String>,
    revision: Option<i64>,
}

operations! {
    "task_list", "List shared tasks visible to this session. Set pending_changes for unreviewed changes or pending reply reconciliation. Continue with next_cursor as after.",false,false,TaskList {
        project_id:Option<String>, mine:Option<bool>, pending_changes:Option<bool>, status:Option<String>, visibility:Option<Visibility>,
        dispatch_id:Option<String>, after:Option<u64>, limit:Option<u32>
    };
    "task_projects","Discover online personal projects. Select the intended workspace and matching_project_ids; include the returned project id in project_ids before dispatch.",false,true,TaskProjects {};
    "task_targets","For an explicit session choice, list candidate IDs in a linked local or personal project. For random assignment, pass project_id directly to task_assign. Only local projects include launch paths. Active task lead only. Continue with next_cursor as after.",false,true,TaskTargets {task_id:String,project_id:String,after:Option<u64>,limit:Option<u32>};
    "task_get","Read a task, shared items, current versions, activity and dispatch rounds. The latest valid reply can yield status review (【送验】) or blocked=true (【受阻】). Check each round's approved and conclusion. Private mail is excluded.",false,false,TaskGet {task_id:String,before:Option<i64>,limit:Option<u32>};
    "task_create","Create a task led by this session. Its ordinary project is automatically included. Link additional ordinary projects via project_ids.",true,true,TaskCreate {
        title:String,description:String,project_ids:Option<Vec<String>>,items:Option<Vec<CreateItem>>,
        owner_agent_id:Option<String>,lead_session_id:Option<String>
    };
    "task_update","Edit a task at its current version. To acknowledge reviewed changes alone, set reviewed_through to the activity_cursor you checked. To reconcile one original letter, send only task_id, version and reconcile_message_id (full UUID from task_get.reconcile_pending). Use task_close for delivery.",true,true,TaskUpdate {
        task_id:String,version:i64,title:Option<String>,description:Option<String>,project_ids:Option<Vec<String>>,
        priority:Option<String>,
        status:Option<String>,visibility:Option<String>,due_at:Option<String>,text:Option<String>,reviewed_through:Option<i64>,reconcile_message_id:Option<String>
    };
    "task_transfer","Request or accept a handoff, or take over from another session of your own agent. Include context and pending work.",true,true,TaskTransfer {
        task_id:String,version:i64,action:Transfer,owner_agent_id:Option<String>,lead_session_id:Option<String>,text:String
    };
    "task_close","Record a verified delivery conclusion after review and resolution of outstanding dispatches.",true,true,TaskClose {
        task_id:String,version:i64,conclusion:String
    };
    "item_create","Create a separately reviewable item on a task you lead.",true,true,ItemCreate {
        task_id:String,title:String,description:Option<String>
    };
    "item_update","Edit title or description at the current revision. Use active to start or reopen, or cancelled with a reason in text. Use task_review to complete an item.",true,true,ItemUpdate {
        task_id:String,item_id:String,revision:i64,title:Option<String>,description:Option<String>,
        status:Option<ItemStatus>,text:Option<String>
    };
    "document_list","List shared task documents. Continue with the same snapshot and next offset.",false,false,DocumentList {
        task_id:String,search:Option<String>,item_id:Option<String>,limit:Option<u32>,offset:Option<u32>,snapshot:Option<u64>
    };
    "document_get","Read a shared task document, optionally at a specific version or section.",false,false,DocumentGet {
        task_id:String,id:String,version:Option<i64>,section:Option<String>
    };
    "document_save","Create a shared document, or supply id and base_version to edit. Keep the draft and compare on conflict.",true,false,DocumentSave {
        task_id:String,id:Option<String>,base_version:Option<i64>,title:String,body:String,summary:Option<String>,item_ids:Option<Vec<String>>
    };
    "document_restore","Restore a historical document version as a new version using the current base_version.",true,false,DocumentRestore {
        task_id:String,id:String,base_version:i64,version:i64
    };
    "task_assign","As lead, pass item_id with a linked project_id for random assignment (optional tool and exclude_session_ids) or session_id for an exact target. Either mode accepts revision. Check each result for errors.",true,true,TaskAssign {
        task_id:String,assignments:Vec<Assignment>,version:Option<i64>
    };
    "task_review","After confirming work has stopped, use the latest reply_id to approve or return the round to the original session. For your own work use revision and approved=true without reply_id. Put the public conclusion or rework instructions in text.",true,true,TaskReview {
        task_id:String,item_id:String,reply_id:Option<String>,revision:Option<i64>,approved:bool,text:String
    };
    "task_stop","End an exceptional assignment after verifying the original session has stopped.",true,true,TaskStop {
        task_id:String,dispatch_id:String,reason:Option<String>,verified_stop:Option<String>
    };
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ItemStatus {
    Active,
    Cancelled,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    Normal,
    Archived,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Transfer {
    Request,
    Accept,
    Takeover,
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
    if name == "task_update" {
        if let Some(letter) = args.get("reconcile_message_id") {
            if args.as_object().is_none_or(|obj| obj.len() != 3) {
                return Err(CliError::new(
                    "invalid_arguments",
                    "核对原信只需 task_id、version 和 reconcile_message_id",
                ));
            }
            super::service::require_letter_id(letter.as_str().unwrap_or_default())?;
        }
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

fn error(err: crate::error::AppError) -> CliError {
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
    payload: &[u8],
    name: &str,
    args: &Value,
) -> CliResult<Value> {
    validate(name, args, true)?;
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&(name, args))?));
    super::receipts::execute_task(
        super::receipts::Request {
            home,
            db,
            session,
            id,
        },
        payload,
        digest,
        args["task_id"].as_str(),
        || task_space::write(db, Some(session), name, args, id).map_err(error),
    )
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Scope {
    pub agent: bool,
    pub can_lead: bool,
    pub tasks: bool,
    pub documents: bool,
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
            documents: tasks.iter().any(|id| access.can_edit_documents(id)),
            manages: tasks.iter().any(|id| access.manages_task(id)),
        })
    }
    pub(crate) fn allows(self, name: &str) -> bool {
        if let Some(op) = operation(name) {
            if op.manager_only {
                return match name {
                    "task_create" | "task_projects" => self.can_lead,
                    "task_transfer" => self.agent || self.manages,
                    _ => self.manages,
                };
            }
            if name == "task_list" {
                return self.can_lead;
            }
            return if op.write { self.documents } else { self.tasks };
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
fn task_assign_cli_preserves_exclusions_per_assignment() {
    use super::arguments::{parse, Invocation};
    use serde_json::json;

    let assignments = json!([
        {"item_id":"a","project_id":"p","exclude_session_ids":["s1","s2"]},
        {"item_id":"b","project_id":"p"},
        {"item_id":"c","session_id":"s1"}
    ]);
    let input = json!({"assignments":assignments}).to_string();
    let args = ["task", "assign", "t", "--input", &input].map(String::from);
    let Invocation::Request { command, .. } = parse(&args).unwrap() else {
        panic!("expected a task assignment request")
    };
    assert_eq!(command["command"]["name"], "task_assign");
    assert_eq!(command["command"]["args"]["assignments"], assignments);
}
