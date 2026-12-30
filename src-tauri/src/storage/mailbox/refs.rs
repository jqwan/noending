use super::*;
use rmcp::schemars::{self, JsonSchema};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefType {
    Task,
    Item,
    Dispatch,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailRef {
    #[serde(rename = "type")]
    pub kind: RefType,
    pub id: String,
}

pub(crate) fn validate_refs(c: &Connection, actor: Option<&str>, refs: &[MailRef]) -> Result<()> {
    if refs.len() > 32 {
        return Err(other("invalid_arguments: 最多关联32个对象"));
    }
    let mut seen = HashSet::new();
    for r in refs {
        if r.id.is_empty() || !seen.insert((format!("{:?}", r.kind), r.id.clone())) {
            return Err(other("invalid_arguments: 引用无效或重复"));
        }
        let sql = match r.kind {
            RefType::Task => "SELECT id FROM workstreams WHERE id=?",
            RefType::Item => "SELECT i.task_id FROM task_items i JOIN workstreams w ON w.id=i.task_id WHERE i.id=?",
            RefType::Dispatch => {
                "SELECT d.task_id FROM dispatches d JOIN workstreams w ON w.id=d.task_id WHERE d.id=?"
            }
        };
        let task: Option<String> = c.query_row(sql, [&r.id], |row| row.get(0)).optional()?;
        let task = task.ok_or_else(|| other("invalid_arguments: 引用对象不可用"))?;
        if let Some(actor) = actor {
            if !crate::workspace::task_space::can_read_task_conn(c, actor, &task)? {
                return Err(other("permission_denied: 引用对象不可用"));
            }
        }
    }
    Ok(())
}

pub(crate) fn kind(
    fields: &LetterFields,
    from: &str,
    reply: bool,
    dispatch: bool,
    feedback: Option<&str>,
) -> &'static str {
    match feedback {
        Some("blocked") => "help",
        Some("review") => "submission",
        _ if dispatch => "assignment",
        _ if fields.answer_to.is_some() => "answer",
        _ if fields.supplement_to.is_some() => "supplement",
        _ if fields.task_notice => "task_notice",
        _ if fields.task_id.is_some() => "handoff",
        _ if !fields.dispatch_refs.is_empty() => "dispatch_alert",
        _ if fields.upgrade.is_some() => "upgrade",
        _ if from == "system" => "notice",
        _ if reply => "reply",
        _ => "mail",
    }
}

/// Inferred relations are output only; they never alter old receipt digests.
pub(crate) fn projected_refs(
    c: &Connection,
    id: &str,
    fields: &LetterFields,
) -> Result<Vec<MailRef>> {
    let mut refs = fields.refs.clone();
    let mut add = |kind, id: String| {
        let r = MailRef { kind, id };
        if !refs.contains(&r) {
            refs.push(r);
        }
    };
    if let Some(task) = &fields.task_id {
        add(RefType::Task, task.clone());
    }
    for r in &fields.dispatch_refs {
        add(RefType::Task, r.task_id.clone());
        add(RefType::Dispatch, r.dispatch_id.clone());
    }
    // Local ordinary replies retain the original locating context, without
    // copying headers into the immutable reply or trusting a remote namespace.
    let inherited=c.query_row("SELECT o.headers FROM mailbox_messages m JOIN mailbox_messages o ON o.id=m.reply_to WHERE m.id=? AND m.peer_id IS NULL AND o.peer_id IS NULL",[id],|r|LetterFields::read(r,0)).optional()?;
    if let Some(fields) = inherited {
        for r in fields.refs {
            add(r.kind, r.id);
        }
    }
    let original = fields.supplement_to.as_deref().unwrap_or(id);
    let row=c.query_row("SELECT d.id,d.task_id,d.item_id FROM dispatches d WHERE d.message_id=?1 OR d.message_id=(SELECT reply_to FROM mailbox_messages WHERE id=?1) LIMIT 1",[original],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?))).optional()?;
    if let Some((dispatch, task, item)) = row {
        // Imported dispatch IDs have no meaning in the sender's workspace.
        if let Some(task) = task {
            add(RefType::Task, task);
            if let Some(item) = item {
                add(RefType::Item, item);
            }
            add(RefType::Dispatch, dispatch);
        }
    }
    Ok(refs)
}

