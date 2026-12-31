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
    ($( $name:literal, $description:literal, $write:literal, $manager:literal, $args:ident { $($(#[$attr:meta])* $field:ident:$ty:ty),* $(,)? } );* $(;)?) => {
        $(
            #[derive(Deserialize,JsonSchema)]
            #[serde(deny_unknown_fields)]
            #[allow(dead_code)]
            struct $args { $($(#[$attr])* $field:$ty),* }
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
    /// 自动派工用已关联的项目，与 session_id 二选一。
    project_id: Option<String>,
    /// 仅自动派工可用。指定后不换工具。
    tool: Option<String>,
    /// 开发后独立复核才设 true，仅限项目派工。
    independent_review: Option<bool>,
    /// 并行修改需隔离时设 true，从已提交版本建工作树。
    isolated: Option<bool>,
    /// 指定会话，不传 tool 或 independent_review。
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
    "task_report","执行方报告本轮工作。送验后本轮锁定。",true,false,TaskReport {
        dispatch_id:String,
        /// progress 覆盖临时进度，help 向负责人求助，submit 送验。
        action:ReportAction,
        /// 进度限单行 500 字。求助写疑问和待决事项，送验写结果、验证和未验项，各限 64 KiB。
        message:String
    };
    "task_list","默认查本项目，接续用 leading 或 assigned。",false,false,TaskList {
        /// all 跨项目。leading 查本人负责的未收尾任务，assigned 查已接单未送验轮次，后两者只配 after、limit。
        scope:Option<TaskListScope>, project_id:Option<String>,
        /// 本人负责，未指定项目时跨项目。查重时省略。
        mine:Option<bool>,
        /// 含历史交付和清理异常。仅查可确认的变化时限定本人、active、normal。
        pending_changes:Option<bool>, status:Option<String>, visibility:Option<Visibility>,
        dispatch_id:Option<String>, after:Option<u64>, limit:Option<u32>
    };
    "task_projects","列出在线个人工作区和项目，按 matching_project_ids 核对关联。",false,false,TaskProjects {};
    "task_targets","查指定派工候选，无需关联项目。",false,true,TaskTargets {
        task_id:String,
        /// 与 workspace_id 互斥。两者都省略时查本机。
        project_id:Option<String>, workspace_id:Option<String>, after:Option<u64>, limit:Option<u32>
    };
    "task_get","查任务详情或回看本人本轮已读工作信，不接单、不标读。",false,false,TaskGet {
        /// 与 dispatch_id 二选一。活动用 before、limit 翻页。
        task_id:Option<String>, before:Option<i64>, limit:Option<u32>,
        /// 负责人查最新反馈，执行方查指令与追加，后者可用 after 续页。
        dispatch_id:Option<String>, after:Option<u64>
    };
    "task_create","独立目标查重后创建并负责，修改已有成果优先重开。",true,false,TaskCreate {
        title:String, description:String,
        /// 默认关联当前项目。显式指定时须含本地项目。
        project_ids:Option<Vec<String>>,
        #[schemars(length(max = 100))]
        items:Option<Vec<CreateItem>>,
        /// 单个本地 Git 项目用 true，其他配置见 planning。
        development:Option<crate::workspace::task_development::Development>
    };
    "task_update","负责人按 version 更新。重开传 status=active，交付用 task_close。",true,true,TaskUpdate {
        task_id:String, version:i64,
        /// 改标题、描述或关联项目会使在途轮次失效。
        title:Option<String>, description:Option<String>, project_ids:Option<Vec<String>>,
        priority:Option<String>, status:Option<String>, visibility:Option<String>, due_at:Option<String>, text:Option<String>,
        /// 仅进行中任务。填已核对的 activity_cursor，只与 task_id、version 同传。
        reviewed_through:Option<i64>, development:Option<crate::workspace::task_development::Development>
    };
    "task_transfer","移交给另一有效本地会话。",true,true,TaskTransfer {
        task_id:String, version:i64, lead_session_id:String,
        /// 写进展和待办，会保存在共享活动中。
        text:String
    };
    "task_close","整体验收后交付。自动提交托管任务目录的暂存成果，不推送。",true,true,TaskClose {
        task_id:String, version:i64,
        /// 写结果和未验项。
        conclusion:String
    };
    "item_create","添加事项标题，执行要求留到派工时写。",true,true,ItemCreate {
        task_id:String,title:String
    };
    "item_update","改名或改状态前先处理未决派工。",true,true,ItemUpdate {
        task_id:String,item_id:String,revision:i64,title:Option<String>,
        /// active 开始或重开，completed 自办完成，cancelled 取消。
        status:Option<ItemStatus>
    };
    "task_assign","负责人按项目自动派工或指定会话。逐项核对结果。",true,true,TaskAssign {
        task_id:String,
        /// 每个事项只能出现一次。
        #[schemars(length(min = 1, max = 100))]
        assignments:Vec<Assignment>,version:Option<i64>
    };
    "task_append","答复求助或向已接单、未送验的轮次追加要求。",true,true,TaskAppend {
        task_id:Option<String>,dispatch_id:Option<String>,
        /// 答复填求助信 ID，不传 task_id、dispatch_id。主动追加改传后两项。
        reply_to:Option<String>,instruction:String
    };
    "task_review","验收或打回。通过时本机隔离事项自动提交暂存成果，有托管任务分支才自动合入。",true,true,TaskReview {
        task_id:String,item_id:String,
        /// 本轮送验信 ID。
        reply_id:String,approved:bool,
        /// 通过时省略。打回须写差距和补做要求，原样发给原会话。
        text:Option<String>,
        /// 仅获准合入其他原目标时设 true，同传 head、target_head。
        merge:Option<bool>,head:Option<String>,target_head:Option<String>
    };
    "task_merge","负责人获准后本地合并已交付任务，不推送。",true,true,TaskMerge {
        task_id:String,version:i64,project_id:Option<String>,
        /// 核对共享任务后，传 development 中最新的双方提交号。
        head:String,target_head:String
    };
    "task_stop","撤销本轮派工，不会终止执行进程。",true,true,TaskStop {
        task_id:String,dispatch_id:String,
        /// 已收到反馈时须填写原因。
        reason:Option<String>,
        /// 尝试过投递时必填，写明原执行已停止的依据。
        verified_stop:Option<String>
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
