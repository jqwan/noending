//! Write receipts describe the operation. Only a fresh task_get can suggest
//! next steps for the whole task.
use super::*;

const ASSIGN: &str = "用 task_assign 按 project_id 自动派工。指定会话时查 task_targets。";
const QUEUED: &str = "已排队，尚未接单。等待回信或异常通知，勿重复派工。";

pub(super) fn after_write(name: &str, result: &Value) -> Option<&'static str> {
    match name {
        "task_create" if result["items"][0].is_null() => Some("用 item_create 添加事项。"),
        "task_create" => Some(ASSIGN),
        "task_assign" => {
            let batch = result["assignments"].as_array()?;
            if batch.iter().any(|item| item["error"].is_string()) {
                Some("逐项核对 assignments，error 项未派出，勿整批重发。")
            } else if batch.iter().any(|item| item["delivery"] == "queued") {
                Some(QUEUED)
            } else {
                None
            }
        }
        "task_review" if result["assignment"]["delivery"] == "queued" => Some(QUEUED),
        "task_review" | "task_merge" if result["cleanup_warning"].is_string() => {
            Some("已合并。核对 cleanup_warning，勿重复合并。")
        }
        _ => None,
    }
}

pub(super) fn next(task: &Value) -> Option<&'static str> {
    let count = |key: &str| task["counts"][key].as_u64().unwrap_or_default();
    if count("checks") > 0 {
        return Some("勿重投。确认原执行停止后用 task_stop 记录依据。");
    }
    let has = |state: &str| {
        task["development"]
            .as_array()
            .is_some_and(|v| v.iter().any(|b| b["state"] == state))
    };
    if task["delivery_incomplete"] == true {
        return Some("交付不完整。核对未提交成果，需要继续修改时重开原任务。");
    }
    if task["cleanup_issue"].is_string()
        || task["development"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["cleanup_status"].is_string()))
    {
        return Some("核对工作树清理原因，清理本人已确认的临时产物后等 NoEnding 复查。勿手动删除托管工作树或分支。");
    }
    if has("removed") {
        return Some("工作树已在外部移除，合入未核实。请核对交付提交和目标分支。");
    }
    if has("blocked") {
        return Some("先核对 development 的受阻原因，保留原工作目录。");
    }
    if has("pending") {
        return Some("任务目录准备中，稍后用 task_get 核对。");
    }
    if task["status"] != "active" {
        return (task["status"] == "completed" && has("pending_merge"))
            .then_some("修改原成果用 task_update 重开。获准合并后用 task_merge。");
    }
    if count("blocked") > 0 {
        return Some("用 task_get {dispatch_id} 核对求助，仅未答复时用 task_append。");
    }
    if count("review") > 0 {
        return Some("用 task_review 验收。缺送验信时用 task_get {dispatch_id} 核对。");
    }
    if count("issues") > 0 {
        return Some("按 items[].issue 核对当前轮次，结果不明勿重派。");
    }
    if count("total") == 0 {
        return Some("用 item_create 添加事项。");
    }
    if count("pending") + count("active") > 0 {
        // A queued assignment can still have a pending item.
        return (count("pending") > 0 && task["pending_count"] == 0).then_some(ASSIGN);
    }
    if task["conclusion"].is_string()
        && task["activities"][0]["kind"] == "task_start"
        && task["activities"][0]["id"] == task["activity_cursor"]
    {
        return Some("返工用 item_update 重开原事项，扩展范围用 item_create。");
    }
    if count("completed") == 0 {
        return Some("事项已全部取消，请核对是否取消任务。");
    }
    Some(
        if task["development"]
            .as_array()
            .is_some_and(|v| v.iter().any(|b| b["owned"] == true))
        {
            "按原场景验收，只暂存本轮成果。task_close 会自动提交并交付。"
        } else {
            "整体验收后用 task_close 交付。"
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lead_sees_task_guidance_and_receipts_keep_operation_hints() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let args = json!({"title":"合作","project_ids":["q"],"items":[{"title":"实现"}]});
        let create = || write(&db, Some("x"), "task_create", &args, "create").unwrap();
        let created = create();
        assert_eq!(created["hint"], ASSIGN);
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
        assert_eq!(order["hint"], QUEUED);
        assert!(get(Some("x")).get("hint").is_none());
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
        assert!(reviewed.get("hint").is_none());
        assert!(get(Some("x"))["hint"]
            .as_str()
            .unwrap()
            .contains("task_close"));
        let closed = update(
            "task_close",
            json!({"task_id":id,"version":1,"conclusion":"通过"}),
        );
        assert_eq!(get(Some("x"))["status"], "completed");
        assert!(closed.get("hint").is_none());
        assert_eq!(create(), created);
    }

    #[test]
    fn unresolved_rounds_and_reviews_precede_new_assignments() {
        let mut task = json!({"status":"active","pending_count":0,"counts":{"checks":1,"review":1,"pending":1,"total":4}});
        assert!(next(&task).unwrap().contains("task_stop"));
        task["counts"]["checks"] = 0.into();
        assert!(next(&task).unwrap().contains("task_review"));
        task["counts"]["blocked"] = 1.into();
        assert!(next(&task).unwrap().contains("task_append"));
        task["counts"]["blocked"] = 0.into();
        task["counts"]["review"] = 0.into();
        assert_eq!(next(&task), Some(ASSIGN));
        task["status"] = "paused".into();
        assert_eq!(next(&task), None);
    }
}
