//! Resolve on-demand tools against the verified host catalog, never raw CLI commands.
use super::tools::{self, Spec};
use crate::{
    cli::{service::Command, CliError, CliResult},
    external_session::TOOL_REVISION,
};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    /// Omit for a compact list. Supply an exact name for its argument schema.
    name: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Invocation {
    /// Exact target returned by workspace_tools.
    name: String,
    /// Target arguments only. Put a write's request_id outside this object.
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
                connector_revision: TOOL_REVISION,
                operation,
            },
        }
    }
    vec![
        Spec::new("workspace_tools","List on-demand tools, or pass name for its schema and read/write route. Includes schedules, team management, session control and collaboration.",false,false, |p:Lookup| wrap(Operation::Discover(p))),
        Spec::new("workspace_read","Run a read-only operation from workspace_tools.",false,true, |p:Invocation| wrap(Operation::Read(p))),
        Spec::new("workspace_write","Run an authorized change from workspace_tools. Keep request_id outside arguments.",true,true, |p:Invocation| wrap(Operation::Write(p))),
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
    pub(crate) fn resolve(self, request_id: Option<&str>) -> CliResult<Resolution> {
        if self.connector_revision != TOOL_REVISION {
            return Err(CliError::new(
                "connector_version_mismatch",
                "连接器版本与 NoEnding 不一致，请重启运行工具。",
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
                .ok_or_else(|| CliError::new("tool_unavailable", "当前后台未提供此工作区工具"))?;
            if !tools::on_demand(spec) {
                return Err(CliError::new("direct_tool_required", "此工具请直接调用"));
            }
            Ok(spec)
        };
        let mut call = match self.operation {
            Operation::Discover(lookup) => {
                let mut data = json!({"api_revision":TOOL_REVISION,"connector_revision":self.connector_revision});
                if let Some(name) = lookup.name {
                    data["tool"] = descriptor(find(&name)?, true);
                } else {
                    data["tools"] = Value::Array(
                        catalog()
                            .iter()
                            .filter(|s| tools::on_demand(s))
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
        let (command, _) = spec.command(Value::Object(call.arguments))?;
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
        for operation in [
            json!({"kind":"discover"}),
            json!({"kind":"read","name":"team_show"}),
            json!({"kind":"write","name":"team_member"}),
        ] {
            let call: BridgeRequest = serde_json::from_value(
                json!({"connector_revision":TOOL_REVISION + 1, "operation":operation}),
            )
            .unwrap();
            let id = call.is_write().then_some("test");
            assert_eq!(
                call.resolve(id).err().unwrap().code,
                "connector_version_mismatch"
            );
        }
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
            let Resolution::Operation(decoded) = request.resolve(id.as_deref()).unwrap() else {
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

    #[test]
    fn on_demand_catalog_preserves_write_contracts() {
        let bridge = entries();
        let resolve = |name: &str, args| -> CliResult<Resolution> {
            let spec = bridge.iter().find(|s| s.tool.name == name).unwrap();
            let (command, id) = spec.command(args)?;
            // Exercise the same serialization boundary as the signed transport.
            let Command::Mcp { request } = serde_json::from_slice(&serde_json::to_vec(&command)?)?
            else {
                panic!()
            };
            request.resolve(id.as_deref())
        };
        let Resolution::Catalog(index) = resolve("workspace_tools", json!({})).unwrap() else {
            panic!()
        };
        let list = index["tools"].as_array().unwrap();
        assert_eq!(
            list.len(),
            catalog().iter().filter(|s| tools::on_demand(s)).count()
        );
        assert!(list.contains(&json!({"name":"object_archive","via":"workspace_write"})));
        let archive = json!({"name":"object_archive","arguments":{"kind":"task","id":"task-id","archived":true}});
        let Resolution::Operation(command) = resolve("workspace_write", archive).unwrap() else {
            panic!()
        };
        assert!(matches!(command, Command::Archive { archived: true, .. }));
        assert!(command.available_to_external_session());
        assert!(list.contains(&json!({"name":"agent_rename","via":"workspace_write"})));
        assert!(matches!(
            resolve(
                "workspace_write",
                json!({"name":"agent_rename","arguments":{
                    "id":crate::storage::new_id(),"name":"复核员","revision":"card-rev"
                }})
            )
            .unwrap(),
            Resolution::Operation(Command::AgentRename(_))
        ));
        assert!(list.contains(&json!({"name":"schedule_list","via":"workspace_read"})));
        assert!(list.contains(&json!({"name":"team_member","via":"workspace_write"})));
        let args = json!({"name":"team_member","arguments":{"action":"add","agent_id":crate::storage::new_id(),"revision":"team-rev"}});
        assert!(matches!(
            resolve("workspace_write", args.clone()).unwrap(),
            Resolution::Operation(Command::TeamAddMember(_))
        ));
        assert!(matches!(
            resolve("workspace_read", json!({"name":"schedule_list"})).unwrap(),
            Resolution::Operation(Command::SessionControl { .. })
        ));
        for (via, call) in [
            ("workspace_read", args.clone()),
            ("workspace_write", json!({"name":"schedule_list"})),
            (
                "workspace_write",
                json!({"name":"team_member","arguments":{"request_id":"override"}}),
            ),
            (
                "workspace_read",
                json!({"name":"schedule_list","arguments":{"session_id":"other"}}),
            ),
            (
                "workspace_read",
                json!({"name":"schedule_list","direct":[]}),
            ),
            (
                "workspace_write",
                json!({"name":"team_member","request_id":"bad id"}),
            ),
        ] {
            assert_eq!(resolve(via, call).err().unwrap().code, "invalid_arguments");
        }
        assert_eq!(
            resolve("workspace_write", json!({"name":"sync"}))
                .err()
                .unwrap()
                .code,
            "tool_unavailable"
        );
        assert_eq!(
            resolve("workspace_tools", json!({"name":"team_show"}))
                .err()
                .unwrap()
                .code,
            "direct_tool_required"
        );
    }
}
