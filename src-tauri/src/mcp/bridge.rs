//! Resolve on-demand tools against the verified host catalog, never raw CLI commands.
use super::tools::{self, Spec};
use crate::cli::task_space::Scope;
use crate::{
    cli::{service::Command, CliError, CliResult},
    external_session::{supports_protocol, CONNECTOR_PROTOCOL},
};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    /// Operation name for schema and via. Omit guide.
    name: Option<String>,
    /// 指南页名。与 name 二选一。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    guide: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Invocation {
    /// Exact target returned by workspace_tools.
    name: String,
    /// Operation arguments only. Keep request_id outside.
    #[serde(default)]
    arguments: Map<String, Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BridgeRequest {
    connector_revision: u32,
    operation: Operation,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Discover(Lookup),
    Read(Invocation),
    Write(Invocation),
}

pub(super) fn entries() -> Vec<Spec> {
    fn wrap(operation: Operation) -> Command {
        Command::Mcp {
            request: BridgeRequest {
                connector_revision: CONNECTOR_PROTOCOL,
                operation,
            },
        }
    }
    vec![
        Spec::new(
            "workspace_tools",
            r#"传 {} 查权限内操作，协作用 {"guide":"tasks"}，想法用 {"guide":"ideas"}，其他指南见 index。"#,
            false,
            false,
            |p: Lookup| wrap(Operation::Discover(p)),
        ),
        Spec::new(
            "workspace_read",
            "Run a workspace query.",
            false,
            true,
            |p: Invocation| wrap(Operation::Read(p)),
        ),
        Spec::new(
            "workspace_write",
            "Apply an authorized workspace change.",
            true,
            true,
            |p: Invocation| wrap(Operation::Write(p)),
        ),
    ]
}

pub(crate) enum Resolution {
    Catalog(Value),
    Operation(Command),
}

fn catalog() -> &'static [Spec] {
    static CATALOG: OnceLock<Vec<Spec>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        tools::catalog()
            .into_iter()
            .filter(tools::workspace_tool)
            .collect()
    })
}

fn descriptor(spec: &Spec, detail: bool) -> Value {
    let mut value = json!({
        "name":spec.tool.name,
        "via":if spec.write { "workspace_write" } else { "workspace_read" },
    });
    if detail {
        let mut schema = (*spec.tool.input_schema).clone();
        if let Some(Value::Object(fields)) = schema.get_mut("properties") {
            fields.remove("request_id");
        }
        value["description"] = json!(spec.tool.description);
        value["arguments_schema"] = Value::Object(schema);
    }
    value
}

impl BridgeRequest {
    pub(crate) fn is_write(&self) -> bool {
        matches!(self.operation, Operation::Write(_))
    }

    /// Called only after the desktop or terminal has verified this request.
    pub(crate) fn resolve(
        self,
        request_id: Option<&str>,
        access: &crate::cli::access::Access,
    ) -> CliResult<Resolution> {
        self.resolve_scoped(request_id, Scope::verified(access)?)
    }

