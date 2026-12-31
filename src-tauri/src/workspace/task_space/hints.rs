//! Derive one suggestion from the same snapshot as the response. Never include
//! task prose, private messages, or candidate identities in a stored receipt.
use super::*;

// An empty personal task list or a filtered page is not a project-wide duplicate check.
// Keep listing read-only. Only a separate user request to collaborate calls for writes.
pub(super) fn empty_list(args: &Value) -> Option<&'static str> {
    if matches!(args["scope"].as_str(), Some("assigned" | "leading"))
        || args["after"].as_u64().unwrap_or(0) != 0
        || args["pending_changes"] == true
        || args["visibility"] == "archived"
        || !args["dispatch_id"].is_null()
    {
        return None;
    }
    if args["status"] == "active" {
        return Some("修改原成果可用 task_list 查 mine=true、status=completed。");
    }
    if !args["status"].is_null() {
        return None;
    }
    if args["mine"] == true {
        return Some("查重请去掉 mine。");
    }
    Some("修改已有成果先查本人近期交付。独立目标用 task_create 建任务，再用 task_assign 分工。")
}

pub(super) fn after_write(c: &Connection, id: &str, lead: &str, name: &str) -> Result<String> {
    if name == "task_close" {
        let mut hint = String::from("已交付。修改原成果用 task_update 重开。");
        if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_worktrees WHERE task_id=?)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            hint.push_str("获准合并后查 task_get.development。");
        }
        if projection::follow_ups(c, id, Some(lead))?.is_empty() {
            hint.push_str("需延后验证且无通知时，用 schedule_create 关联 task_id 单次跟进。");
        }
        return Ok(hint);
    }
    let task = overview(c, id)?;
    if name == "task_update" && task["conclusion"].is_string() && c.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND id=?2 AND kind='task_start')",
        params![id,task["activity_cursor"].as_i64()], |r| r.get::<_,bool>(0),
    )? {
        return Ok(REOPENED.into());
    }
    let hint = next(&task);
    if name == "task_create" {
        let mut candidates = 0;
        dispatch::visit_targets(c, dispatch::TargetScope::Linked { lead, task: id }, |_| {
            candidates += 1;
            true
        })?;
        if candidates > 0 {
            return Ok(format!("关联的本地项目有 {candidates} 个候选会话，{hint}"));
        }
    }
    Ok(hint.into())
}

const REOPENED: &str =
    "修改原事项用 item_update 传 revision、status=active，补充需求用 item_create。";

