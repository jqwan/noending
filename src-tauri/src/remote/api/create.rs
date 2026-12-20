//! Launch only an ordinary project at a server-selected registered root.
//! The dispatch layer checks the same explicit device permission as PTY input.
use super::*;
use crate::domain::AgentTool;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    request_id: String,
    agent: AgentTool,
    #[serde(default)]
    prompt: String,
}

fn project_directory(db: &Db, home: &NoEndingHome, id: &str) -> CliResult<String> {
    visible_project(db, id)?;
    if crate::storage::agent_profiles::path_for_project(&db.read(), id)
        .map_err(|_| rejected())?
        .is_some()
    {
        return Err(rejected());
    }
    // list_workspace_paths_for_project sorts the main checkout first.
    for row in db
        .list_workspace_paths_for_project(id)
        .map_err(|_| rejected())?
    {
        let cwd = Path::new(&row.canonical_path);
        if crate::platform::paths::app_chat_bucket_of(&row.canonical_path).is_some()
            || !cwd.is_dir()
            || !crate::workspace::files::remote_root_allowed(home, &row.canonical_path)
        {
            continue;
        }
        // A registered checkout replaced by a symlink must not launch elsewhere.
        let Ok(physical) = cwd.canonicalize() else {
            continue;
        };
        if physical
            .to_str()
            .and_then(crate::workspace::path_identity_of)
            .as_deref()
            == Some(&row.id)
        {
            return Ok(row.canonical_path);
        }
    }
    Err(err(
        "operation_rejected",
        "项目没有可用的工作目录，请在所属电脑检查。",
    ))
}

fn available(db: &Db, agent: AgentTool) -> CliResult<bool> {
    Ok(crate::adapters::adapter_for(agent).has_terminal_cli()
        && crate::agent_runtime::store::launch_enabled(db, agent).map_err(|_| rejected())?
        && db
            .get_installation(agent)
            .map_err(|_| rejected())?
            .is_some_and(|install| Path::new(&install.executable_path).is_file()))
}

pub(super) fn tools(_app: &AppHandle, db: &Db, home: &NoEndingHome, id: &str) -> CliResult<Value> {
    project_directory(db, home, id)?;
    let mut tools = Vec::new();
    for &agent in AgentTool::all() {
        if available(db, agent)? {
            tools.push(agent);
        }
    }
    Ok(json!(tools))
}

fn parse(body: &[u8]) -> CliResult<Launch> {
    let req: Launch = decode(body)?;
    if req.prompt.len() > 16_384
        || req.prompt.contains('\0')
        || req.prompt.trim_start().starts_with('-')
    {
        return Err(err(
            "invalid_arguments",
            "首条消息不能以短横线开头或超过 16 KiB。",
        ));
    }
    Ok(req)
}

pub(super) fn launch(
    app: &AppHandle,
    db: &Db,
    home: &NoEndingHome,
    device: &str,
    id: &str,
    body: &[u8],
) -> CliResult<Value> {
    let req = parse(body)?;
    write_once(
        home,
        device,
        &req.request_id,
        &json!(["launch", id, req.agent, req.prompt]),
        || {
            let cwd = project_directory(db, home, id)?;
            if !available(db, req.agent)? {
                return Err(rejected());
            }
            let launcher = crate::launcher::SessionLauncher;
            let workspace = commands::launch_workspace(app);
            let mut prepared = launcher
                .prepare_new_in(db, req.agent, Some(&cwd), &workspace)
                .map_err(|_| rejected())?;
            prepared.embedded = true;
            prepared.initial_message = (!req.prompt.trim().is_empty()).then_some(req.prompt);
            if prepared.cwd.as_deref() != Some(&project_directory(db, home, id)?) {
                return Err(rejected());
            }
            let registry = app.state::<TerminalRegistry>();
            let spawn = crate::launcher::EmbeddedSpawn {
                registry: &registry,
                user_initiated: true,
                reconnect: None,
                spawn: crate::terminal::spawn_embedded,
            };
            // Use the regular embedded launcher, including its isolation and
            // directory trust decisions. Never prompt for remote trust overrides.
            let result = launcher
                .launch_prepared_in(db, &prepared, &workspace, Some(&spawn))
                .map_err(|e| match e {
                    crate::error::AppError::AgentLaunchUncertain(_) => {
                        err("delivery_uncertain", "终端可能已启动，请先核对会话列表。")
                    }
                    crate::error::AppError::DirectoryConfirmationRequired => {
                        err("operation_rejected", "请先在所属电脑确认工作目录。")
                    }
                    _ => rejected(),
                })?;
            let terminal_id = result.terminal_id.ok_or_else(rejected)?;
            Ok(json!({ "terminal_id": terminal_id }))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_does_not_accept_overrides_or_tool_options() {
        let mut value = json!({"request_id": "id", "agent":"codex", "prompt":"你好"});
        let decode = |v: &Value| parse(&serde_json::to_vec(v).unwrap());
        assert!(decode(&value).is_ok());
        for key in ["cwd", "runtime", "args", "command"] {
            value[key] = json!("unexpected");
            assert!(decode(&value).is_err());
            value.as_object_mut().unwrap().remove(key);
        }
        value["prompt"] = json!(" --help");
        assert!(decode(&value).is_err());
        value["prompt"] = json!("");
        value["agent"] = json!("sh");
        assert!(decode(&value).is_err());
    }
    #[test]
    fn launch_directory_must_be_current_visible_and_outside_storage() {
        let tmp = tempfile::tempdir().unwrap();
        // Windows canonicalize() returns a verbatim path. Register the same
        // normalized spelling used by workspace discovery and path_identity_of.
        let physical = tmp.path().canonicalize().unwrap();
        let base = crate::workspace::normalize_path(physical.to_str().unwrap()).unwrap();
        let base = Path::new(&base);
        let home = NoEndingHome::new(base.join("store").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let now = crate::storage::now();
        let project = crate::domain::Project {
            id: "p".into(),
            name: "p".into(),
            git_id: None,
            name_customized: false,
            visibility: "normal".into(),
            created_at: now.clone(),
            updated_at: now,
        };
        db.upsert_project(&project).unwrap();
        let register = |p: &Path| {
            db.tx(|tx| {
                crate::storage::workspace::insert_workspace_path_conn(tx, p.to_str().unwrap(), "p")
            })
            .unwrap()
        };
        register(&home.root);
        assert!(project_directory(&db, &home, "p").is_err());
        let work = base.join("work");
        std::fs::create_dir(&work).unwrap();
        register(&work);
        assert_eq!(
            Path::new(&project_directory(&db, &home, "p").unwrap()),
            work
        );
        db.write()
            .execute("UPDATE projects SET visibility='archived' WHERE id='p'", [])
            .unwrap();
        assert!(project_directory(&db, &home, "p").is_err());
    }
}
