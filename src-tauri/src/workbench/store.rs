use super::*;

pub(super) fn load<T: serde::de::DeserializeOwned + Default>(
    c: &Connection,
    key: &str,
) -> CliResult<T> {
    let value = c
        .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
            r.get::<_, String>(0)
        })
        .optional()?;
    match value {
        Some(s) => Ok(serde_json::from_str(&s)?),
        None => Ok(T::default()),
    }
}

fn store(c: &Connection, key: &str, value: &impl Serialize) -> CliResult<()> {
    c.execute(
        "INSERT INTO settings(key,value) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, serde_json::to_string(value)?],
    )?;
    Ok(())
}

fn save_panels(c: &Connection, key: &str, panels: &mut [Panel]) -> CliResult<()> {
    for (index, p) in panels.iter_mut().enumerate() {
        p.order = Some(index);
    }
    if panels.is_empty() {
        c.execute("DELETE FROM settings WHERE key=?1", [key])?;
        return Ok(());
    }
    store(c, key, &panels)
}

// A session may remove its own registration, but cannot close another session's tabs.
fn remove_app_panels(c: &Connection, id: &str, actor: Option<&Access>) -> CliResult<()> {
    let mut stmt = c.prepare(
        "SELECT key FROM settings WHERE key GLOB 'workbench.panels.*' AND EXISTS
        (SELECT 1 FROM json_each(settings.value) p WHERE json_extract(p.value,'$.app_id')=?1)",
    )?;
    let keys = stmt
        .query_map([id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for key in keys {
        if actor.is_some_and(|a| key != panel_key(&a.session)) {
            return Err(access::denied());
        }
        let mut panels: Vec<Panel> = load(c, &key)?;
        panels.retain(|p| p.app_id.as_deref() != Some(id));
        save_panels(c, &key, &mut panels)?;
    }
    Ok(())
}

pub(super) fn allowed(app: &App, actor: Option<&Access>) -> bool {
    actor.is_none_or(|a| {
        app.project_id
            .as_deref()
            .is_none_or(|id| a.own_project.as_deref() == Some(id))
    })
}

impl Catalog {
    fn editable(&mut self, id: &str, actor: Option<&Access>) -> CliResult<&mut Registration> {
        let entry = self
            .apps
            .iter_mut()
            .find(|r| r.app.id.as_deref() == Some(id))
            .ok_or_else(missing)?;
        if actor.is_some_and(|a| !entry.editable(&a.session) || !allowed(&entry.app, actor)) {
            return Err(access::denied());
        }
        Ok(entry)
    }

    fn save_app(
        &mut self,
        c: &Connection,
        mut app: App,
        new: bool,
        actor: Option<&Access>,
    ) -> CliResult<String> {
        app.validate()?;
        if !allowed(&app, actor) {
            return Err(access::denied());
        }
        if let Some(project) = &app.project_id {
            if !c.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects
                 WHERE id=?1 AND visibility='normal' AND id!='noending-system')",
                [project],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(invalid("请选择可用的项目"));
            }
        }
        let owner = actor.map(|a| a.session.clone());
        if new {
            if app.id.is_some() {
                return Err(invalid("注册应用时省略 id"));
            }
            if self.apps.len() >= 256 {
                return Err(invalid("应用目录已满"));
            }
            let id = new_id();
            app.id = Some(id.clone());
            self.apps.push(Registration {
                app,
                owner,
                // Registering creates a new ID. No open view can start it until the
                // user selects it. It must never grant trust to an existing ID.
                trusted: true,
            });
            Ok(id)
        } else {
            let id = app.id.clone().ok_or_else(|| invalid("更新应用需要 id"))?;
            let entry = self.editable(&id, actor)?;
            entry.trusted &= entry.app.kind == app.kind
                && entry.app.start == app.start
                && entry.app.directory == app.directory
                && entry.app.url == app.url
                && entry.app.project_id == app.project_id;
            entry.app = app;
            entry.owner = owner;
            Ok(id)
        }
    }
}

fn move_panel(panels: &mut Vec<Panel>, patch: Patch, catalog: &Catalog) -> CliResult<String> {
    let index = panels
        .iter()
        .position(|p| p.id.as_ref() == Some(&patch.id))
        .ok_or_else(missing)?;
    let mut p = panels.remove(index);
    if patch.kind.is_some_and(|k| k != p.kind) || patch.app_id.is_some() && patch.app_id != p.app_id
    {
        return Err(invalid("面板类型或绑定不可修改"));
    }
    if let Some(title) = patch.title {
        p.title = title;
    }
    p.url = patch.url.or(p.url);
    p.pinned = patch.pinned.or(p.pinned);
    p.validate(catalog, None)?;
    panels.insert(patch.order.unwrap_or(index).min(panels.len()), p);
    Ok(patch.id)
}