pub(super) fn next(task: &Value) -> &'static str {
    let count = |key: &str| task["counts"][key].as_u64().unwrap_or_default();
    if count("checks") > 0 {
        return "勿重投。确认原执行停止后用 task_stop 记录依据。";
    }
    let has = |state: &str| {
        task["development"]
            .as_array()
            .is_some_and(|v| v.iter().any(|b| b["state"] == state))
    };
    if task["delivery_incomplete"] == true {
        return "交付不完整。核对未提交成果，需要继续修改时重开原任务。";
    }
    if task["cleanup_issue"].is_string()
        || task["development"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["cleanup_status"].is_string()))
    {
        return "核对工作树清理原因，清理本人已确认的临时产物后等 NoEnding 复查。勿手动删除托管工作树或分支。";
    }
    if has("removed") {
        return "工作树已在外部移除，合入未核实。请核对交付提交和目标分支。";
    }
    if has("blocked") {
        return "先核对 development 的受阻原因，保留原工作目录。";
    }
    if has("pending") {
        return "任务目录准备中，稍后用 task_get 核对。";
    }
    match task["status"].as_str() {
        Some("completed") if has("pending_merge") => {
            return "需修改先用 task_update 重开。获准合并用 task_merge，传 version、project_id 和本次 head、target_head。"
        }
        Some("paused") => return "任务已暂停，继续时用 task_update 恢复。",
        Some("completed") => return "已交付。修改同一成果用 task_update 传 version、status=active 重开。",
        Some("cancelled") => return "任务已取消。",
        Some("active") => {}
        _ => return "确认任务范围后用 task_update 启动。",
    }
    if count("blocked") > 0 {
        return "求助用 task_append 的 reply_to 答复。缺原信时用 task_get {dispatch_id} 核对。";
    }
    if count("review") > 0 {
        return "用 task_review 验收。缺送验信 id 时用 task_get {dispatch_id} 核对。";
    }
    if count("issues") > 0 {
        return "按 items[].issue 核对当前轮次和原执行现场，结果不明勿重派。";
    }
    if count("total") == 0 {
        return "用 item_create 添加事项。";
    }
    let pending = task["pending_count"].as_u64().unwrap_or_default();
    if pending > 0 && pending >= count("pending") + count("active") {
        return "等待回信或异常通知，勿重复派工。";
    }
    if count("pending") > 0 {
        return "task_assign 传 project_id 自动派工，指定会话查 task_targets。";
    }
    if count("active") > 0 {
        return "自办完成用 item_update 传 revision 和 status=completed。";
    }
    if task["conclusion"].is_string()
        && task["activities"][0]["kind"] == "task_start"
        && task["activities"][0]["id"] == task["activity_cursor"]
    {
        return REOPENED;
    }
    if count("completed") > 0 {
        return if task["development"]
            .as_array()
            .is_some_and(|v| v.iter().any(|b| b["owned"] == true))
        {
            "按原场景验收，只暂存本轮成果。用 task_close 自动提交并交付，结论写结果与未验项。"
        } else {
            "按原场景验收后用 task_close 交付，结论写结果与未验项。"
        };
    }
    "事项已全部取消，请核对是否用 task_update 取消任务。"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lead_sees_hints_and_replay_keeps_the_original_candidate_count() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let args = json!({"title":"合作","project_ids":["q"],"items":[{"title":"实现"}]});
        let create = || write(&db, Some("x"), "task_create", &args, "create").unwrap();
        let created = create();
        let hint = created["hint"].as_str().unwrap();
        assert!(hint.contains("1 个候选会话"));
        assert!(hint.contains("project_id"));
        assert!(hint.find("task_assign").unwrap() < hint.find("task_targets").unwrap());
        let id = &created["task_id"];
        let get = |s| read(&db, s, "task_get", &json!({"task_id":id})).unwrap();
        assert!(get(Some("x"))["hint"]
            .as_str()
            .unwrap()
            .contains("project_id"));
        for viewer in [None, Some("y"), Some("s")] {
            assert!(get(viewer).get("hint").is_none());
        }

        let item = &created["items"][0]["item_id"];
        let update = |name, args| write(&db, Some("x"), name, &args, &new_id()).unwrap();
        let order = update(
            "task_assign",
            json!({"task_id":id,"assignments":[{"instruction":"check","item_id":item,"session_id":"y"}]}),
        );
        assert_eq!(order["assignments"][0]["round"], 1);
        assert!(order["hint"].as_str().unwrap().contains("等待"));
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        dispatch::finish(&db, &d.id, "delivered", "test").unwrap();
        let reply = db
            .report_for_test(
                "y",
                &d.message_id,
                "private feedback",
                crate::mailbox::Feedback::Review,
            )
            .unwrap();
        let detail = get(Some("x"));
        assert!(detail["hint"].as_str().unwrap().contains("task_review"));
        assert!(!detail.to_string().contains("private feedback"));
        let reviewed = update(
            "task_review",
            json!({"task_id":id,"item_id":item,"reply_id":reply.id,"approved":true}),
        );
        assert!(reviewed["hint"].as_str().unwrap().contains("task_close"));
        assert_eq!(reviewed["hint"], get(Some("x"))["hint"]);
        let closed = update(
            "task_close",
            json!({"task_id":id,"version":1,"conclusion":"通过"}),
        );
        assert_eq!(get(Some("x"))["status"], "completed");
        assert!(!closed["hint"].as_str().unwrap().contains("task_close"));
        assert!(closed["hint"].as_str().unwrap().contains("schedule_create"));
        assert_eq!(create(), created);
    }

    #[test]
    fn unresolved_rounds_and_reviews_precede_new_assignments() {
        let mut task = json!({"status":"active","project_ids":["p"],"counts":{"checks":1,"replies":1,"review":1,"pending":1,"total":4}});
        assert!(next(&task).contains("task_stop"));
        task["counts"]["checks"] = 0.into();
        assert!(next(&task).contains("task_review"));
        task["counts"]["blocked"] = 1.into();
        assert!(next(&task).contains("task_append"));
        assert!(next(&task).contains("task_get {dispatch_id}"));
        task["counts"]["blocked"] = 0.into();
        task["counts"]["replies"] = 0.into();
        task["counts"]["review"] = 0.into();
        assert!(next(&task).contains("task_assign"));
        task["status"] = "paused".into();
        assert!(!next(&task).contains("task_assign"));
        task["status"] = "active".into();
        task["projects"] = json!([{"id":"p","is_agent":true}]);
        assert!(next(&task).contains("project_id"));
    }
}