pub(super) fn destinations(c: &Connection, refs: &[MailRef]) -> Result<Vec<serde_json::Value>> {
    let mut out = Vec::new();
    for reference in refs {
        let sql = match reference.kind {
            RefType::Task => "SELECT id,NULL,title,NULL,NULL FROM workstreams WHERE id=?",
            RefType::Item => {
                "SELECT i.task_id,i.id,i.title,w.title,NULL FROM task_items i
                 JOIN workstreams w ON w.id=i.task_id WHERE i.id=?"
            }
            RefType::Dispatch => {
                "SELECT d.task_id,d.item_id,i.title,w.title,d.round FROM dispatches d
                 JOIN task_items i ON i.id=d.item_id AND i.task_id=d.task_id
                 JOIN workstreams w ON w.id=d.task_id WHERE d.id=?"
            }
        };
        let detail = c
            .prepare_cached(sql)?
            .query_row([&reference.id], |r| {
                let mut detail = serde_json::json!({
                    "type": reference.kind,
                    "id": reference.id,
                    "task_id": r.get::<_, String>(0)?,
                    "item_id": r.get::<_, Option<String>>(1)?,
                    "title": r.get::<_, String>(2)?
                });
                if let Some(title) = r.get::<_, Option<String>>(3)? {
                    detail["task_title"] = title.into();
                }
                if let Some(round) = r.get::<_, Option<i64>>(4)? {
                    detail["round"] = round.into();
                }
                Ok(detail)
            })
            .optional()?;
        if let Some(detail) = detail {
            out.push(detail)
        }
    }
    Ok(out)
}

