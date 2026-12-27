//! User-authored letters share delivery receipts, never a session identity.
use super::*;

fn validate(body: &str, request: &str) -> Result<()> {
    if body.trim().is_empty()
        || body.len() > 16_384
        || request.trim().is_empty()
        || request.len() > 128
    {
        return Err(other(
            "invalid_arguments: 来信正文需非空且不超过16 KiB，并提供有效请求号",
        ));
    }
    Ok(())
}

fn write_user<T>(db: &Db, write: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let mut writer = db.write();
    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let result = write(&tx)?;
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_mail_letters_keep_identity_and_receipts_after_edit_delete_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::workspace::home::NoEndingHome::new(dir.path().to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        db.write().execute_batch("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES('external','codex','external','test','test'),('other','codex','other','test','test')").unwrap();
        let send = |body: &str| db.mailbox_send_user(&home, None, "external", body, "request");
        let (original, fresh) = send("用户原文").unwrap();
        assert!(fresh);
        assert_eq!(original.sender_session_id, "user");
        assert!(!original.reply_required);
        assert!(original.reply_to.is_none() && original.dispatch_id.is_none());
        assert_eq!(db.mailbox_arrivals(0).unwrap().len(), 1);
        let retry = send("用户原文").unwrap();
        assert!(!retry.1);
        assert_eq!(retry.0.id, original.id);
        assert!(send("另一正文")
            .unwrap_err()
            .to_string()
            .contains("request_conflict"));
        assert!(db
            .mailbox_send_user(&home, None, "other", "用户原文", "request")
            .is_err());
        let edited = db
            .mailbox_edit("external", &original.id, 1, "edited")
            .unwrap();
        assert_eq!(send("用户原文").unwrap().0.body, "edited");
        db.mailbox_delete("external", &original.id, edited.revision)
            .unwrap();
        assert_eq!(send("用户原文").unwrap().0.id, original.id);
        assert_eq!(
            db.mailbox_list_latest("external", "all", None, 50)
                .unwrap()
                .total,
            0
        );
        drop(db);
        let db = Db::open(&home.db_path).unwrap();
        assert!(
            !db.mailbox_send_user(&home, None, "external", "用户原文", "request")
                .unwrap()
                .1
        );
        assert_eq!(
            db.mailbox_list_latest("external", "all", None, 50)
                .unwrap()
                .total,
            0
        );
        assert!(db
            .mailbox_send_user(
                &home,
                Some(uuid::Uuid::new_v4()),
                "external",
                "wrong contact",
                "new"
            )
            .is_err());
        for body in [" ", &"a".repeat(16_385)] {
            assert!(db
                .mailbox_send_user(&home, None, "external", body, "new")
                .is_err());
        }
        assert!(db
            .mailbox_send_user(&home, None, "missing", "hello", "new")
            .is_err());
        db.write()
            .execute(
                "UPDATE sessions SET archived_at='now' WHERE id='external'",
                [],
            )
            .unwrap();
        assert!(db
            .mailbox_send_user(&home, None, "external", "hello", "new")
            .is_err());
    }
}

impl Db {
    pub(crate) fn mailbox_send_remote_user(
        &self,
        session: &str,
        body: &str,
        event_key: &str,
    ) -> Result<(String, String, bool)> {
        validate(body, event_key)?;
        write_user(self, |c| {
            if !active_recipient(c, session)? {
                return Err(other("会话已不可用"));
            }
            let incoming = Incoming {
                event: Some(event_key),
                ..Incoming::instruction(Some(session), Some("user"), body, false)
            };
            incoming.save(c, &new_id(), &[event_key.to_owned()])
        })
    }

    #[cfg(test)]
    pub(crate) fn mailbox_send_user(
        &self,
        home: &crate::workspace::home::NoEndingHome,
        expected_agent_id: Option<uuid::Uuid>,
        session: &str,
        body: &str,
        request_id: &str,
    ) -> Result<(MailboxMessage, bool)> {
        self.mailbox_send_user_with_refs(home, expected_agent_id, session, body, request_id, &[])
    }
    pub(crate) fn mailbox_send_user_with_refs(
        &self,
        home: &crate::workspace::home::NoEndingHome,
        expected_agent_id: Option<uuid::Uuid>,
        session: &str,
        body: &str,
        request_id: &str,
        refs: &[MailRef],
    ) -> Result<(MailboxMessage, bool)> {
        validate(body, request_id)?;
        write_user(self, |c| {
            if !active_recipient(c, session)? {
                return Err(other("会话已不可用"));
            }
            if let Some(agent) = expected_agent_id {
                if crate::agent::session_agent_id_conn(c, session)? != Some(agent)
                    || !crate::agent::valid_contact_directory(c, home, session)?
                {
                    return Err(other("该联系会话已变更，请重新选择"));
                }
            }
            super::refs::validate_refs(c, None, refs)?;
            let fields = (!refs.is_empty()).then(|| LetterFields {
                refs: refs.to_vec(),
                ..Default::default()
            });
            let key = format!("user:{request_id}");
            let incoming = Incoming {
                event: Some(&key),
                ..Incoming::instruction(Some(session), Some("user"), body, false)
            };
            let (id, stamp, fresh) = incoming.save_with_fields(
                c,
                &new_id(),
                std::slice::from_ref(&key),
                fields.as_ref(),
            )?;
            let saved = if !fresh
                && !c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM mailbox_messages WHERE id=?)",
                    [&id],
                    |r| r.get::<_, bool>(0),
                )? {
                // A replay acknowledges delivery, never restores deleted mail.
                MailboxMessage {
                    kind: "mail".into(),
                    id,
                    recipient_session_id: session.into(),
                    sender_session_id: "user".into(),
                    sender: None,
                    body: body.into(),
                    created_at: stamp,
                    read_at: None,
                    revision: 1,
                    dispatch_id: None,
                    fields: fields.unwrap_or_default(),
                    replied: false,
                    reply_to: None,
                    peer_id: None,
                    feedback: None,
                    reply_required: false,
                }
            } else {
                message(c, session, &id)?
            };
            Ok((saved, fresh))
        })
    }
}
