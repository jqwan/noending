//! The library is shared within one Home. Linking a project is descriptive,
//! and never grants access to the project's sessions or its files.
use crate::{
    cli::{access::Access, CliError, CliResult},
    commands::AppState,
    error::{other, Result},
    storage::{new_id, now, Db},
    workspace::home::NoEndingHome,
};
use rmcp::schemars::{self, JsonSchema};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

#[derive(Serialize)]
pub(crate) struct Idea {
    id: String,
    title: String,
    body: String,
    project_id: Option<String>,
    project_name: Option<String>,
    source_session_id: Option<String>,
    source_name: Option<String>,
    revision: i64,
    created_at: String,
    updated_at: String,
}

// Keep the original public session ID even after deletion. Never expose
// conversation titles, paths or messages in the shared source label.
const SELECT: &str = "SELECT i.id,i.title,i.body,i.project_id,p.name,i.source_session_id,a.name,
    i.revision,i.created_at,i.updated_at,
    i.source_session_id IS NOT NULL AND s.id IS NULL AS source_missing FROM ideas i
    LEFT JOIN projects p ON p.id=i.project_id
    LEFT JOIN sessions s ON s.id=i.source_session_id
    LEFT JOIN workspace_paths w ON w.id=s.workspace_path_id
    LEFT JOIN project_agents pa ON pa.project_id=w.project_id
    LEFT JOIN projects a ON a.id=pa.project_id";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Idea> {
    Ok(Idea {
        id: r.get(0)?,
        title: r.get(1)?,
        body: r.get(2)?,
        project_id: r.get(3)?,
        project_name: r.get(4)?,
        source_session_id: r.get(5)?,
        source_name: r.get(6)?,
        revision: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

fn get(c: &Connection, id: &str) -> CliResult<Idea> {
    c.query_row(&format!("{SELECT} WHERE i.id=?"), [id], row)
        .optional()?
        .ok_or_else(|| CliError::new("not_found", "找不到该想法"))
}
fn invalid(msg: &str) -> CliError {
    CliError::new("invalid_arguments", msg)
}
fn stale() -> CliError {
    CliError::new("version_conflict", "想法已更新或删除，请重新读取后再操作。")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    id: Option<String>,
    revision: Option<i64>,
    title: String,
    #[serde(default)]
    body: String,
    project_id: Option<String>,
}

fn save(c: &Connection, input: Input, source: Option<&str>) -> CliResult<Idea> {
    let Input {
        id,
        revision,
        title,
        body,
        project_id,
    } = input;
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 200 || title.contains(['\n', '\r', '\0']) {
        return Err(invalid("标题需为 1 至 200 个字符的单行文字"));
    }
    if body.len() > 65536 || body.contains('\0') {
        return Err(invalid("正文上限为 64 KiB，不能包含空字符"));
    }
    if let Some(p) = project_id.as_deref() {
        let available:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM projects p WHERE p.id=?1
            AND p.id!='noending-system' AND NOT EXISTS(SELECT 1 FROM project_agents WHERE project_id=p.id)
            AND (p.visibility='normal' OR EXISTS(SELECT 1 FROM ideas WHERE id=?2 AND project_id=p.id)))",
            params![p,id],|r|r.get(0))?;
        if !available {
            return Err(invalid("请选择可用的普通项目"));
        }
    }
    let time = now();
    let id = match (id, revision) {
        (None, None) => {
            let id = new_id();
            c.execute("INSERT INTO ideas(id,title,body,project_id,source_session_id,created_at,updated_at)
                VALUES (?1,?2,?3,?4,?5,?6,?6)",params![id,title,body,project_id,source,time])?;
            id
        }
        (Some(id), Some(revision)) => {
            if c.execute("UPDATE ideas SET title=?,body=?,project_id=?,updated_at=?,revision=revision+1 WHERE id=? AND revision=?",
                params![title,body,project_id,time,id,revision])?!=1{return Err(stale())}
            id
        }
        _ => return Err(invalid("编辑时必须提供想法 ID 和版本号")),
    };
    get(c, &id)
}

// Navigation availability is only needed in the desktop catalog.
#[derive(Serialize)]
pub(crate) struct DesktopIdea {
    #[serde(flatten)]
    idea: Idea,
    source_missing: bool,
}

fn catalog(c: &Connection) -> Result<Vec<DesktopIdea>> {
    let mut stmt = c.prepare(&format!("{SELECT} ORDER BY i.updated_at DESC,i.id"))?;
    let items = stmt
        .query_map([], |r| {
            Ok(DesktopIdea {
                idea: row(r)?,
                source_missing: r.get("source_missing")?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(items)
}

#[tauri::command]
pub(crate) fn list_ideas(state: State<AppState>) -> Result<Vec<DesktopIdea>> {
    catalog(&state.db.read())
}

// The landing page only needs five headings. Reuse the paged public
// projection rather than sending the full editable catalog to this view.
#[tauri::command]
pub(crate) fn recent_ideas(state: State<AppState>) -> Result<Value> {
    list(
        &state.db,
        List {
            query: None,
            project_id: None,
            after: None,
            limit: Some(5),
        },
    )
    .map_err(|err| other(err.message))
}

#[tauri::command]
pub(crate) fn save_idea(state: State<AppState>, input: Input) -> Result<Idea> {
    state
        .db
        .tx(|tx| save(tx, input, None).map_err(|e| other(e.message)))
}

#[tauri::command]
pub(crate) fn delete_idea(state: State<AppState>, id: String, revision: i64) -> Result<()> {
    remove(&state.db.write(), &id, revision)
}

fn remove(c: &Connection, id: &str, revision: i64) -> Result<()> {
    if c.execute(
        "DELETE FROM ideas WHERE id=? AND revision=?",
        params![id, revision],
    )? != 1
    {
        return Err(other(stale().message));
    }
    Ok(())
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {
    query: Option<String>,
    project_id: Option<String>,
    after: Option<u32>,
    limit: Option<u32>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Create {
    title: String,
    body: Option<String>,
    /// Omit to use the caller's ordinary project. Empty string means no project.
    project_id: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Update {
    id: String,
    revision: i64,
    title: Option<String>,
    body: Option<String>,
    /// Append a paragraph instead of replacing the body.
    append: Option<String>,
    /// Omit to keep the project. Empty string removes the association.
    project_id: Option<String>,
}

pub(crate) fn list(db: &Db, q: List) -> CliResult<Value> {
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    let offset = q.after.unwrap_or(0);
    let c = db.read();
    let mut stmt=c.prepare(&format!("{SELECT} WHERE (?1 IS NULL OR i.project_id=?1)
        AND (?2='' OR instr(lower(i.title),lower(?2))>0 OR instr(lower(i.body),lower(?2))>0 OR i.id=?2)
        ORDER BY i.updated_at DESC,i.id LIMIT ?3 OFFSET ?4"))?;
    let mut items = stmt
        .query_map(
            params![
                q.project_id,
                q.query.as_deref().unwrap_or("").trim(),
                limit + 1,
                offset
            ],
            row,
        )?
        .map(|r| {
            r.map(|i| {
                json!({"id":i.id,"revision":i.revision,"title":i.title,"project_id":i.project_id,
            "project_name":i.project_name,"updated_at":i.updated_at})
            })
        })
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next = (items.len() > limit as usize).then(|| u64::from(offset) + u64::from(limit));
    items.truncate(limit as usize);
    Ok(json!({"items":items,"next_cursor":next}))
}

pub(crate) fn detail(db: &Db, id: &str) -> CliResult<Value> {
    Ok(serde_json::to_value(get(&db.read(), id)?)?)
}

pub(crate) enum Change {
    Create(Create),
    Update(Update),
}
pub(crate) fn write(
    db: &Db,
    home: &NoEndingHome,
    session: &str,
    request: &str,
    change: Change,
) -> CliResult<Value> {
    let mut c = db.write();
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let access = Access::from_conn(&tx, home, session)?;
    access.require(access.active_session)?;
    let input = match change {
        Change::Create(v) => {
            let project_id = match v.project_id {
                Some(p) => Some(p).filter(|s| !s.is_empty()),
                None => super::task_space::ordinary_project(&tx, session)?,
            };
            Input {
                id: None,
                revision: None,
                title: v.title,
                body: v.body.unwrap_or_default(),
                project_id,
            }
        }
        Change::Update(v) => {
            if v.title.is_none() && v.body.is_none() && v.append.is_none() && v.project_id.is_none()
            {
                return Err(invalid("缺少要更新的内容"));
            }
            let old = get(&tx, &v.id)?;
            let body = match (v.body, v.append) {
                (Some(_), Some(_)) => return Err(invalid("正文和追加内容只能选择一项")),
                (None, Some(s)) if s.trim().is_empty() => return Err(invalid("追加内容不能为空")),
                (None, Some(s)) if !old.body.is_empty() => format!("{}\n\n{}", old.body, s),
                (Some(s), _) | (_, Some(s)) => s,
                _ => old.body,
            };
            Input {
                id: Some(v.id),
                revision: Some(v.revision),
                title: v.title.unwrap_or(old.title),
                body,
                project_id: v.project_id.or(old.project_id).filter(|s| !s.is_empty()),
            }
        }
    };
    let saved = save(&tx, input, Some(session))?;
    // Keep only the identity and version, never a second copy of a deleted idea.
    let result = json!({"id":saved.id,"revision":saved.revision});
    if tx.execute(
        "UPDATE cli_requests SET result=?1 WHERE actor=?2 AND request_id=?3 AND result IS NULL
        AND operation IN ('idea_create','idea_update')",
        params![
            serde_json::to_string(&json!({"Ok":result}))?,
            session,
            request
        ],
    )? != 1
    {
        return Err(CliError::new("request_conflict", "未能确认本次写入请求"));
    }
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deleted_source_keeps_its_id_but_cannot_be_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Db::open(&tmp.path().join("library.db")).unwrap();
        let c = db.write();
        c.execute(
            "INSERT INTO sessions (id,agent_tool,root_native_session_id,source_kind,source_path)
            VALUES ('s','codex','n','jsonl','sample')",
            [],
        )
        .unwrap();
        save(
            &c,
            Input {
                id: None,
                revision: None,
                title: "Note".into(),
                body: String::new(),
                project_id: None,
            },
            Some("s"),
        )
        .unwrap();
        assert!(!catalog(&c).unwrap()[0].source_missing);
        c.execute("DELETE FROM sessions WHERE id='s'", []).unwrap();
        let rows = catalog(&c).unwrap();
        assert!(rows[0].source_missing);
        assert_eq!(rows[0].idea.source_session_id.as_deref(), Some("s"));
    }

    #[test]
    fn desktop_edits_and_deletes_check_the_last_seen_revision() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("library.db");
        let db = Db::open(&path).unwrap();
        let input = |id, revision, body: &str| Input {
            id,
            revision,
            title: "Idea".into(),
            body: body.into(),
            project_id: None,
        };
        let saved = save(&db.write(), input(None, None, ""), None).unwrap();
        assert!(saved.source_session_id.is_none());
        assert!(!catalog(&db.read()).unwrap()[0].source_missing);
        let edit = save(
            &db.write(),
            input(Some(saved.id.clone()), Some(1), "# Notes"),
            None,
        )
        .unwrap();
        assert_eq!(edit.revision, 2);
        assert!(remove(&db.write(), &saved.id, 1).is_err());
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(get(&db.read(), &saved.id).unwrap().body, "# Notes");
        remove(&db.write(), &saved.id, 2).unwrap();
        assert!(get(&db.read(), &saved.id).is_err());
    }
}
