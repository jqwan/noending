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
    /// 工作信原文。简述目标、必要约束和验收标准。
    instruction: String,
    project_id: Option<String>,
    tool: Option<String>,
    /// 开发后独立复核才设 true，仅限项目派工。
    independent_review: Option<bool>,
    /// 需要独立修改 Git 仓库时设 true。按事项创建临时工作树，保留会话原目录。
    isolated: Option<bool>,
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
    "task_report","执行方用本轮 dispatch_id。progress 一句进展，覆盖旧值。help 简述疑问或阻碍及需负责人决定的事。submit 简述结果、验证和未验项，按需附证据，送验锁定本轮。",true,false,TaskReport {dispatch_id:String,action:ReportAction,message:String};
    "task_list", "默认查本项目，scope=all 跨项目。scope=leading 查本人负责的进行中、暂停、待合并及异常任务，assigned 查本人接单未送验轮次，均只配 after、limit。",false,false,TaskList {
        scope:Option<TaskListScope>, project_id:Option<String>, mine:Option<bool>, pending_changes:Option<bool>, status:Option<String>, visibility:Option<Visibility>,
        dispatch_id:Option<String>, after:Option<u64>, limit:Option<u32>
    };
    "task_projects","列出在线个人工作区和项目，按 matching_project_ids 核对关联。",false,false,TaskProjects {};
    "task_targets","查指定派工的候选会话，无需关联项目。默认本机，可按 project_id 或 task_projects 的 workspace_id 筛选。用 after 翻页。",false,true,TaskTargets {task_id:String,project_id:Option<String>,workspace_id:Option<String>,after:Option<u64>,limit:Option<u32>};
    "task_get","用 task_id 查任务详情和进度（活动用 before、limit），或单传 dispatch_id 回看本人本轮已读工作信（续页用 after）。不接单、不标读。",false,false,TaskGet {
        task_id:Option<String>,before:Option<i64>,limit:Option<u32>,dispatch_id:Option<String>,after:Option<u64>
    };
    "task_create","仅为独立目标建任务并负责。修改已有成果优先重开。默认关联当前项目，至少一个本地项目。独立开发传 development:true，详见 planning。",true,false,TaskCreate {
        title:String,description:String,project_ids:Option<Vec<String>>,items:Option<Vec<CreateItem>>,development:Option<crate::workspace::task_development::Development>
    };
    "task_update","按 version 更新。重开传 status=active。标记已核对只传 reviewed_through，交付用 task_close。",true,true,TaskUpdate {
        task_id:String,version:i64,title:Option<String>,description:Option<String>,project_ids:Option<Vec<String>>,
        priority:Option<String>,
        status:Option<String>,visibility:Option<String>,due_at:Option<String>,text:Option<String>,reviewed_through:Option<i64>,development:Option<crate::workspace::task_development::Development>
    };
    "task_transfer","交给另一有效本地会话，简述进展和待办。",true,true,TaskTransfer {
        task_id:String,version:i64,lead_session_id:String,text:String
    };
    "task_close","整体验收后交付。托管任务分支自动提交已核对的暂存成果，不推送。",true,true,TaskClose {
        task_id:String,version:i64,conclusion:String
    };
    "item_create","添加事项标题，执行要求留到派工时写。",true,true,ItemCreate {
        task_id:String,title:String
    };
    "item_update","按 revision 改名或改状态。active 开始或重开，completed 自办完成，cancelled 取消。先处理未决派工。",true,true,ItemUpdate {
        task_id:String,item_id:String,revision:i64,title:Option<String>,status:Option<ItemStatus>
    };
    "task_assign","逐项选 project_id 自动派工或 session_id 指定会话。隔离开发用 isolated:true。支持批量，逐项核对结果。",true,true,TaskAssign {
        task_id:String,assignments:Vec<Assignment>,version:Option<i64>
    };
    "task_append","instruction 写答复或变化。答复只传求助信 id 作 reply_to，主动追加传 task_id 和 dispatch_id。",true,true,TaskAppend {
        task_id:Option<String>,dispatch_id:Option<String>,reply_to:Option<String>,instruction:String
    };
    "task_review","reply_id 填本轮送验信（feedback=review）ID。通过省略 text。本机隔离事项自动提交暂存成果并合入托管任务分支。打回只写差距与补做要求，原样发给原会话。",true,true,TaskReview {
        task_id:String,item_id:String,reply_id:String,approved:bool,text:Option<String>,merge:Option<bool>,head:Option<String>,target_head:Option<String>
    };
    "task_merge","负责人获准后合并本机已交付任务。核对共享任务和双方提交。自动定位或临时检出目标，不推送。",true,true,TaskMerge {
        task_id:String, version:i64, project_id:Option<String>,head:String,target_head:String
    };
    "task_stop","异常撤销前核实原执行已停止。尝试过投递须在 verified_stop 写明依据。",true,true,TaskStop {
        task_id:String,dispatch_id:String,reason:Option<String>,verified_stop:Option<String>
    };
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum TaskListScope {
    All,
    Leading,
    Assigned,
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
    if name == "task_get" {
        let task = args["task_id"].as_str();
        let dispatch = args["dispatch_id"].as_str();
        if task.is_some() == dispatch.is_some()
            || task.or(dispatch).is_some_and(|id| id.trim().is_empty())
            || task.is_some() && !args["after"].is_null()
            || dispatch.is_some() && (!args["before"].is_null() || !args["limit"].is_null())
        {
            return Err(CliError::new(
                "invalid_arguments",
                "传 task_id（可带 before、limit）或 dispatch_id（可带 after），不能混用",
            ));
        }
    }
    if name == "task_list"
        && matches!(args["scope"].as_str(), Some("assigned" | "leading"))
        && [
            "project_id",
            "mine",
            "pending_changes",
            "status",
            "visibility",
            "dispatch_id",
        ]
        .iter()
        .any(|k| !args[*k].is_null())
    {
        return Err(CliError::new(
            "invalid_arguments",
            "scope=assigned 或 leading 只支持 after 和 limit 翻页",
        ));
    }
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
    pub can_lead: bool,
    pub manages: bool,
}

