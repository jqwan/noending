//! Workbench configuration only. Opening a tab never starts a process or grants trust.
use crate::{
    cli::{
        access::{self, Access},
        CliError, CliResult,
    },
    commands::AppState,
    storage::{new_id, Db},
    workspace::home::NoEndingHome,
};
use rmcp::schemars::{self, JsonSchema};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock, Weak};
use url::Url;

mod store;
#[cfg(test)]
mod tests;
mod validation;
use store::{allowed, apply, load};
pub(crate) use validation::local;

const CATALOG: &str = "workbench.apps";
static DESKTOP: OnceLock<Weak<Db>> = OnceLock::new();

type Revoke = Box<dyn Fn(&str) + Send + Sync>;
static REVOKE: OnceLock<Revoke> = OnceLock::new();

pub(crate) fn on_revoke(f: impl Fn(&str) + Send + Sync + 'static) {
    assert!(REVOKE.set(Box::new(f)).is_ok());
}

pub(crate) fn attach(db: &Arc<Db>) {
    DESKTOP
        .set(Arc::downgrade(db))
        .expect("duplicate desktop workbench");
}

pub(crate) fn has_shell_tab(id: &str) -> bool {
    let Some(db) = DESKTOP.get().and_then(Weak::upgrade) else {
        return false;
    };
    let conn = db.read();
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM settings s, json_each(s.value) p
        WHERE s.key GLOB 'workbench.panels.*' AND json_extract(p.value,'$.id')=?1
        AND json_extract(p.value,'$.kind')='terminal')",
        [id],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(true)
}

pub fn trusted_app(id: &str) -> Result<Value, String> {
    let db = DESKTOP
        .get()
        .and_then(Weak::upgrade)
        .ok_or("工作台不可用")?;
    let catalog = Catalog::load(&db.read()).map_err(|e| e.message)?;
    catalog.trusted(id).map_err(|e| e.message)
}

fn invalid(reason: &str) -> CliError {
    CliError::new("invalid_arguments", reason)
}

fn missing() -> CliError {
    CliError::new("not_found", "应用或面板已移除，请刷新工作台")
}