pub(super) fn apply(c: &Connection, request: Request, actor: Option<&Access>) -> CliResult<Value> {
    use Operation::*;
    let Request {
        session_id,
        revision,
        operation,
    } = request;
    if let Some(id) = &session_id {
        if !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(CliError::new("not_found", "会话不存在"));
        }
    }
    let mut catalog = Catalog::load(c)?;
    let writes = operation.is_write();
    let is_panel = matches!(
        operation,
        PanelOpen { .. } | PanelClose { .. } | PanelUpdate { .. } | PanelList {}
    );
    if is_panel && session_id.is_none() {
        return Err(invalid("面板需要会话 ID"));
    }
    let key = session_id.as_deref().map(panel_key);
    let mut panels: Vec<Panel> = match &key {
        Some(k) => load(c, k)?,
        None => Vec::new(),
    };
    if actor.is_some() && matches!(operation, AppTrust { .. } | PanelUpdate { .. }) {
        return Err(access::denied());
    }
    if writes
        && (matches!(operation, AppTrust { .. }) || revision.is_some())
        && revision != Some(catalog.revision)
    {
        return Err(CliError::new(
            "version_conflict",
            "工作台已变化，请刷新后重新核对",
        ));
    }
    let id = match operation {
        AppList {} | PanelList {} => String::new(),
        AppRegister { app } => catalog.save_app(c, app, true, actor)?,
        AppUpdate { app } => catalog.save_app(c, app, false, actor)?,
        AppTrust { id, trusted } => {
            let entry = catalog.editable(&id, None)?;
            if trusted {
                entry.app.validate()?;
            }
            entry.trusted = trusted;
            entry.owner = None;
            id
        }
        AppRemove { id } => {
            catalog.editable(&id, actor)?;
            catalog.apps.retain(|r| r.app.id.as_deref() != Some(&id));
            remove_app_panels(c, &id, actor)?;
            if let Some(k) = &key {
                panels = load(c, k)?;
            }
            id
        }
        PanelOpen { mut panel } => {
            if panel.id.is_some() {
                return Err(invalid("新面板的 id 由系统分配"));
            }
            if panels.len() >= 64 {
                return Err(invalid("本会话面板已满，请先关闭不用的面板"));
            }
            if actor.is_some() && (panel.pinned.is_some() || panel.order.is_some()) {
                return Err(access::denied());
            }
            panel.validate(&catalog, actor)?;
            let id = new_id();
            panel.id = Some(id.clone());
            panel.pinned.get_or_insert(false);
            let index = panel.order.unwrap_or(panels.len()).min(panels.len());
            panels.insert(index, panel);
            id
        }
        PanelUpdate { panel } => move_panel(&mut panels, panel, &catalog)?,
        PanelClose { id } => {
            let index = panels
                .iter()
                .position(|p| p.id.as_deref() == Some(&id))
                .ok_or_else(missing)?;
            if actor.is_some() && panels[index].kind == PanelKind::Terminal {
                return Err(access::denied());
            }
            panels.remove(index);
            id
        }
    };
    if writes {
        catalog.revision += 1;
        store(c, CATALOG, &catalog)?;
        if is_panel {
            save_panels(c, key.as_deref().unwrap(), &mut panels)?;
        }
    }
    let revision = catalog.revision;
    if let Some(a) = actor {
        if writes {
            return Ok(json!({"id":id,"revision":revision}));
        }
        if is_panel {
            let public: Vec<_> = panels
                .iter()
                .map(|p| {
                    json!({
                        "id":p.id, "kind":p.kind, "title":p.title,
                        "app_id":p.app_id, "order":p.order, "pinned":p.pinned
                    })
                })
                .collect();
            let active = crate::panel_window::selected(&a.session)
                .filter(|id| panels.iter().any(|p| p.id.as_ref() == Some(id)));
            return Ok(json!({"panels":public,"revision":revision,"active_panel_id":active}));
        }
        let apps: Vec<_> = catalog
            .apps
            .iter()
            .filter(|r| allowed(&r.app, actor))
            .map(|r| {
                json!({
                    "id":r.app.id,"name":r.app.name,"kind":r.app.kind,"trusted":r.trusted,
                    "project_id":r.app.project_id,"editable":r.editable(&a.session)
                })
            })
            .collect();
        return Ok(json!({"apps":apps,"revision":revision}));
    }
    let apps: Vec<_> = catalog.apps.iter().map(Registration::desktop).collect();
    let mut snapshot = json!({"apps":apps,"panels":panels,"revision":revision});
    if writes {
        snapshot["id"] = json!(id);
    }
    Ok(snapshot)
}