    fn resolve_scoped(self, request_id: Option<&str>, scope: Scope) -> CliResult<Resolution> {
        if !supports_protocol(self.connector_revision) {
            return Err(CliError::new(
                "connector_version_mismatch",
                "当前连接协议不兼容，请重新加载 NoEnding 连接器。",
            ));
        }
        let write = self.is_write();
        if write != request_id.is_some() {
            return Err(CliError::new("invalid_arguments", "仅写入操作需要请求编号"));
        }
        let find = |name: &str| {
            let spec = catalog()
                .iter()
                .find(|s| s.tool.name == name)
                .ok_or_else(|| {
                    CliError::new(
                        "tool_unavailable",
                        "操作已移除或不存在，请用 workspace_tools 查看可用操作。",
                    )
                })?;
            if !scope.allows(name) {
                if name == "task_assign" && scope.can_lead {
                    return Err(CliError::new(
                        "permission_denied",
                        "只有任务负责人可以派工。新需求查重后用 task_create 建任务和事项，再查询 task_assign。已有任务请先核对负责人。",
                    ));
                }
                return Err(crate::cli::access::denied());
            }
            // Receiving and replying may also use the same
            // verified write envelope. Never list these direct tools twice.
            if !tools::on_demand(spec)
                && !(write && matches!(name, "mailbox_reply" | "mailbox_receive"))
            {
                return Err(CliError::new("direct_tool_required", "此工具请直接调用"));
            }
            Ok(spec)
        };
        let mut call = match self.operation {
            Operation::Discover(lookup) => {
                let mut data = json!({"connector_revision":self.connector_revision});
                if let Some(page) = lookup.guide {
                    if lookup.name.is_some() {
                        return Err(CliError::new(
                            "invalid_arguments",
                            "name 和 guide 只能指定一项",
                        ));
                    }
                    return crate::packages::official::guide(&page).map(Resolution::Catalog);
                }
                if let Some(name) = lookup.name {
                    data["tool"] = descriptor(find(&name)?, true);
                } else {
                    data["tools"] = Value::Array(
                        catalog()
                            .iter()
                            .filter(|s| tools::on_demand(s) && scope.allows(s.tool.name.as_ref()))
                            .map(|s| descriptor(s, false))
                            .collect(),
                    );
                }
                return Ok(Resolution::Catalog(data));
            }
            Operation::Read(call) | Operation::Write(call) => call,
        };
        let spec = find(&call.name)?;
        if spec.write != write {
            return Err(CliError::new(
                "invalid_arguments",
                "读写入口不匹配，请按 workspace_tools 返回的 via 调用",
            ));
        }
        if call.arguments.contains_key("request_id") {
            return Err(CliError::new(
                "invalid_arguments",
                "请求编号只能放在写入操作的最外层",
            ));
        }
        if let Some(id) = request_id {
            call.arguments.insert("request_id".into(), json!(id));
        }
        let (command, _) = spec
            .command(Value::Object(call.arguments))
            .map_err(|mut e| {
                if e.code == "invalid_arguments" {
                    e.message.push_str(&format!(
                        " 请用 workspace_tools 查询 {} 的当前参数。",
                        spec.tool.name
                    ));
                }
                e
            })?;
        if command.is_write() != write {
            return Err(crate::cli::access::denied());
        }
        Ok(Resolution::Operation(command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatched_connectors_cannot_discover_read_or_write() {
        for revision in [0, CONNECTOR_PROTOCOL + 1, 17] {
            for operation in [
                json!({"kind":"discover"}),
                json!({"kind":"read","name":"team_show"}),
                json!({"kind":"write","name":"team_member"}),
            ] {
                let call: BridgeRequest = serde_json::from_value(
                    json!({"connector_revision":revision, "operation":operation}),
                )
                .unwrap();
                let id = call.is_write().then_some("test");
                assert_eq!(
                    call.resolve_scoped(id, Scope::default())
                        .err()
                        .unwrap()
                        .code,
                    "connector_version_mismatch"
                );
            }
        }
    }

    #[test]
    fn old_envelope_discovers_and_invokes_live_catalog_with_current_permissions() {
        let request = |op: Value, scope: Scope| {
            let call: BridgeRequest =
                serde_json::from_value(json!({"connector_revision":1,"operation":op})).unwrap();
            let id = call.is_write().then_some("same-request");
            call.resolve_scoped(id, scope)
        };
        let manager = Scope {
            agent: true,
            can_lead: true,
            manages: true,
            tasks: true,
        };
        let Resolution::Catalog(schema) =
            request(json!({"kind":"discover","name":"task_assign"}), manager).unwrap()
        else {
            panic!()
        };
        assert!(schema.get("api_revision").is_none());
        assert_eq!(schema["connector_revision"], 1);
        assert_eq!(schema["tool"]["via"], "workspace_write");
        let args_schema = &schema["tool"]["arguments_schema"];
        let item = &args_schema["properties"]["assignments"]["items"];
        let assignment = item["$ref"].as_str().map_or(item, |reference| {
            args_schema
                .pointer(reference.strip_prefix('#').unwrap())
                .unwrap()
        });
        assert_eq!(assignment["required"], json!(["item_id", "instruction"]));
        assert!(assignment["properties"]
            .get("exclude_session_ids")
            .is_none());
        assert!(assignment["properties"]["independent_review"].is_object());

        let op = json!({"kind":"write","name":"task_assign","arguments":{"task_id":"t","assignments":[
            {"instruction":"check","item_id":"i","session_id":"s"},
            {"instruction":"check","item_id":"j","project_id":"p","tool":"codex","independent_review":true}
        ]}});
        assert!(matches!(
            request(op.clone(), manager).unwrap(),
            Resolution::Operation(Command::TaskSpaceWrite { args, .. }) if args == op["arguments"]
        ));
        assert_eq!(
            request(op.clone(), Scope::default()).err().unwrap().code,
            "permission_denied"
        );
        for (key, invalid) in [
            ("exclude_session_ids", json!(["s"])),
            ("independent_review", json!("true")),
        ] {
            let mut invalid_op = op.clone();
            invalid_op["arguments"]["assignments"][1][key] = invalid;
            assert_eq!(
                request(invalid_op, manager).err().unwrap().code,
                "invalid_arguments"
            );
        }
        assert!(matches!(
            request(json!({"kind":"read","name":"task_list"}), manager).unwrap(),
            Resolution::Operation(Command::TaskSpaceRead { .. })
        ));
        assert_eq!(
            request(json!({"kind":"read","name":"team_show"}), manager)
                .err()
                .unwrap()
                .code,
            "tool_unavailable"
        );
        let e = request(
            json!({"kind":"write","name":"task_assign","arguments":{"old":true}}),
            manager,
        )
        .err()
        .unwrap();
        assert_eq!(e.code, "invalid_arguments");
        assert!(e.message.contains("workspace_tools"));
    }

    #[test]
    fn schedule_tools_have_the_same_scope_and_write_contract_on_demand() {
        use crate::session_control::ControlCommand;
        let current = tools::catalog();
        let bridge = entries();
        let def = json!({"name":"检查","description":"回顾进展","frequency":{"kind":"daily","time":"08:00"}});
        for (name, args, write) in [
            ("schedule_list", json!({}), false),
            ("schedule_get", json!({"id":"x"}), false),
            ("schedule_create", def.clone(), true),
            (
                "schedule_update",
                json!({"id":"x","revision":"rev","definition":def}),
                true,
            ),
            (
                "schedule_control",
                json!({"id":"x","revision":"rev","action":"trigger"}),
                true,
            ),
        ] {
            let spec = current.iter().find(|s| s.tool.name == name).unwrap();
            let (expected, direct_id) = spec.command(args.clone()).unwrap();
            assert_eq!(direct_id.is_some(), write);
            let mut forged = args.clone();
            forged["session"] = json!("foreign");
            assert!(spec.command(forged).is_err());
            let via = if write {
                "workspace_write"
            } else {
                "workspace_read"
            };
            let proxy = bridge.iter().find(|s| s.tool.name == via).unwrap();
            let (call, id) = proxy
                .command(json!({"name":name,"arguments":args}))
                .unwrap();
            let Command::Mcp { request } = call else {
                panic!()
            };
            let Resolution::Operation(decoded) = request
                .resolve_scoped(id.as_deref(), Scope::default())
                .unwrap()
            else {
                panic!()
            };
            let wire = serde_json::to_value(decoded).unwrap();
            assert_eq!(wire, serde_json::to_value(expected).unwrap());
            assert!(matches!(
                serde_json::from_value::<Command>(wire).unwrap(),
                Command::SessionControl {
                    command: ControlCommand::Schedule {
                        verified_session: None,
                        ..
                    }
                }
            ));
        }
    }

    fn resolve(name: &str, args: Value, scope: Scope) -> CliResult<Resolution> {
        let specs = entries();
        let (cmd, id) = specs
            .iter()
            .find(|s| s.tool.name == name)
            .unwrap()
            .command(args)?;
        let Command::Mcp { request } = serde_json::from_slice(&serde_json::to_vec(&cmd)?)? else {
            panic!()
        };
        request.resolve_scoped(id.as_deref(), scope)
    }

    #[test]
    fn mailbox_receive_accepts_only_empty_arguments_and_an_outer_write_id() {
        let scope = Scope::default();
        let direct = catalog()
            .iter()
            .find(|s| s.tool.name == "mailbox_receive")
            .unwrap();
        assert!(direct.command(json!({})).is_err());
        assert!(direct
            .command(json!({"request_id":"batch","session":"other"}))
            .is_err());
        let (command, id) = direct.command(json!({"request_id":"batch"})).unwrap();
        assert!(matches!(command, Command::MailboxReceive {}));
        assert_eq!(id.as_deref(), Some("batch"));
        let pull = json!({"name":"mailbox_receive","arguments":{}});
        assert_eq!(
            resolve("workspace_read", pull.clone(), scope)
                .err()
                .unwrap()
                .code,
            "direct_tool_required"
        );
        assert_eq!(
            resolve("workspace_write", pull, scope).err().unwrap().code,
            "invalid_arguments"
        );
        let write = |args| {
            resolve(
                "workspace_write",
                json!({
                    "name":"mailbox_receive","arguments":args,"request_id":"pull-1"
                }),
                scope,
            )
        };
        for invalid in [
            json!({"session":"other"}),
            json!({"limit":1}),
            json!({"request_id":"nested"}),
        ] {
            assert_eq!(write(invalid).err().unwrap().code, "invalid_arguments");
        }
        let Resolution::Operation(command) = write(json!({})).unwrap() else {
            panic!()
        };
        assert!(matches!(command, Command::MailboxReceive {}));
        assert!(command.is_write() && command.available_to_external_session());
    }

    #[test]
    fn scope_filters_catalog_schema_and_invocation_on_each_call() {
        let ordinary = Scope {
            can_lead: true,
            tasks: true,
            ..Default::default()
        };
        let manager = Scope {
            agent: true,
            manages: true,
            ..ordinary
        };
        for scope in [
            Scope::default(),
            ordinary,
            Scope {
                manages: true,
                ..ordinary
            },
            manager,
        ] {
            let Resolution::Catalog(index) = resolve("workspace_tools", json!({}), scope).unwrap()
            else {
                panic!()
            };
            for (name, allowed) in [
                ("task_get", scope.tasks),
                ("task_create", scope.can_lead),
                ("task_assign", scope.manages),
                ("task_append", scope.manages),
                ("task_transfer", scope.manages),
                ("session_start", scope.agent || scope.manages),
                ("agent_list", true),
                ("session_messages", true),
            ] {
                assert_eq!(
                    index["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["name"] == name),
                    allowed,
                    "{name}"
                );
                assert_eq!(
                    resolve("workspace_tools", json!({"name":name}), scope).is_ok(),
                    allowed,
                    "{name}"
                );
            }
        }
        let err = resolve("workspace_tools", json!({"name":"task_assign"}), ordinary)
            .err()
            .unwrap();
        assert_eq!(err.code, "permission_denied");
        assert!(err.message.contains("task_create"));
        let request = json!({"name":"task_assign","arguments":{"task_id":"t","assignments":[{"instruction":"check","item_id":"i","session_id":"s"}]},"request_id":"issue"});
        assert_eq!(
            resolve("workspace_write", request.clone(), ordinary)
                .err()
                .unwrap()
                .code,
            "permission_denied"
        );
        assert!(matches!(
            resolve("workspace_write", request.clone(), manager).unwrap(),
            Resolution::Operation(Command::TaskSpaceWrite { .. })
        ));
        let mut forged = request.clone();
        forged["arguments"]["sender_session_id"] = json!("other");
        assert_eq!(
            resolve("workspace_write", forged, manager)
                .err()
                .unwrap()
                .code,
            "invalid_arguments"
        );
        assert_eq!(
            resolve("workspace_tools", json!({"name":"unknown_tool"}), manager)
                .err()
                .unwrap()
                .code,
            "tool_unavailable"
        );
        let mut nested = request;
        nested["arguments"]["request_id"] = json!("override");
        assert_eq!(
            resolve("workspace_write", nested, manager)
                .err()
                .unwrap()
                .code,
            "invalid_arguments"
        );
        assert_eq!(
            resolve("workspace_write", json!({"name":"task_get"}), manager)
                .err()
                .unwrap()
                .code,
            "invalid_arguments"
        );
        assert_eq!(
            resolve("workspace_read", json!({"name":"mailbox_list"}), manager)
                .err()
                .unwrap()
                .code,
            "direct_tool_required"
        );
    }
}
