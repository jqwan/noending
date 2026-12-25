//! Derive one suggestion from the same snapshot as the response. Never include
//! task prose, private messages, or candidate identities in a stored receipt.
use super::*;

// An empty personal task list or a filtered page is not a project-wide duplicate check.
// Keep listing read-only. Only a separate user request to collaborate calls for writes.
pub(super) fn empty_list(args: &Value) -> Option<&'static str> {
    if args["after"].as_u64().unwrap_or(0) != 0
        || args["pending_changes"] == true
        || !args["status"].is_null()
        || args["visibility"] == "archived"
        || !args["dispatch_id"].is_null()
    {
        return None;
    }
    if args["mine"] == true {
        return Some("仅查了我负责的任务。协作查重时去掉 mine。");
    }
    Some("若在发起协作且目标明确，用 task_create 建任务和事项，再用 task_assign 分工。")
}

pub(super) fn after_write(c: &Connection, id: &str, lead: &str, name: &str) -> Result<String> {
    let task = overview(c, id)?;
    let hint = next(&task);
    if name == "task_create" {
        let mut candidates = 0;
        dispatch::visit_targets(c, dispatch::TargetScope::Linked { lead, task: id }, |_| {
            candidates += 1;
            true
        })?;
        if candidates > 0 {
            let scope = if agent_project_for_task(c, id)?.is_some() {
                "本智能体"
            } else {
                "关联的本地普通项目"
            };
            return Ok(format!("{scope}有 {candidates} 个候选会话，{hint}"));
        }
    }
    Ok(hint.into())
}

pub(super) fn next(task: &Value) -> &'static str {
    let count = |key: &str| task["counts"][key].as_u64().unwrap_or_default();
    if count("checks") > 0 {
        return "先核实原会话是否已停止，确认后用 task_stop 记录依据，避免重复投递。";
    }
    match task["status"].as_str() {
        Some("paused") => return "任务已暂停，继续时用 task_update 恢复。",
        Some("completed") => return "任务已交付。",
        Some("cancelled") => return "任务已取消。",
        Some("active") => {}
        _ => return "确认任务范围后用 task_update 启动。",
    }
    if count("blocked") > 0 {
        return "用 mailbox_reply 答复求助信，协调受阻事项。";
    }
    if count("review") > 0 {
        return "用 task_review 传正式送验信的 reply_id 验收或打回。";
    }
    if count("total") == 0 {
        return "用 item_create 添加可独立验收的事项。";
    }
    let pending = task["pending_count"].as_u64().unwrap_or_default();
    if pending > 0 && pending >= count("pending") + count("active") {
        return "等待回信或异常通知，久无反馈再用 task_get 核对。";
    }
    if count("pending") > 0 {
        if task["projects"]
            .as_array()
            .is_some_and(|projects| projects.iter().any(|p| p["is_agent"] == true))
        {
            return "用 task_assign 传 instruction 和本项目 project_id 分给其他分身，或用 session_id 指定执行会话。";
        }
        return "用 task_assign 传 instruction 和 project_id 自动分工，或用 task_targets 查指定会话。";
    }
    if count("active") > 0 {
        return "自办完成用 item_update 传 revision 和 status=completed。";
    }
    if count("completed") > 0 {
        return "整体验收通过后用 task_close 提交交付结论。";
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
        assert_eq!(create(), created);
    }

    #[test]
    fn unresolved_rounds_and_reviews_precede_new_assignments() {
        let mut task = json!({"status":"active","project_ids":["p"],"counts":{"checks":1,"replies":1,"review":1,"pending":1,"total":4}});
        assert!(next(&task).contains("task_stop"));
        task["counts"]["checks"] = 0.into();
        assert!(next(&task).contains("task_review"));
        task["counts"]["blocked"] = 1.into();
        assert!(next(&task).contains("受阻"));
        task["counts"]["blocked"] = 0.into();
        task["counts"]["replies"] = 0.into();
        task["counts"]["review"] = 0.into();
        assert!(next(&task).contains("task_assign"));
        task["status"] = "paused".into();
        assert!(!next(&task).contains("task_assign"));
        task["status"] = "active".into();
        task["projects"] = json!([{"id":"p","is_agent":true}]);
        assert!(next(&task).contains("分身"));
    }
}
