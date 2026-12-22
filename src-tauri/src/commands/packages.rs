//! Tauri boundary for plugin package management. Discovery is an offline read
//! of native registries; no command here launches an agent tool CLI except the
//! agent tool-owned uninstall and the local-directory install.
use crate::{
    domain,
    error::{other, Result},
    packages::{self, official},
    session_control::DesktopHost,
    skills,
};
use tauri::{AppHandle, Manager};
fn context(
    app: &AppHandle,
) -> Result<(
    std::sync::Arc<crate::storage::Db>,
    crate::workspace::home::NoEndingHome,
)> {
    Ok((
        app.state::<super::AppState>().db.clone(),
        super::noending_home(app).ok_or_else(|| other("工作区尚未初始化"))?,
    ))
}

fn inventory() -> Result<packages::PackageInventory> {
    let roots = skills::Roots::current()?;
    Ok(packages::discover(&roots))
}

#[tauri::command]
pub async fn list_packages(app: AppHandle) -> Result<packages::PackageInventory> {
    super::run_on_blocking_worker(move || {
        let (db, home) = context(&app)?;
        let mut inv = inventory()?;
        official::append(&db, &home, &mut inv)?;
        Ok(inv)
    })
    .await?
}

#[tauri::command]
pub async fn get_package_detail(
    app: AppHandle,
    id: String,
) -> Result<Option<packages::PackageDetail>> {
    super::run_on_blocking_worker(move || {
        let Some(agent) = official::tool(&id) else {
            return packages::detail(&inventory()?, &id);
        };
        let (db, home) = context(&app)?;
        let exe = crate::cli::executable()?;
        let mut entry = official::entry(&db, &home, agent, &exe)?;
        let mut status = match official::inspect(&db, &home, agent, &exe) {
            Ok(info) => info,
            Err(e) => {
                entry.error = Some(e.to_string());
                return Ok(Some(packages::PackageDetail {
                    entry,
                    contents: Default::default(),
                    root: None,
                    official: None,
                }));
            }
        };
        if let Ok(auth) = app.state::<DesktopHost>().desktop_launch_status(agent) {
            status.desktop = auth.supported;
            status.connected = status.enabled && auth.connected;
        }
        if !status.current && entry.error.is_none() {
            entry.error = Some("组件缺失或与当前应用不一致，请修复。".into())
        }
        Ok(Some(packages::detail_for_entry(&entry, Some(status))))
    })
    .await?
}

#[tauri::command]
pub async fn preview_import_package(path: String) -> Result<packages::ImportPreview> {
    super::run_on_blocking_worker(move || packages::preview_import(&path)).await?
}

/// Installs a local package directory into the selected Agents. Nothing is
/// registered — on any failure the flow simply stops.
#[tauri::command]
pub async fn install_local_package(
    path: String,
    agents: Vec<domain::AgentTool>,
) -> Result<packages::PackageOperationResult> {
    super::run_on_blocking_worker(move || packages::install_local(&path, &agents)).await?
}

/// Installs selected plugins from a local marketplace directory; the
/// directory is registered as a marketplace in each selected agent tool.
#[tauri::command]
pub async fn install_local_marketplace(
    path: String,
    selections: Vec<packages::MarketplaceSelection>,
) -> Result<packages::PackageOperationResult> {
    super::run_on_blocking_worker(move || {
        let selections: Vec<(domain::AgentTool, Vec<String>)> = selections
            .into_iter()
            .map(|selection| (selection.agent, selection.plugins))
            .collect();
        packages::install_local_marketplace(&path, &selections)
    })
    .await?
}

#[tauri::command]
pub async fn uninstall_package(id: String) -> Result<packages::PackageOperationResult> {
    super::run_on_blocking_worker(move || {
        let roots = skills::Roots::current()?;
        packages::uninstall(&roots, &packages::discover(&roots), &id)
    })
    .await?
}

#[tauri::command]
pub async fn enable_package(
    app: AppHandle,
    id: String,
    revision: String,
) -> Result<packages::PackageOperationResult> {
    change_package(app, id, revision, Some(true)).await
}

#[tauri::command]
pub async fn disable_package(
    app: AppHandle,
    id: String,
    revision: String,
) -> Result<packages::PackageOperationResult> {
    change_package(app, id, revision, Some(false)).await
}

#[tauri::command]
pub async fn repair_official_package(
    app: AppHandle,
    id: String,
    revision: String,
) -> Result<packages::PackageOperationResult> {
    change_package(app, id, revision, None).await
}

async fn change_package(
    app: AppHandle,
    id: String,
    revision: String,
    enable: Option<bool>,
) -> Result<packages::PackageOperationResult> {
    super::run_on_blocking_worker(move || {
        if let Some(agent) = official::tool(&id) {
            let (db, home) = context(&app)?;
            let mut result = official::change(
                &db,
                &home,
                agent,
                &revision,
                enable,
                &crate::cli::executable()?,
            )?;
            if official::enabled(&db, agent) {
                if let Err(e) = app.state::<DesktopHost>().repair_plugin_transport(agent) {
                    result.message = format!("内置组件已更新，桌面连接器未改变。{}", e.message);
                }
            }
            if let Err(e) = official::shortcuts::sync(&db, &home, Some(agent)) {
                result
                    .message
                    .push_str(&format!(" 快捷入口未完全更新。{e}"));
            }
            return Ok(result);
        }
        packages::set_enabled(
            &inventory()?,
            &id,
            &revision,
            enable.ok_or_else(|| other("仅可修复官方插件"))?,
        )
    })
    .await?
}