#[derive(Serialize, Deserialize, JsonSchema, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AppKind {
    Web,
    Static,
    Service,
    Mcp,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct App {
    /// 新建省略，更新必填。
    id: Option<String>,
    name: String,
    kind: AppKind,
    url: Option<String>,
    directory: Option<String>,
    /// 可执行文件与各参数分开传入，不要传入密钥。
    start: Option<Vec<String>>,
    project_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Registration {
    app: App,
    owner: Option<String>,
    trusted: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct Catalog {
    revision: u64,
    apps: Vec<Registration>,
}

impl Catalog {
    fn load(c: &Connection) -> CliResult<Self> {
        load(c, CATALOG)
    }

    fn find(&self, id: &str) -> CliResult<&Registration> {
        self.apps
            .iter()
            .find(|r| r.app.id.as_deref() == Some(id))
            .ok_or_else(missing)
    }

    fn trusted(&self, id: &str) -> CliResult<Value> {
        let entry = self.find(id)?;
        if !entry.trusted {
            return Err(CliError::new(
                "permission_denied",
                "请先在桌面核对并信任应用",
            ));
        }
        entry.app.validate()?;
        Ok(entry.desktop())
    }
}

impl Registration {
    fn desktop(&self) -> Value {
        let mut value = json!(self.app);
        value["trusted"] = json!(self.trusted);
        value
    }

    fn editable(&self, session: &str) -> bool {
        self.owner.as_deref() == Some(session)
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PanelKind {
    Web,
    App,
    #[schemars(skip)]
    Terminal,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Panel {
    #[schemars(skip)]
    id: Option<String>,
    kind: PanelKind,
    title: String,
    url: Option<String>,
    app_id: Option<String>,
    #[schemars(skip)]
    pinned: Option<bool>,
    #[schemars(skip)]
    order: Option<usize>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Patch {
    id: String,
    kind: Option<PanelKind>,
    app_id: Option<String>,
    title: Option<String>,
    url: Option<String>,
    pinned: Option<bool>,
    order: Option<usize>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Operation {
    PanelList {},
    PanelOpen { panel: Panel },
    PanelClose { id: String },
    PanelUpdate { panel: Patch },
    AppList {},
    AppRegister { app: App },
    AppUpdate { app: App },
    AppRemove { id: String },
    AppTrust { id: String, trusted: bool },
}

impl Operation {
    pub(crate) fn is_write(&self) -> bool {
        !matches!(self, Self::AppList {} | Self::PanelList {})
    }
}

#[derive(Deserialize)]
struct Request {
    session_id: Option<String>,
    revision: Option<u64>,
    #[serde(flatten)]
    operation: Operation,
}

pub(crate) fn panel_key(session: &str) -> String {
    format!("workbench.panels.{session}")
}

fn transact(
    db: &Db,
    request: Request,
    f: impl FnOnce(&Connection, Request) -> CliResult<Value>,
) -> CliResult<Value> {
    let write = request.operation.is_write();
    let close = matches!(request.operation, Operation::PanelClose { .. });
    let update = matches!(request.operation, Operation::AppUpdate { .. });
    let mut revoke = matches!(
        request.operation,
        Operation::AppRemove { .. } | Operation::AppTrust { trusted: false, .. }
    );
    let result = {
        let mut conn = if write { db.write() } else { db.read() };
        let tx = conn.transaction_with_behavior(if write {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        })?;
        let result = f(&tx, request)?;
        if update {
            let id = result["id"].as_str().ok_or_else(missing)?;
            revoke = !Catalog::load(&tx)?.find(id)?.trusted;
        }
        tx.commit()?;
        result
    };
    // Never take a runtime lock while holding the catalog connection.
    if let Some(id) = result["id"].as_str() {
        if close {
            crate::panel_runtime::close_shell(id);
        }
        if revoke {
            if let Some(cleanup) = REVOKE.get() {
                cleanup(id);
            }
        }
    }
    Ok(result)
}

fn desktop(db: &Db, request: Request) -> CliResult<Value> {
    transact(db, request, |tx, r| apply(tx, r, None))
}

#[tauri::command]
pub(crate) async fn workbench(
    home: tauri::State<'_, NoEndingHome>,
    webview: tauri::Webview,
    state: tauri::State<'_, AppState>,
    mut request: Value,
) -> Result<Value, String> {
    let origin = webview.url().map_err(|e| e.to_string())?;
    if webview.label() != webview.window().label() || !validation::local(webview.label(), &origin) {
        return Err("仅限 NoEnding 工作台操作".into());
    }
    if let Some(app) = request.get_mut("app").and_then(Value::as_object_mut) {
        app.remove("trusted");
    }
    let copy =
        request.as_object_mut().and_then(|map| map.remove("copy")) == Some(Value::Bool(true));
    let mut input: Request = serde_json::from_value(request).map_err(|e| e.to_string())?;
    let root = home.root.clone();
    let db = state.db.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let pending = if copy {
            let app = match &mut input.operation {
                Operation::AppRegister { app } | Operation::AppUpdate { app }
                    if app.kind != AppKind::Web =>
                {
                    app
                }
                _ => return Err("仅本机应用可以保存副本".to_string()),
            };
            app.validate().map_err(|e| e.message)?;
            let source = app.directory.as_deref().ok_or("缺少应用目录")?;
            let copy = crate::panel_copy::prepare(&root, std::path::Path::new(source))
                .map_err(|e| e.to_string())?;
            let saved = copy.path().to_str().ok_or("无法识别应用目录")?;
            app.directory = Some(saved.strip_prefix(r"\\?\").unwrap_or(saved).to_owned());
            Some(copy)
        } else {
            None
        };
        let result = desktop(&db, input).map_err(|e| e.message)?;
        if let Some(dir) = pending {
            let _ = dir.keep();
        }
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn agent(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    operation: Operation,
    request_id: Option<&str>,
) -> CliResult<Value> {
    if operation.is_write() != request_id.is_some() {
        return Err(invalid("工作台写入需要请求编号"));
    }
    let request = Request {
        session_id: Some(session.into()),
        revision: None,
        operation,
    };
    transact(db, request, |tx, r| {
        let access = Access::from_conn(tx, home, session)?;
        access.require(access.active_session)?;
        let result = apply(tx, r, Some(&access))?;
        if let Some(id) = request_id {
            let receipt = serde_json::to_string(&json!({"Ok":result}))?;
            let updated = tx.execute(
                "UPDATE cli_requests SET result=?1
                 WHERE actor=?2 AND request_id=?3 AND result IS NULL AND operation='workbench'",
                params![receipt, session, id],
            )?;
            if updated != 1 {
                return Err(CliError::new("request_conflict", "工作台请求回执冲突"));
            }
        }
        Ok(result)
    })
}
