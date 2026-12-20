//! The CLI, MCP and verified external hosts all reach this policy. Actor and
//! manager status come from the verified caller, never from the JSON payload.
use super::{access, authority::manages_task, service::Service, CliError, CliResult};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

fn invalid(reason: impl ToString) -> CliError {
    CliError::new("invalid_arguments", reason)
}

pub(super) fn check_operation(
    operation: &Value,
    manager: impl FnOnce() -> CliResult<bool>,
) -> CliResult<()> {
    if [
        "session_id",
        "session",
        "actor",
        "manager",
        "author",
        "request_id",
    ]
    .iter()
    .any(|key| operation.get(*key).is_some())
    {
        return Err(invalid(
            "操作人和权限由已验证会话确定，请求编号须由外层传入",
        ));
    }
    match operation["kind"].as_str() {
        Some(
            "configure" | "decision" | "pin" | "criteria" | "assign" | "invite" | "review"
            | "cancel" | "reopen",
        ) => {
            if !manager()? {
                return Err(access::denied());
            }
        }
        Some(kind) if !kind.is_empty() && kind.trim() == kind => {} // Additional rights depend on the selected row.
        _ => return Err(invalid("操作 kind 无效")),
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
enum ChangeQuery {
    Changes {
        after: Option<i64>,
        view: Option<View>,
        limit: Option<usize>,
    },
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum View {
    All,
    Assigned,
    Executing,
    Review,
}

impl Service {
    pub(super) fn task_space_read(&self, task: Option<&str>, query: &Value) -> CliResult<Value> {
        if query["kind"] == "changes" {
            if task.is_some() {
                return Err(invalid("跨任务增量查询请省略 task"));
            }
            let ChangeQuery::Changes { after, view, limit } =
                serde_json::from_value(query.clone()).map_err(invalid)?;
            // Scope and appointment reads may use separate SQLite snapshots.
            // Do not advance past a change that raced their calculation.
            let through: i64 = self.db.read().query_row(
                "SELECT coalesce(max(id),0) FROM task_activities",
                [],
                |r| r.get(0),
            )?;
            let access = self.access()?;
            access.require(access.active_session)?;
            return self.changes(
                &access,
                through,
                after.unwrap_or(0),
                view.unwrap_or(View::All),
                limit.unwrap_or(20),
            );
        }
        let access = self.access()?;
        access.require(access.active_session)?;
        let task = task
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("需要任务 ID"))?;
        let manager = manages_task(&self.db, &access, task)?;
        let mut result = crate::workspace::task_space::read(
            &self.db,
            &self.home,
            task,
            query,
            Some(&access.session),
            manager,
        )?;
        protect_references(&self.db, &access, &mut result)?;
        if query["item_id"].is_null() && (query["kind"] == "overview" || query["kind"].is_null()) {
            compact_items(&mut result);
        }
        Ok(result)
    }

    // One result per task in activity order. A final page advances through
    // nonmatching changes as well, so an idle heartbeat need not rescan them.
    fn changes(
        &self,
        access: &access::Access,
        through: i64,
        after: i64,
        view: View,
        limit: usize,
    ) -> CliResult<Value> {
        if !(1..=50).contains(&limit) || after < 0 {
            return Err(invalid("after 须为非负整数，limit 须在 1～50 之间"));
        }
        let ids = match view {
            View::Assigned => Some(self.assigned_tasks(access)?),
            View::Review => {
                let candidates = self
                    .db
                    .read()
                    .prepare(
                        "SELECT DISTINCT i.task_id FROM task_items i JOIN task_item_flow s
                     ON s.item_id=i.id WHERE s.status='review'",
                    )?
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let mut managed = Vec::new();
                for id in candidates {
                    if manages_task(&self.db, access, &id)? {
                        managed.push(id);
                    }
                }
                Some(managed)
            }
            _ => None,
        };
        let conn = self.db.read();
        let mut stmt = conn.prepare(
            "WITH latest AS (
                SELECT task_id, MAX(id) AS seq FROM task_activities
                WHERE id>?1 GROUP BY task_id HAVING max(id)<=?6
            )
            SELECT w.id,w.title,w.updated_at,w.visibility,
                   coalesce(f.status,'pending'),coalesce(f.priority,'normal'),latest.seq
            FROM latest JOIN workstreams w ON w.id=latest.task_id
            LEFT JOIN task_flow f ON f.task_id=w.id
            WHERE (?2 IS NULL OR w.id IN (SELECT value FROM json_each(?2)))
              AND (?3 IS NULL OR EXISTS(
                SELECT 1 FROM task_items i JOIN task_item_flow s ON s.item_id=i.id
                WHERE i.task_id=w.id AND s.status NOT IN ('completed','cancelled')
                  AND (s.executor_id=?3 OR s.invitee_id=?3)))
              AND (NOT ?4 OR EXISTS(
                SELECT 1 FROM task_items i JOIN task_item_flow s ON s.item_id=i.id
                WHERE i.task_id=w.id AND s.status='review'))
            ORDER BY latest.seq LIMIT ?5",
        )?;
        let mut items = stmt
            .query_map(
                params![
                    after,
                    ids.map(|i| json!(i).to_string()),
                    (view == View::Executing).then_some(&access.session),
                    view == View::Review,
                    limit + 1,
                    through
                ],
                |row| {
                    Ok(json!({
                        "id":row.get::<_,String>(0)?,
                        "title":row.get::<_,String>(1)?,
                        "updated_at":row.get::<_,String>(2)?,
                        "visibility":row.get::<_,String>(3)?,
                        "status":row.get::<_,String>(4)?,
                        "priority":row.get::<_,String>(5)?,
                        "last_activity_id":row.get::<_,i64>(6)?
                    }))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = items.len() > limit;
        items.truncate(limit);
        let cursor = if more {
            items
                .last()
                .and_then(|v| v["last_activity_id"].as_i64())
                .unwrap_or(after)
        } else {
            through.max(after)
        };
        Ok(json!({"items":items,"cursor":cursor,"has_more":more}))
    }
}

// A session title can come from its first message. Participation in one
// task exposes the recorded actor ID, not the right to read their session.
fn protect_references(
    db: &crate::storage::Db,
    access: &access::Access,
    result: &mut Value,
) -> CliResult<()> {
    fn mask(access: &access::Access, row: &mut Value, id: &str, title: &str) {
        if row.get(title).is_some() && !row[id].as_str().is_some_and(|s| access.session_read(s)) {
            row[title] = Value::Null;
        }
    }
    if let Some(rows) = result.get_mut("activities").and_then(Value::as_array_mut) {
        for event in rows {
            mask(access, event, "session_id", "session_name");
            if event["kind"] == "decision" && !access.can_cite_room(db, &event["data"])? {
                if let Some(data) = event["data"].as_object_mut() {
                    data.remove("room_id");
                    data.remove("message_seq");
                }
            }
        }
    }
    if let Some(items) = result.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            mask(access, item, "executor_id", "executor_name");
            mask(access, item, "invitee_id", "invitee_name");
            for field in ["submission", "review"] {
                if let Some(event) = item.get_mut(field) {
                    mask(access, event, "session_id", "session_name")
                }
            }
        }
    }
    Ok(())
}

// Single-item queries carry full evidence. Multi-item summaries keep the fields
// needed to act (including an explicit vacant executor) and omit long prose.
fn compact_items(result: &mut Value) {
    let Some(items) = result["items"].as_array_mut() else {
        return;
    };
    for item in items {
        let Some(fields) = item.as_object_mut() else {
            continue;
        };
        fields.retain(|k, v| {
            k == "executor_id"
                || (!matches!(k.as_str(), "description" | "criteria" | "updated_at")
                    && !v.is_null()
                    && v.as_str() != Some("")
                    && v.as_bool() != Some(false))
        });
        for key in ["submission", "review"] {
            if let Some(record) = fields.get_mut(key) {
                let mut value = json!({"id":record["id"],"version":record["data"]["version"]});
                if key == "review" {
                    for k in ["submission_id", "approved", "remaining", "text"] {
                        if let Some(field) = record["data"].get(k) {
                            value[k] = field.clone();
                        }
                    }
                }
                *record = value;
            }
        }
        for key in ["next_step", "progress", "blocker"] {
            if let Some(text) = fields.get_mut(key) {
                shorten(text);
            }
        }
        if let Some(review) = fields.get_mut("review") {
            for key in ["remaining", "text"] {
                if let Some(text) = review.get_mut(key) {
                    shorten(text)
                }
            }
        }
    }
}

fn shorten(value: &mut Value) {
    if let Value::String(text) = value {
        if let Some((end, _)) = text.char_indices().nth(160) {
            text.truncate(end);
            text.push('…');
        }
    }
}