pub(crate) fn insert_task_notice(
    c: &Connection,
    session: &str,
    event: &str,
    body: &str,
    task: &str,
    item: Option<&str>,
) -> Result<bool> {
    require_session(c, session)?;
    let mut refs = vec![MailRef {
        kind: RefType::Task,
        id: task.into(),
    }];
    if let Some(item) = item {
        let belongs: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_items WHERE id=? AND task_id=?)",
            params![item, task],
            |r| r.get(0),
        )?;
        if !belongs {
            return Err(other("invalid_arguments: 事项不属于该任务"));
        }
        refs.push(MailRef {
            kind: RefType::Item,
            id: item.into(),
        });
    }
    validate_refs(c, None, &refs)?;
    let fields = LetterFields {
        task_notice: true,
        task_id: Some(task.into()),
        refs,
        ..Default::default()
    };
    let (_, fresh) = insert_notice_with_fields(c, session, event, body, Some(&fields))?;
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch::{self, tests::fixture};
    use serde_json::json;

    #[test]
    fn ordinary_refs_are_validated_without_granting_work_authority_and_part_of_dedup() {
        let (_dir, db, _) = fixture();
        let refs = vec![MailRef {
            kind: RefType::Item,
            id: "i".into(),
        }];
        let send = |refs: &[MailRef]| {
            db.mailbox_local_with_refs(
                "s",
                LocalTarget::Session("x", false),
                "ordinary",
                Some("ref-event"),
                refs,
            )
        };
        let (first, fresh) = send(&refs).unwrap();
        assert!(fresh);
        assert!(!send(&refs).unwrap().1);
        assert!(send(&[])
            .unwrap_err()
            .to_string()
            .contains("request_conflict"));
        let id = first["message_id"].as_str().unwrap();
        let stored = db.mailbox_read("x", id).unwrap();
        assert_eq!(stored.kind, "mail");
        assert!(stored.dispatch_id.is_none());
        assert_eq!(stored.fields.refs, refs);
        let card = db.mailbox_card_detail("x", id).unwrap();
        assert_eq!(json!(card)["refs"][0]["task_title"], "T");
        assert_eq!(json!(card.fields)["refs"], json!(refs));
        assert_eq!(
            db.mailbox_list_latest("x", "all", None, 50).unwrap().total,
            1
        );
        let incoming = crate::mailbox::receive::batch(&db, "x", "ref-batch").unwrap();
        assert_eq!(incoming["items"][0]["type"], "mail");
        assert_eq!(incoming["items"][0]["refs"], json!(refs));
        assert_eq!(
            crate::mailbox::receive::batch(&db, "x", "ref-batch").unwrap(),
            incoming
        );
        assert!(db
            .mailbox_local_with_refs(
                "s",
                LocalTarget::Session("x", false),
                "fake",
                None,
                &[MailRef {
                    kind: RefType::Dispatch,
                    id: "missing".into()
                }]
            )
            .is_err());
        assert_eq!(
            db.read()
                .query_row("SELECT count(*) FROM dispatches", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert!(serde_json::from_value::<crate::mailbox::Send>(
            serde_json::json!({"to":"x","message":"fake","type":"assignment"})
        )
        .is_err());
    }

    #[test]
    fn only_local_cards_enrich_the_original_dispatch_refs() {
        let (_dir, db, args) = fixture();
        db.tx(|c| {
            let first = dispatch::change(c, "s", "dispatch_create", &args)?;
            dispatch::change(
                c,
                "s",
                "dispatch_cancel",
                &json!({"task_id":"t","dispatch_id":first["dispatch_id"]}),
            )?;
            dispatch::change(c, "s", "dispatch_create", &args)
        })
        .unwrap();
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        dispatch::verify_submission(&db, &d).unwrap();
        dispatch::finish(&db, &d.id, "delivered", "native").unwrap();

        let card = db.mailbox_card_detail("x", &d.message_id).unwrap();
        assert_eq!(
            json!(card)["refs"],
            json!([
                {"type":"task","id":"t","task_id":"t","item_id":null,"title":"T"},
                {"type":"item","id":"i","task_id":"t","item_id":"i","title":"I","task_title":"T"},
                {"type":"dispatch","id":d.id,"task_id":"t","item_id":"i","title":"I","task_title":"T","round":2}
            ])
        );
        let raw = json!([
            {"type":"task","id":"t"}, {"type":"item","id":"i"}, {"type":"dispatch","id":d.id}
        ]);
        assert_eq!(json!(card.fields)["refs"], raw);
        assert!(db.mailbox_card_detail("y", &d.message_id).is_err());
        let received = crate::mailbox::receive::batch(&db, "x", "dispatch-refs").unwrap();
        assert_eq!(received["items"][0]["id"], d.message_id);
        assert_eq!(received["items"][0]["refs"], raw);
    }

    #[test]
    fn card_filters_before_paging_and_never_consumes_or_releases_work_letters() {
        let (_dir, db, _) = fixture();
        db.tx(|c| insert_task_notice(c, "x", "first", "first notice", "t", None))
            .unwrap();
        db.tx(|c| insert_notice(c, "x", "service", "service notice"))
            .unwrap();
        db.tx(|c| insert_task_notice(c, "x", "next", "next notice", "t", Some("i")))
            .unwrap();
        db.mailbox_local_with_refs(
            "s",
            LocalTarget::Session("x", false),
            "【送验】ordinary",
            None,
            &[MailRef {
                kind: RefType::Item,
                id: "i".into(),
            }],
        )
        .unwrap();
        let list = |filter, cursor| db.mailbox_list_latest("x", filter, cursor, 1).unwrap();
        let task = list("task", None);
        assert_eq!((task.total, task.unread), (4, 4));
        assert_eq!(task.items[0].body, "next notice");
        let older = list("task", Some(task.next_cursor.unwrap()));
        assert_eq!(older.items[0].body, "first notice");
        assert!(older.next_cursor.is_none());
        assert_eq!(list("ordinary", None).items[0].kind, "mail");
        assert_eq!(list("system", None).items[0].kind, "notice");
        assert_eq!(list("all", None).items[0].kind, "mail");
        let msg = &task.items[0];
        assert!(db
            .mailbox_card_detail("x", &msg.id)
            .unwrap()
            .read_at
            .is_none());
        assert!(db
            .mailbox_edit("x", &msg.id, msg.revision, "changed")
            .is_err());
        assert!(db.mailbox_delete("x", &msg.id, msg.revision).is_err());
        assert_eq!(db.mailbox_list("x", "all", None, 10).unwrap().total, 2);
        assert!(db.mailbox_list("x", "task", None, 10).is_err());
        let guest = db.mailbox_card("x", "task", None, 10, false).unwrap();
        assert_eq!((guest.total, guest.unread, guest.items.len()), (2, 2, 0));
        let page = crate::mailbox::receive::batch(&db, "x", "all-letters").unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 4);
        assert!(list("unread", None).items.is_empty());
        assert_eq!(list("task", None).items[0].id, msg.id);
    }

    #[test]
    fn task_notice_deduplicates_and_routes_to_task_channel_with_real_item() {
        let (_dir, db, _) = fixture();
        for _ in 0..2 {
            db.tx(|c| insert_task_notice(c, "x", "task-event", "ready", "t", Some("i")))
                .unwrap();
        }
        let owner = db.mailbox_list_latest("x", "all", None, 50).unwrap();
        assert_eq!((owner.total, owner.unread), (1, 1));
        assert_eq!(owner.items[0].kind, "task_notice");
        assert_eq!(
            db.mailbox_card("x", "all", None, 50, false).unwrap().total,
            0
        );
        assert_eq!(db.mailbox_list("x", "all", None, 50).unwrap().total, 0);
        assert!(db
            .tx(|c| insert_task_notice(c, "x", "bad", "bad", "missing", Some("i")))
            .is_err());
        let page = crate::mailbox::receive::batch(&db, "x", "notice").unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["type"], "task_notice");
        assert_eq!(
            page["items"][0]["refs"],
            serde_json::json!([{"type":"task","id":"t"},{"type":"item","id":"i"}])
        );
        assert_eq!(
            crate::mailbox::receive::batch(&db, "x", "notice").unwrap(),
            page
        );
    }
}
