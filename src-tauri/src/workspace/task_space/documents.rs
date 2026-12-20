//! One stable document per task, with immutable, individually addressable versions.
use super::*;
use crate::storage::now;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
enum Query {
    Documents {
        search: Option<String>,
        item_id: Option<String>,
        limit: Option<u32>,
        offset: Option<u32>,
        snapshot: Option<u64>,
    },
    Document {
        id: String,
        version: Option<i64>,
        section: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
enum Change {
    SaveDocument {
        id: Option<String>,
        base_version: Option<i64>,
        title: String,
        body: String,
        #[serde(default)]
        summary: String,
        #[serde(default)]
        item_ids: Vec<String>,
    },
    RestoreDocument {
        id: String,
        base_version: i64,
        version: i64,
    },
}

fn entry(row: &rusqlite::Row<'_>, who: Option<&str>, manager: bool) -> rusqlite::Result<Value> {
    let creator: Option<String> = row.get(7)?;
    let ids: String = row.get(3)?;
    let items: Vec<String> = serde_json::from_str(&ids).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(json!({
        "id":row.get::<_,String>(0)?,"title":row.get::<_,String>(1)?,"version":row.get::<_,i64>(2)?,
        "item_ids":items,"author":row.get::<_,Option<String>>(4)?,"summary":row.get::<_,String>(5)?,
        "updated_at":row.get::<_,String>(6)?,"can_edit":row.get::<_,bool>(8)? && (manager || who.is_some() && who==creator.as_deref())
    }))
}

const SELECT:&str="SELECT d.id,v.title,v.version,v.item_ids,v.author,v.summary,v.created_at,d.creator,w.visibility='normal',d.version";
const FROM:&str=" FROM task_documents d JOIN task_document_versions v ON v.task_id=d.task_id AND v.document_id=d.id JOIN workstreams w ON w.id=d.task_id WHERE d.task_id=?1";

pub(crate) fn read(
    c: &Connection,
    task: &str,
    q: &Value,
    who: Option<&str>,
    manager: bool,
) -> Result<Value> {
    match serde_json::from_value::<Query>(q.clone())? {
        Query::Documents {
            search,
            item_id,
            limit,
            offset,
            snapshot,
        } => {
            let limit = limit.unwrap_or(30).clamp(1, 100);
            // Creation order survives edits. A caller traversing several pages
            // can also freeze search membership and new arrivals at page one.
            let latest: u64 = c.query_row(
                "SELECT coalesce(max(id),0) FROM task_activities WHERE task_id=?1",
                [task],
                |r| r.get(0),
            )?;
            let snapshot = snapshot.unwrap_or(latest).min(latest);
            let mut stmt = c.prepare(&format!(
                "WITH versions AS (
                    SELECT json_extract(data,'$.document_id') AS doc, min(id) AS created,
                           max(json_extract(data,'$.version')) AS visible
                    FROM task_activities WHERE task_id=?1 AND id<=?6
                      AND kind IN ('save_document','restore_document') GROUP BY doc
                )
                {SELECT} FROM versions s JOIN task_documents d ON d.id=s.doc AND d.task_id=?1
                 JOIN workstreams w ON w.id=d.task_id
                 JOIN task_document_versions v ON v.task_id=d.task_id
                   AND v.document_id=d.id AND v.version=s.visible WHERE 1
              AND (?2='' OR instr(lower(v.title),lower(?2)) OR instr(lower(v.body),lower(?2)))
              AND (?3 IS NULL OR EXISTS(SELECT 1 FROM json_each(v.item_ids) WHERE value=?3))
              ORDER BY s.created DESC LIMIT ?4 OFFSET ?5"
            ))?;
            let mut items = stmt
                .query_map(
                    params![
                        task,
                        search.as_deref().unwrap_or("").trim(),
                        item_id,
                        limit + 1,
                        offset.unwrap_or(0),
                        snapshot
                    ],
                    |r| entry(r, who, manager),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let more = items.len() > limit as usize;
            items.truncate(limit as usize);
            Ok(json!({"items":items,"more":more,"snapshot":snapshot}))
        }
        Query::Document {
            id,
            version,
            section,
        } => {
            let (mut doc, body, current) = c
                .query_row(
                    &format!(
                        "{SELECT},v.body{FROM} AND d.id=?2 AND v.version=coalesce(?3,d.version)"
                    ),
                    params![task, id, version],
                    |r| {
                        Ok((
                            entry(r, who, manager)?,
                            r.get::<_, String>(10)?,
                            r.get::<_, i64>(9)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(|| other("文档或指定版本不存在"))?;
            doc["current_version"] = current.into();
            doc["body"] = match section {
                Some(name) => section_body(&body, &name)?.into(),
                None => body.into(),
            };
            let mut stmt=c.prepare("SELECT version,author,summary,created_at FROM task_document_versions WHERE task_id=?1 AND document_id=?2 ORDER BY version DESC")?;
            let list=stmt.query_map(params![task,id],|r|Ok(json!({"version":r.get::<_,i64>(0)?,"author":r.get::<_,Option<String>>(1)?,"summary":r.get::<_,String>(2)?,"created_at":r.get::<_,String>(3)?})))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            doc["versions"] = Value::Array(list);
            Ok(doc)
        }
    }
}

// Match an ATX heading and its children. Ignore examples inside fenced code.
fn section_body<'a>(body: &'a str, name: &str) -> Result<&'a str> {
    let mut start = None;
    let mut fence: Option<(char, usize)> = None;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let pos = offset;
        offset += line.len();
        let s = line.trim_start_matches(' ');
        if line.len() - s.len() > 3 {
            continue;
        }
        if let Some((ch, n)) = fence {
            if s.starts_with(ch)
                && s.len() - s.trim_start_matches(ch).len() >= n
                && s.trim_start_matches(ch).trim().is_empty()
            {
                fence = None;
            }
            continue;
        }
        if let Some(ch @ ('`' | '~')) = s.chars().next() {
            let n = s.len() - s.trim_start_matches(ch).len();
            if n >= 3 {
                fence = Some((ch, n));
                continue;
            }
        }
        let heading = s.trim_start_matches('#');
        let level = s.len() - heading.len();
        if !(1..=6).contains(&level) || !heading.starts_with([' ', '\t']) {
            continue;
        }
        if let Some((from, depth)) = start {
            if level <= depth {
                return Ok(&body[from..pos]);
            }
        } else if heading.trim() == name.trim() {
            start = Some((pos, level))
        }
    }
    start
        .map(|(from, _)| &body[from..])
        .ok_or_else(|| other("未找到指定 Markdown 章节"))
}

pub(super) fn write(
    c: &Connection,
    task: &str,
    a: &Value,
    who: Option<&str>,
    manager: bool,
) -> Result<Value> {
    let (id, base, title, body, summary, mut items, restored) = match serde_json::from_value::<
        Change,
    >(a.clone())?
    {
        Change::SaveDocument {
            id,
            base_version,
            title,
            body,
            summary,
            item_ids,
        } => (id, base_version, title, body, summary, item_ids, None),
        Change::RestoreDocument {
            id,
            base_version,
            version,
        } => {
            let (title,body,raw)=c.query_row("SELECT title,body,item_ids FROM task_document_versions WHERE task_id=? AND document_id=? AND version=?",
                params![task,id,version],|r|Ok((r.get(0)?,r.get(1)?,r.get::<_,String>(2)?))).optional()?.ok_or_else(||other("无法恢复不存在的版本"))?;
            (
                Some(id),
                Some(base_version),
                title,
                body,
                format!("恢复到第 {version} 版"),
                serde_json::from_str(&raw)?,
                Some(version),
            )
        }
    };
    let title = title.trim();
    if title.is_empty()
        || title.contains(['\r', '\n'])
        || title.chars().count() > 160
        || summary.chars().count() > 500
        || body.len() > 1024 * 1024
        || items.len() > 500
    {
        return Err(other("标题需为 1 至 160 个字的单行文字，变更说明最多 500 字，正文最多 1 MiB，关联事项最多 500 个"));
    }
    let (id, version) = match (id, base) {
        (None, None) => {
            let id = new_id();
            c.execute(
                "INSERT INTO task_documents(id,task_id,creator,version) VALUES (?,?,?,1)",
                params![id, task, who],
            )?;
            (id, 1)
        }
        (Some(id), Some(base)) if base > 0 => {
            let n=c.execute("UPDATE task_documents SET version=version+1 WHERE task_id=? AND id=? AND version=? AND (? OR creator=?)",params![task,id,base,manager,who])?;
            if n != 1 {
                return Err(other(
                    "文档版本冲突、文档不存在或无权编辑。请保留草稿并重新读取。",
                ));
            }
            (id, base + 1)
        }
        _ => return Err(other("更新文档必须提供文档 ID 和基准版本")),
    };
    let mut unique = std::collections::HashSet::new();
    items.retain(|s| unique.insert(s.clone()));
    let mut linked = Vec::new();
    for item in &items {
        let ok: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_items WHERE task_id=? AND id=?)",
            params![task, item],
            |r| r.get(0),
        )?;
        if ok {
            linked.push(item)
        } else if restored.is_none() {
            return Err(other("关联的事项不属于当前任务"));
        }
    }
    c.execute("INSERT INTO task_document_versions(task_id,document_id,version,title,body,item_ids,author,summary,created_at) VALUES (?,?,?,?,?,?,?,?,?)",
        params![task,id,version,title,body,serde_json::to_string(&linked)?,who,summary.trim(),now()])?;
    let activity = task_flow::record(
        c,
        task,
        None,
        who,
        if restored.is_some() {
            "restore_document"
        } else {
            "save_document"
        },
        &json!({"document_id":id,"version":version,"title":title,"item_ids":linked,"restored_from":restored}),
    )?;
    Ok(json!({"id":id,"version":version,"activity_id":activity}))
}
