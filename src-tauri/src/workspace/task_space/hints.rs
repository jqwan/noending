//! Derive one suggestion from the same snapshot as the response. Never include
//! task prose, private messages, or candidate identities in a stored receipt.
use super::*;

pub(super) fn after_write(c: &Connection, id: &str, lead: &str, name: &str) -> Result<String> {
    let task = overview(c, id)?;
    let reconcile = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM dispatch_reconcile r JOIN dispatches d
         ON r.original_id=d.message_id WHERE d.task_id=?)",
        [id],
        |r| r.get(0),
    )?;
    let hint = next(&task, reconcile);
    if name == "task_create" {
        // Match task_targets for linked local projects, excluding the lead.
        let candidates: i64 = c.query_row(
            "SELECT count(*) FROM workstream_projects l JOIN projects p ON p.id=l.project_id
             JOIN project_session_membership m ON m.project_id=p.id JOIN sessions s ON s.id=m.session_id
             WHERE l.workstream_id=? AND p.visibility='normal' AND p.id!='noending-system'
             AND NOT EXISTS(SELECT 1 FROM project_agents WHERE project_id=p.id)
             AND s.id!=? AND s.archived_at IS NULL AND trim(s.root_native_session_id)!=''
             AND s.agent_tool IN ('codex','claude_code','pi','antigravity')",
            params![id, lead],
            |r| r.get(0),
        )?;
        if candidates > 0 {
            return Ok(format!("本地有 {candidates} 个候选会话，{hint}"));
        }
    }
    Ok(hint.into())
}

pub(super) fn next(task: &Value, reconcile: bool) -> &'static str {
    let count = |key: &str| task["counts"][key].as_u64().unwrap_or_default();
    if reconcile {
        return "用 task_update 的 reconcile_message_id 逐封关联待核对回信。";
    }
    if count("checks") > 0 {
        return "禁止自动重发，核实原会话已停止后用 task_stop 记录依据。";
    }
    match task["status"].as_str() {
        Some("paused") => return "任务已暂停，确认继续后用 task_update 恢复。",
        Some("completed") => return "任务已交付，无需继续派工。",
        Some("cancelled") => return "任务已取消，无需继续派工。",
        Some("active") => {}
        _ => return "确认任务范围后用 task_update 启动。",
    }
    if count("blocked") > 0 {
        return "先核对受阻回信，协调解决阻碍。确认收尾后可用 task_review 传最新 reply_id 打回。";
    }
    if count("replies") > 0 {
        return "先核对回信，确认收尾后用 task_review 传最新 reply_id 验收或打回。";
    }
    if count("total") == 0 {
        return "用 item_create 添加可独立验收的事项。";
    }
    let pending = task["pending_count"].as_u64().unwrap_or_default();
    if pending > 0 && pending >= count("pending") + count("active") {
        return "等待回信或异常通知，久无反馈再用 task_get 核对，勿重复派工。";
    }
    if count("pending") > 0 {
        if task["project_ids"].as_array().is_some_and(Vec::is_empty) {
            return "用 task_update 关联项目，跨设备先用 task_projects 选项目。";
        }
        return "未派事项默认用 task_assign 传 project_id，需特定上下文才查 task_targets 指定会话。";
    }
    if count("active") > 0 {
        return "自办完成用 task_review 传当前 revision、approved=true 和结论 text，需派工用 task_assign 传关联的 project_id 随机分配。";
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
        let saved = write(
            &db,
            Some("y"),
            "document_save",
            &json!({"task_id":id,"title":"共享","body":"内容","item_ids":[],"summary":"新增"}),
            "save",
        )
        .unwrap();
        assert!(saved.get("hint").is_none());

        let item = &created["items"][0]["item_id"];
        let update = |name, args| write(&db, Some("x"), name, &args, &new_id()).unwrap();
        let order = update(
            "task_assign",
            json!({"task_id":id,"assignments":[{"item_id":item,"session_id":"y"}]}),
        );
        assert_eq!(order["assignments"][0]["round"], 1);
        assert!(order["hint"].as_str().unwrap().contains("等待"));
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        dispatch::finish(&db, &d.id, "delivered", "test").unwrap();
        let reply = db
            .mailbox_reply_local("y", &d.message_id, "private feedback")
            .unwrap();
        let detail = get(Some("x"));
        assert!(detail["hint"].as_str().unwrap().contains("task_review"));
        assert!(!detail.to_string().contains("private feedback"));
        let reviewed = update(
            "task_review",
            json!({"task_id":id,"item_id":item,"reply_id":reply.id,"approved":true,"text":"通过"}),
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
        assert!(next(&task, true).contains("reconcile_message_id"));
        assert!(next(&task, false).contains("禁止自动重发"));
        task["counts"]["checks"] = 0.into();
        assert!(next(&task, false).contains("task_review"));
        task["counts"]["blocked"] = 1.into();
        assert!(next(&task, false).contains("受阻"));
        task["counts"]["blocked"] = 0.into();
        task["counts"]["replies"] = 0.into();
        task["counts"]["review"] = 0.into();
        assert!(next(&task, false).contains("task_assign"));
        task["status"] = "paused".into();
        assert!(!next(&task, false).contains("task_assign"));
        task["status"] = "active".into();
        task["project_ids"] = json!([]);
        assert!(next(&task, false).contains("task_projects"));
        assert!(next(&task, false).contains("task_update"));
    }
}
