//! A loaded MCP client has a fixed tools/list. Only the verified host can
//! interpret a newer tool name. Never deserialize user input as a CLI command.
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

// This is the stable wire contract. The compiled catalog is supplied by the
// connector, never by the model. It can only *remove* eligible tools.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BridgeRequest {
    connector_revision: u32,
    direct: Vec<String>,
    operation: Operation,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Discover(Lookup),
    Read(Invocation),
    Write(Invocation),
}

pub(super) fn entries(loaded: &[Spec]) -> Vec<Spec> {
    let direct: Vec<String> = loaded.iter().map(|s| s.tool.name.to_string()).collect();
    let wrap = move |operation| Command::Mcp {
        request: BridgeRequest {
            connector_revision: TOOL_REVISION,
            direct: direct.clone(),
            operation,
        },
    };
    let discover = wrap.clone();
    let read = wrap.clone();
    vec![
        Spec::new("workspace_tools",
            "Discover new NoEnding tools missing from this connector after a desktop upgrade. Omit name for a list, then pass name for the schema and which tool to call. Uses the current verified session. Discovery grants no permissions.",
            false, false, move |p: Lookup| discover(Operation::Discover(p))),
        Spec::new("workspace_read",
            "Call a read-only tool returned by workspace_tools with its exact name and arguments. Use the dedicated tool for existing operations.",
            false, true, move |p: Invocation| read(Operation::Read(p))),
        Spec::new("workspace_write",
            "Perform an authorized change returned by workspace_tools. Inspect the named tool's schema first. Use the dedicated tool for existing operations. Retry with the same top-level request_id and identical arguments.",
            true, true, move |p: Invocation| wrap(Operation::Write(p))),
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
        let write = self.is_write();
        if write != request_id.is_some() {
            return Err(CliError::new("invalid_arguments", "仅写入操作需要请求编号"));
        }
        let known = |name: &str| {
            // Before v16 these direct schemas required a redundant session ID.
            let old_mailbox = self.connector_revision < 16
                && matches!(name, "mailbox_list" | "mailbox_read" | "mailbox_mark");
            !old_mailbox && self.direct.iter().any(|n| n == name)
        };
        let find = |name: &str| {
            if known(name) {
                return Err(CliError::new(
                    "direct_tool_required",
                    "当前连接器已提供此工具，请直接调用",
                ));
            }
            catalog()
                .iter()
                .find(|s| s.tool.name == name)
                .ok_or_else(|| CliError::new("tool_unavailable", "当前后台未提供此工作区工具"))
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
                            .filter(|s| !known(&s.tool.name))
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
    fn each_revision_12_catalog_discovers_its_missing_write() {
        for missing in ["agent_rename", "object_archive"] {
            let request = BridgeRequest {
                connector_revision: 12,
                direct: catalog()
                    .iter()
                    .map(|s| s.tool.name.to_string())
                    .filter(|name| name != missing)
                    .collect(),
                operation: Operation::Discover(Lookup { name: None }),
            };
            let Resolution::Catalog(index) = request.resolve(None).unwrap() else {
                panic!()
            };
            assert_eq!(index["connector_revision"], 12);
            assert!(index["api_revision"].as_u64().unwrap() > 12);
            let tools = index["tools"].as_array().unwrap();
            assert!(tools.contains(&json!({"name": missing, "via": "workspace_write"})));
            for (name, via) in [
                ("mailbox_list", "workspace_read"),
                ("mailbox_read", "workspace_read"),
                ("mailbox_mark", "workspace_write"),
            ] {
                assert!(tools.contains(&json!({"name":name,"via":via})));
            }
            assert_eq!(tools.len(), 4);
        }
    }

    #[test]
    fn only_legacy_mailbox_schemas_can_use_the_bridge_to_omit_the_session() {
        let list = |revision| {
            BridgeRequest {
                connector_revision: revision,
                direct: vec!["mailbox_list".into()],
                operation: Operation::Read(Invocation {
                    name: "mailbox_list".into(),
                    arguments: Map::new(),
                }),
            }
            .resolve(None)
        };
        assert!(
            matches!(list(15).unwrap(), Resolution::Operation(Command::MailboxList(p)) if p.session.is_none() && p.state == "unread")
        );
        assert_eq!(
            list(TOOL_REVISION).err().unwrap().code,
            "direct_tool_required"
        );
    }

    #[test]
    fn schedule_tools_have_the_same_scope_and_write_contract_on_older_connectors() {
        use crate::session_control::ControlCommand;
        let current = tools::catalog();
        let mut old = tools::catalog();
        old.retain(|s| !s.tool.name.starts_with("schedule_"));
        let bridge = entries(&old);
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
    fn frozen_catalog_discovers_only_new_public_tools_and_preserves_their_contracts() {
        let mut old = tools::catalog();
        old.retain(|s| {
            !matches!(
                s.tool.name.as_ref(),
                "team_add_member"
                    | "session_permissions"
                    | "object_archive"
                    | "agent_rename"
                    | "sync"
            )
        });
        let bridge = entries(&old);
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
        assert_eq!(list.len(), 4);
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
        assert!(list.contains(&json!({"name":"session_permissions","via":"workspace_read"})));
        assert!(list.contains(&json!({"name":"team_add_member","via":"workspace_write"})));
        let args = json!({"name":"team_add_member","arguments":{"agent_id":crate::storage::new_id(),"revision":"team-rev"}});
        assert!(matches!(
            resolve("workspace_write", args.clone()).unwrap(),
            Resolution::Operation(Command::TeamAddMember(_))
        ));
        assert!(matches!(
            resolve("workspace_read", json!({"name":"session_permissions"})).unwrap(),
            Resolution::Operation(Command::SessionPermissions(_))
        ));
        for (via, call) in [
            ("workspace_read", args.clone()),
            ("workspace_write", json!({"name":"session_permissions"})),
            (
                "workspace_write",
                json!({"name":"team_add_member","arguments":{"request_id":"override"}}),
            ),
            (
                "workspace_read",
                json!({"name":"session_permissions","arguments":{"session_id":"other"}}),
            ),
            (
                "workspace_read",
                json!({"name":"session_permissions","direct":[]}),
            ),
            (
                "workspace_write",
                json!({"name":"team_add_member","request_id":"bad id"}),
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