impl Scope {
    pub(crate) fn verified(access: &super::access::Access) -> CliResult<Self> {
        access.require(access.active_session)?;
        Ok(Self {
            can_lead: access.can_lead(),
            manages: !access.managed.is_empty(),
        })
    }
    pub(crate) fn allows(self, name: &str) -> bool {
        // A remote worker can have an accepted dispatch but no local tasks.
        match operation(name) {
            Some(op) if op.manager_only => self.manages,
            Some(_) => self.can_lead,
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn task_list_scope_is_explicit_and_session_launch_is_not_a_task_privilege() {
        assert!(command("task_list", json!({"scope":"all","project_id":"p"})).is_ok());
        assert!(command("task_list", json!({"scope":"invalid"})).is_err());
        for scope in ["leading", "assigned"] {
            assert!(command("task_list", json!({"scope":scope,"limit":1,"after":0})).is_ok());
            for extra in [
                "project_id",
                "mine",
                "pending_changes",
                "dispatch_id",
                "status",
                "visibility",
            ] {
                let mut args = json!({"scope":scope});
                args[extra] = if matches!(extra, "mine" | "pending_changes") {
                    json!(true)
                } else {
                    json!("normal")
                };
                assert!(command("task_list", args).is_err(), "{scope} {extra}");
            }
        }
        let reader = Scope {
            can_lead: true,
            manages: false,
        };
        for tool in [
            "session_start",
            "session_resume",
            "session_start_status",
            "task_get",
            "task_create",
        ] {
            assert!(reader.allows(tool), "{tool}");
        }
        for tool in [
            "task_assign",
            "task_transfer",
            "task_append",
            "task_review",
            "task_merge",
        ] {
            assert!(!reader.allows(tool), "{tool}");
        }
    }
}
