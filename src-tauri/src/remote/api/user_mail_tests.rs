use super::*;

#[test]
fn user_mail_remote_delivery_recovers_durable_receipts_and_is_device_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let home = NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('external','codex','external','test','test')").unwrap();
    let device = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();
    let mail = Mail {
        request_id: uuid::Uuid::new_v4().to_string(),
        body: "用户消息".into(),
    };
    let notifications = std::cell::Cell::new(0);
    let result = send_session_mail(&db, &home, &device, "external", &mail, || {
        notifications.set(notifications.get() + 1)
    })
    .unwrap();
    assert_eq!(notifications.get(), 1);
    let id = result["message_id"].as_str().unwrap();
    let stored = db
        .mailbox_list_latest("external", "all", None, 50)
        .unwrap()
        .items
        .remove(0);
    assert_eq!(stored.sender_session_id, "user");
    assert!(!stored.reply_required);
    assert_eq!(stored.id, id);
    assert_eq!(
        send_session_mail(&db, &home, &device, "external", &mail, || panic!(
            "retry notified"
        ))
        .unwrap(),
        result
    );
    assert_eq!(
        safe_receipt(&db, &home, &device, &mail.request_id).unwrap()["response"]["data"],
        result
    );
    assert_eq!(
        safe_receipt(&db, &home, &other, &mail.request_id)
            .unwrap_err()
            .code,
        "not_found"
    );
    let different = Mail {
        request_id: mail.request_id.clone(),
        body: "changed".into(),
    };
    assert_eq!(
        send_session_mail(&db, &home, &device, "external", &different, || {})
            .unwrap_err()
            .code,
        "request_conflict"
    );
    db.mailbox_delete("external", id, 1).unwrap();
    let path = request_path(&home, &device, &mail.request_id).unwrap();
    std::fs::write(&path, b"{").unwrap();
    assert_eq!(
        safe_receipt(&db, &home, &device, &mail.request_id).unwrap()["response"]["data"],
        result
    );
    assert_eq!(
        send_session_mail(&db, &home, &device, "external", &mail, || panic!(
            "restored retry notified"
        ))
        .unwrap(),
        result
    );
    assert_eq!(db.mailbox_unread("external").unwrap(), 0);
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        send_session_mail(&db, &home, &device, "external", &mail, || panic!(
            "missing receipt notified"
        ))
        .unwrap(),
        result
    );
    let another = send_session_mail(&db, &home, &other, "external", &mail, || {}).unwrap();
    assert_ne!(another["message_id"], result["message_id"]);
    assert!(decode::<Mail>(br#"{"request_id":"x","body":"hello","sender":"session"}"#).is_err());
    let unavailable = Mail {
        request_id: uuid::Uuid::new_v4().to_string(),
        body: "hello".into(),
    };
    assert!(
        send_session_mail(&db, &home, &device, "missing", &unavailable, || panic!(
            "invalid notified"
        ))
        .is_err()
    );
    let reserved = Mail {
        request_id: uuid::Uuid::new_v4().to_string(),
        body: "hello".into(),
    };
    write_once(
        &home,
        &device,
        &reserved.request_id,
        &json!(["terminal_message", "external", "hello", "queue"]),
        || Ok(json!({"session_id":"external"})),
    )
    .unwrap();
    assert_eq!(
        send_session_mail(&db, &home, &device, "external", &reserved, || panic!(
            "conflicting operation notified"
        ))
        .unwrap_err()
        .code,
        "request_conflict"
    );
    db.write()
        .execute(
            "UPDATE sessions SET archived_at='now' WHERE id='external'",
            [],
        )
        .unwrap();
    assert!(send_session_mail(
        &db,
        &home,
        &device,
        "external",
        &Mail {
            request_id: uuid::Uuid::new_v4().to_string(),
            body: "late".into()
        },
        || panic!("archived notified")
    )
    .is_err());
}

#[test]
fn external_user_mail_uses_the_unified_inbox_without_a_reply_address() {
    let dir = tempfile::tempdir().unwrap();
    let home =
        crate::workspace::home::NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('external','codex','external','test','test')").unwrap();
    let mail = Mail {
        request_id: uuid::Uuid::new_v4().to_string(),
        body: "【任务派工】只是普通来信".into(),
    };
    let result = send_session_mail(
        &db,
        &home,
        &uuid::Uuid::new_v4().to_string(),
        "external",
        &mail,
        || {},
    )
    .unwrap();
    let id = result["message_id"].as_str().unwrap();
    let received = crate::mailbox::receive::batch(&db, "external", "read-user").unwrap();
    assert_eq!(received["items"][0]["from"], "user");
    assert_eq!(received["items"][0]["type"], "mail");
    assert_eq!(received["items"][0]["reply_required"], false);
    assert!(received.get("hint").is_none());
    assert!(db.mailbox_reply_local("external", id, "reply").is_err());
    assert_eq!(db.mailbox_unread("external").unwrap(), 0);
}
