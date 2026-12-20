use super::*;
use crate::{agent, remote::peers::tests::attach_profile};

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
            Some((&details, live)),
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

fn work(site: &Site, owner: &str) {
    site.db.set_setting(agent::MORA_PRESET_ID, owner).unwrap();
    agent::list_teams(&site.db, &site.home).unwrap();
    let w = site.db.write();
    for (task, visibility, state) in [
        ("PRIVATE1", "normal", "active"),
        ("PRIVATE2", "archived", "active"),
        ("PRIVATE3", "normal", "completed"),
    ] {
        w.execute("INSERT INTO workstreams(id,title,visibility,created_at,updated_at) VALUES(?,'PRIVATE duty',?,'now','now')",[task,visibility]).unwrap();
        w.execute(
            "INSERT INTO task_flow(task_id,status) VALUES(?,?)",
            [task, state],
        )
        .unwrap();
        w.execute("INSERT INTO task_activities(task_id,kind,data,created_at) VALUES(?,'configure',?,'now')",
            [task,&json!({"lead_session_id":site.session,"lead_agent_id":owner}).to_string()]).unwrap();
        for status in [
            "active",
            "blocked",
            "review",
            "completed",
            "cancelled",
            "pending",
        ] {
            let item = new_id();
            w.execute("INSERT INTO task_items(id,task_id,title,created_at,updated_at) VALUES(?,?,'PRIVATE item','now','now')",[&item,task]).unwrap();
            w.execute("INSERT INTO task_item_flow(item_id,status,executor_id,invitee_id,progress) VALUES(?,?,?,?,'PRIVATE progress')",
                rusqlite::params![item,status,(status!="pending").then_some(&site.session),(status=="pending").then_some(&site.session)]).unwrap();
        }
    }
}

#[test]
fn personal_cards_refresh_without_resending_sessions_and_do_not_confer_authority() {
    let a = Site::new("alpha");
    let b = Site::new("beta");
    let agent = attach_profile(&a.db, &a.home, &a.session);
    work(&a, &agent);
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
    assert_eq!(card["specialty"], "故障排查");
    assert_eq!(card["roles"], json!(["chief"]));
    assert_eq!(card["tool"], "codex");
    assert_eq!(card["state"], "running");
    assert_eq!(card["last_activity_at"], "2026-12-12T10:00:00Z");
    assert_eq!(
        card["work"],
        json!({"lead_count":1,"task_count":1,"item_count":3,"active_count":1,"blocked_count":1,"review_count":1})
    );
    let steady = b.pull_directory(&a, vec![terminal]);
    assert!(steady["agents"].is_null());
    assert!(steady["details"]["entries"].is_null());
    assert_eq!(card, b.routes()["contacts"][0]);
    a.db.write()
        .execute("UPDATE workstreams SET visibility='archived'", [])
        .unwrap();
    let changed = b.pull_directory(&a, vec![]);
    assert!(changed["agents"].is_null());
    assert_ne!(changed["details"]["revision"], first["details"]["revision"]);
    let next = b.routes()["contacts"][0].clone();
    assert_eq!(next["work"]["lead_count"], 0);
    assert_eq!(next["work"]["task_count"], 0);
    assert_eq!(next["work"]["item_count"], 0);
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
    assert_eq!(msg["sender_authority"]["current_positions"], json!([]));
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
        !std::fs::read_to_string(b.home.runtime_dir.join("remote/personal-mail.json"))
            .unwrap()
            .contains(&id)
    );
}

#[test]
fn legacy_personal_receipt_never_recovers_the_private_title_after_archive() {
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
    channels(&a.home, true, |all| {
        let saved = &mut all.get_mut(&a.device.id).unwrap().link.sent[0];
        assert_ne!(saved.title, "Helper");
        saved.title = "PRIVATE legacy title".into();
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
