use super::*;
use crate::remote::peers::tests::attach_profile;

impl Site {
    fn pull_directory(&self, other: &Self, live: Vec<TerminalSummary>) -> Value {
        let (known, details) = channels(&self.home, false, |all| {
            Ok(all
                .get(&self.device.id)
                .map(|c| (c.revision.clone(), c.detail_revision.clone()))
                .unwrap_or_default())
        })
        .unwrap();
        let raw = outbox(
            &other.db,
            &other.home,
            &other.device.id,
            Some(&self.device.id),
            Some(&known),
            Some((&details, live, false, "")),
        )
        .unwrap();
        assert!(!raw.to_string().contains("PRIVATE"));
        assert!(!raw.to_string().contains("/not-visible"));
        accept(
            &self.db,
            &self.home,
            &self.device,
            serde_json::from_value(raw.clone()).unwrap(),
        )
        .unwrap();
        raw
    }
}

#[test]
fn personal_cards_refresh_without_resending_sessions_and_do_not_confer_authority() {
    let a = Site::new("alpha");
    let b = Site::new("beta");
    let agent = attach_profile(&a.db, &a.home, &a.session);

    let terminal = TerminalSummary {
        terminal_id: new_id(),
        session_id: Some(a.session.clone()),
        identity_revision: 1,
        agent: crate::domain::AgentTool::Codex,
        activity: Default::default(),
        cwd: Some("PRIVATE cwd".into()),
        created_at: now(),
        live: true,
        exit_code: None,
        session_title: Some("PRIVATE terminal".into()),
    };
    let first = b.pull_directory(&a, vec![terminal.clone()]);
    let card = b.routes()["contacts"][0].clone();
    assert_eq!(card["id"], a.session);
    assert_eq!(card["session_id"], a.session);
    assert_eq!(card["agent_id"], agent);
    assert_eq!(card["agent_name"], "Helper");
    assert_eq!(card["title"], "Helper");
    assert!(card.get("specialty").is_none());
    assert!(card.get("roles").is_none());
    assert_eq!(card["tool"], "codex");
    assert_eq!(card["state"], "running");
    assert_eq!(card["last_activity_at"], "2026-12-12T10:00:00Z");
    assert!(card.get("work").is_none());
    let steady = b.pull_directory(&a, vec![terminal.clone()]);
    assert!(steady["agents"].is_null());
    assert!(steady["details"]["entries"].is_null());
    assert_eq!(card, b.routes()["contacts"][0]);
    for (activity, expected) in [
        (crate::terminal::activity::ActivityState::Completed, "idle"),
        (crate::terminal::activity::ActivityState::Failed, "running"),
        (
            crate::terminal::activity::ActivityState::Interrupted,
            "running",
        ),
    ] {
        let mut updated = terminal.clone();
        updated.activity.state = activity;
        b.pull_directory(&a, vec![updated]);
        assert_eq!(b.routes()["contacts"][0]["state"], expected);
    }
    let changed = b.pull_directory(&a, vec![]);
    assert!(changed["agents"].is_null());
    assert_ne!(changed["details"]["revision"], first["details"]["revision"]);
    let next = b.routes()["contacts"][0].clone();
    assert!(next.get("work").is_none());
    assert_eq!(next["state"], "unknown");
    assert_eq!(next["address"], card["address"]);
    a.pull(&b);
    a.send(
        a.routes()["contacts"][0]["address"].as_str().unwrap(),
        false,
    )
    .unwrap();
    b.pull_directory(&a, vec![]);
    let msg = b.read();
    assert_eq!(msg["sender_authority"]["kind"], "remote_session");
    assert!(msg["sender_authority"].get("current_positions").is_none());
    assert!(msg["remote_contact"].get("work").is_none());
    assert!(msg["remote_contact"].get("roles").is_none());
}

#[test]
fn downgraded_revoked_or_unverified_profiles_do_not_reuse_cached_identity() {
    let a = Site::new("alpha");
    let b = Site::new("beta");
    let id = attach_profile(&a.db, &a.home, &a.session);
    let mut raw = b.pull_directory(&a, vec![]);
    assert_eq!(b.routes()["contacts"][0]["agent_id"], id);
    raw["details"]["entries"][&a.session]["prompt"] = json!("PRIVATE prompt");
    assert!(serde_json::from_value::<Packet>(raw).is_err());
    let legacy = outbox(&a.db, &a.home, &a.device.id, Some(&b.device.id), None, None).unwrap();
    assert!(legacy.get("details").is_none());
    assert!(!legacy.to_string().contains("PRIVATE"));
    let mut legacy = serde_json::from_value::<Packet>(legacy).unwrap();
    if let Frame::Sync { ref mut cards, .. } = legacy.frame {
        cards[0].card.title = "PRIVATE old title".into();
    }
    accept(&b.db, &b.home, &b.device, legacy).unwrap();
    let downgraded = b.routes();
    assert!(downgraded["contacts"][0].get("agent_id").is_none());
    assert!(!downgraded.to_string().contains("PRIVATE"));
    b.pull_directory(&a, vec![]);
    assert_eq!(b.routes()["contacts"][0]["agent_id"], id);
    a.db.write()
        .execute("UPDATE sessions SET cwd='unrelated-location'", [])
        .unwrap();
    b.pull_directory(&a, vec![]);
    assert!(b.routes()["contacts"][0].get("agent_id").is_none());
    assert!(b.routes()["contacts"][0].get("agent_name").is_none());
    a.db.write()
        .execute("UPDATE sessions SET archived_at='now'", [])
        .unwrap();
    b.pull_directory(&a, vec![]);
    assert_eq!(b.routes()["contacts"], json!([]));
    prune(&b.home, &[]).unwrap();
    assert!(
        !std::fs::read_to_string(b.home.remote_dir.join("personal-mail.json"))
            .unwrap()
            .contains(&id)
    );
}

#[test]
fn personal_receipts_omit_content_and_resolve_titles_only_while_shared() {
    let a = Site::new("sender");
    let b = Site::new("recipient");
    attach_profile(&b.db, &b.home, &b.session);
    a.pull_directory(&b, vec![]);
    b.pull_directory(&a, vec![]);
    let route = a.routes()["contacts"][0]["address"]
        .as_str()
        .unwrap()
        .to_owned();
    let receipt = a.send(&route, false).unwrap();
    b.pull_directory(&a, vec![]);
    a.pull_directory(&b, vec![]);
    channels(&a.home, false, |all| {
        let saved =
            serde_json::to_value(&storage::history(&a.db, &all[&a.device.id].link, &a.session)?[0])
                .unwrap();
        assert!(saved.get("title").is_none() && saved.get("body").is_none());
        Ok(())
    })
    .unwrap();
    assert_eq!(a.routes()["sent"][0]["title"], "Helper");

    b.db.write()
        .execute(
            "UPDATE sessions SET archived_at=? WHERE id=?",
            [&now(), &b.session],
        )
        .unwrap();
    a.pull_directory(&b, vec![]);
    let after = a.routes();
    assert_eq!(after["contacts"], json!([]));
    assert_eq!(
        after["sent"][0]["title"],
        format!("会话 · {}", &b.session[..8])
    );
    assert_eq!(after["sent"][0]["status"], "delivered");
    assert_eq!(after["sent"][0]["message_id"], receipt["message_id"]);
    assert_eq!(after["sent"][0]["address"], route);
    assert!(!after.to_string().contains("PRIVATE"));
    assert!(a.send(&route, false).is_err());
}
