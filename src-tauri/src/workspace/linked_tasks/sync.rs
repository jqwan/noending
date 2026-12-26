//! Pull-only extension to the authenticated personal mail exchange.
//! The owner retains task state. The receiving device stores just an addressed
//! delivery and its immutable letter, never a replica of a task or its grants.
use super::super::{dispatch, item_worktrees, task_space};
use super::*;
use crate::storage::{new_id, now};
use dispatch::automatic::Selection;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Update {
    pub revision: String,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    worktree_closed: BTreeSet<String>,
    snapshot: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transient_progress: Option<BTreeMap<String, crate::workspace::task_progress::RemoteProgress>>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    directory: Directory,
    orders: Vec<Order>,
    receipts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    verified_stops: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    progress: BTreeMap<String, super::progress::Progress>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Order {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<item_worktrees::Wire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto: Option<Auto>,
    message: String,
    from: String,
    to: String,
    project: String,
    binding: String,
    round: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    supplements: Vec<Supplement>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Auto {
    scope: String,
    tool: String,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    exclude_session_ids: BTreeSet<String>,
}
// If the peer can no longer honour the selection, never re-export this
// round or treat a receipt in the same frame as proof of delivery.
pub(super) fn conflict(c: &Connection, mid: &str, reason: &str) -> Result<bool> {
    dispatch::transitions(
        c,
        "UPDATE dispatches SET
        delivery=CASE WHEN attempted_at IS NULL THEN 'failed' ELSE 'uncertain' END,
        active=(attempted_at IS NOT NULL),reason=?2,proof='peer_conflict',updated_at=?3
        WHERE message_id=?1 AND active=1 AND delivery IN ('queued','uncertain')
        AND proof!='peer_conflict' RETURNING id",
        params![mid, reason, now()],
    )
}

pub(crate) fn invalidate(db: &Db, grant: Option<&str>) -> Result<()> {
    let c = db.write();
    let mut q = c.prepare("SELECT link FROM task_peer_cache WHERE (?1 IS NULL OR grant_id=?1)")?;
    let links = q
        .query_map([grant], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for link in links {
        crate::workspace::task_progress::forget_link(&c, &link);
    }
    c.execute(
        "UPDATE task_peer_cache SET seen=0 WHERE (?1 IS NULL OR grant_id=?1) AND seen!=0",
        [grant],
    )?;
    Ok(())
}

// Ask only about unresolved deliveries on this authenticated link, including
// older records. Bound the header and give older rows a chance on each poll.
const CHECK_LIMIT: usize = 64;
pub(crate) fn stop_checks(db: &Db, grant: &str) -> Result<String> {
    let c = db.read();
    let mut q = c.prepare(
        "SELECT d.message_id FROM dispatches d JOIN task_peer_cache h ON d.workspace_id=h.link
 WHERE h.grant_id=?1 AND d.task_id IS NULL
 AND ((d.stop_verified=0 AND d.delivery IN ('delivered','uncertain'))
 OR EXISTS(SELECT 1 FROM item_worktrees w WHERE w.message_id=d.message_id AND w.finished=0))
 ORDER BY random() LIMIT ?2",
    )?;
    let ids = q
        .query_map(params![grant, CHECK_LIMIT], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids.join(","))
}

fn confirmed_stops(c: &Connection, link: &str, checks: &str) -> Result<BTreeSet<String>> {
    if checks.is_empty() {
        return Ok(BTreeSet::new());
    }
    let ids: Vec<_> = checks.split(',').collect();
    if ids.len() > CHECK_LIMIT || !ids.iter().all(|id| uuid(id)) {
        return Err(denied());
    }
    let mut q = c.prepare(
        "SELECT message_id FROM dispatches WHERE task_id IS NOT NULL
 AND project_id LIKE ?1 AND active=0 AND stop_verified=1
 AND message_id IN (SELECT value FROM json_each(?2))",
    )?;
    let rows = q.query_map(
        params![format!("peer:{link}:%"), serde_json::to_string(&ids)?],
        |r| r.get(0),
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn confirmed_worktrees(c: &Connection, link: &str, checks: &str) -> Result<BTreeSet<String>> {
    if checks.is_empty() {
        return Ok(BTreeSet::new());
    }
    let ids: Vec<_> = checks.split(',').collect();
    if ids.len() > CHECK_LIMIT || ids.iter().any(|id| !uuid(id)) {
        return Err(denied());
    }
    let mut q = c.prepare(
        "SELECT d.message_id FROM dispatches d
        JOIN item_worktrees w ON w.message_id=d.message_id
        JOIN task_items i ON i.id=d.item_id JOIN workstreams t ON t.id=d.task_id
        WHERE d.task_id IS NOT NULL AND d.project_id LIKE ?1 AND w.state='remote'
        AND d.active=0 AND d.stop_verified=1
        AND (d.approved=1 OR i.status='cancelled' OR t.status='cancelled')
        AND d.message_id IN (SELECT value FROM json_each(?2))",
    )?;
    let rows = q.query_map(
        params![format!("peer:{link}:%"), serde_json::to_string(&ids)?],
        |r| r.get(0),
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn export(
    db: &Db,
    link: &str,
    known: &str,
    exclusions: bool,
    checks: &str,
) -> Result<Update> {
    db.tx(|c| export_conn(c, link, known, exclusions, checks))
}
fn export_conn(
    c: &Connection,
    link: &str,
    known: &str,
    exclusions: bool,
    checks: &str,
) -> Result<Update> {
    let modern = known.starts_with("auto.");
    let known = known.strip_prefix("auto.").unwrap_or(known);
    let (subjects, known) = known
        .strip_prefix("subject.")
        .map_or((false, known), |s| (true, s));
    let (supplements, known) = known
        .strip_prefix("append.")
        .map_or((false, known), |s| (true, s));
    let (transient, known) = known
        .strip_prefix("progress1.")
        .map_or((false, known), |s| (true, s));
    let (answers, known) = known
        .strip_prefix("answer1.")
        .map_or((false, known), |s| (true, s));
    let (agent_labels, known) = known
        .strip_prefix("agent1.")
        .map_or((false, known), |s| (true, s));
    let (worktrees, known) = known
        .strip_prefix("isolation1.")
        .map_or((false, known), |s| (true, s));
    // Only opt-in readers can decode the extra fields in strict snapshots.
    let exclusions = modern && exclusions;
    let mut orders = vec![];
    let mut stmt=c.prepare("SELECT d.message_id,d.sender_session_id,target_session_id,project_id,native_id,round,m.body,task_id,d.selection IS NOT NULL,d.selection,json_extract(m.headers,'$.subject'),json_extract(m.headers,'$.supplements') FROM dispatches d
 JOIN mailbox_messages m ON m.id=d.message_id AND m.reply_to IS NULL

 WHERE active=1 AND EXISTS(SELECT 1 FROM workstreams w WHERE w.id=d.task_id AND w.status='active')
 AND project_id LIKE ? AND delivery IN ('queued','delivered','uncertain')
 AND proof!='peer_conflict' ORDER BY message_id")?;
    let mut rows = stmt.query([format!("peer:{link}:%")])?;
    while let Some(r) = rows.next()? {
        let from: String = r.get(1)?;
        let task: String = r.get(7)?;
        let target: String = r.get(2)?;
        let project: String = r.get(3)?;
        let automatic: bool = r.get(8)?;
        if !task_space::can_manage_task_conn(c, &from, &task)?
            || (automatic && linked(c, &task, &project).is_err())
            || !Db::get_session_conn(c, &from)?.is_some_and(|s| {
                crate::packages::official::enabled_conn(c, s.agent).unwrap_or(false)
            })
        {
            continue;
        }
        let (l, to) = if automatic {
            (link, "")
        } else {
            parts(&target)?
        };
        let p = project
            .strip_prefix(&format!("peer:{link}:"))
            .ok_or_else(denied)?;
        if l != link || !uuid(&from) || ((automatic || !p.is_empty()) && !uuid(p)) {
            continue;
        }
        let mid: String = r.get(0)?;
        let worktree = item_worktrees::outgoing(c, &mid)?;
        if worktree.is_some() && !worktrees {
            conflict(c, &mid, "对端不支持隔离派工，请升级两端并核实原调度")?;
            continue;
        }
        let auto = if automatic {
            let selection: Selection = r.get(9)?;
            if !exclusions && !selection.exclude_session_ids.is_empty() {
                // A peer changing capability must not leave peer_waiting exempt
                // from timeout, or turn a constrained order into ordinary work.
                conflict(
                    c,
                    &r.get::<_, String>(0)?,
                    "对端不支持独立复核，请核实原调度",
                )?;
                continue;
            }
            if !modern {
                continue;
            }
            Some(Auto {
                scope: task,
                tool: selection.tool,
                exclude_session_ids: selection.exclude_session_ids,
            })
        } else {
            None
        };
        orders.push(Order {
            worktree,
            auto,
            message: r.get(0)?,
            from,
            to: to.into(),
            project: p.into(),
            binding: r.get(4)?,
            round: r.get(5)?,
            body: r.get(6)?,
            supplements: if supplements {
                let mut items:Vec<Supplement>=r.get::<_, Option<String>>(11)?
                    .map(|s| serde_json::from_str(&s))
                    .transpose()?
                    .unwrap_or_default();
                for s in &mut items {
                    if !answers { s.created_at=None; }
                    if let Some(id)=&s.answer_to {
                        if !answers {return Err(other("对端暂不支持求助答复"));}
                        // The worker knows the original remote question ID.
                        s.answer_to=Some(c.query_row("SELECT remote_id FROM mailbox_messages WHERE id=? AND peer_id=? AND reply_to=? AND feedback='blocked'",params![id,link,r.get::<_,String>(0)?],|row|row.get(0))?);
                    }
                }
                items
            } else {
                vec![]
            },
            subject: if subjects { r.get(10)? } else { None },
        });
    }
    drop(rows);
    for order in &orders {
        c.execute("UPDATE dispatches SET attempted_at=?2,updated_at=?2,reason='已交给个人互联，等待对端确认' WHERE message_id=?1 AND attempted_at IS NULL",params![order.message,now()])?;
    }
    let mut stmt=c.prepare("SELECT message_id,delivery FROM dispatches WHERE task_id IS NULL AND workspace_id=? AND closure IS NULL AND delivery IN ('delivered','failed','revoked','uncertain')")?;
    let receipts = stmt
        .query_map([link], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut directory = directory(c)?;
    if !agent_labels {
        for project in directory.projects.values_mut() {
            project.is_agent = false;
        }
    }
    directory.automatic = modern;
    directory.session_exclusions = exclusions;
    directory.supplements = supplements;
    directory.answers = answers;
    directory.isolated_worktrees = worktrees;
    let data = Snapshot {
        directory,
        progress: if modern {
            super::progress::export(c, link, answers)?
        } else {
            BTreeMap::new()
        },
        orders,
        receipts,
        verified_stops: confirmed_stops(c, link, checks)?,
    };
    let revision = hash(&serde_json::to_string(&data)?);
    Ok(Update {
        worktree_closed: if worktrees {
            confirmed_worktrees(c, link, checks)?
        } else {
            BTreeSet::new()
        },
        transient_progress: if transient {
            Some(crate::workspace::task_progress::export_conn(c, link)?)
        } else {
            None
        },
        snapshot: (revision != known).then_some(data),
        revision,
    })
}

fn receive(c: &Connection, link: &str, order: &Order, local: &Directory) -> Result<bool> {
    let Order {
        auto,
        message,
        from,
        to,
        project,
        binding: anchor,
        round,
        subject,
        body,
        ..
    } = order;
    if ![message, from].iter().all(|id| uuid(id))
        || ((auto.is_some() || !project.is_empty()) && !uuid(project))
        || (auto.is_none() && !uuid(to))
        || *round <= 0
        || subject
            .as_ref()
            .is_some_and(|s| s.len() > 4096 || s.chars().any(char::is_control))
        || !dispatch::valid_body(body)
    {
        return Err(denied());
    }
    // A locally issued message ID, a replay against another device or an old
    // tombstone is never overwritten. This also preserves an answered round.
    if c.query_row("SELECT EXISTS(SELECT 1 FROM dispatches WHERE message_id=?1 UNION ALL SELECT 1 FROM mailbox_messages WHERE id=?1)",[message],|r|r.get::<_,bool>(0))? {
        // A replay may not add, remove or replace the isolation contract.
        let saved: Option<String> = c.query_row(
            "SELECT json_extract(m.headers,'$.worktree') FROM dispatches d
             JOIN mailbox_messages m ON m.id=d.message_id
             WHERE d.message_id=?1 AND d.task_id IS NULL AND d.workspace_id=?2",
            params![message, link], |r| r.get(0)).optional()?.flatten();
        let saved: Option<item_worktrees::Wire> = saved
            .map(|raw| serde_json::from_str(&raw)).transpose()?;
        if saved != order.worktree { return Err(denied()); }
        return Ok(false)
    }
    let sender = format!("peer:{link}:{from}");
    if let Some(auto) = auto {
        if !to.is_empty()
            || !uuid(&auto.scope)
            || auto.exclude_session_ids.iter().any(|id| !uuid(id))
            || !matches!(
                auto.tool.as_str(),
                "" | "codex" | "claude_code" | "pi" | "antigravity"
            )
        {
            return Err(denied());
        }
        let id = new_id();
        let valid = local.projects.contains_key(project);
        if !valid && order.worktree.is_some() {
            return Err(denied());
        }
        if valid {
            dispatch::insert_instruction(
                c,
                message,
                None,
                &sender,
                body,
                Some(link),
                subject.as_deref(),
            )?;
        }
        let selection = Selection {
            tool: auto.tool.clone(),
            exclude_session_ids: auto.exclude_session_ids.clone(),
            remote_task_id: Some(auto.scope.clone()),
            ..Default::default()
        };
        c.execute("INSERT INTO dispatches(id,round,workspace_id,sender_session_id,target_session_id,project_id,native_id,tool,path_id,message_id,delivery,active,created_at,updated_at,selection)
        VALUES(?1,?2,?3,?4,'',?5,'','','',?6,?7,?8,?9,?9,?10)", params![id,round,link,sender,project,message,if valid{"queued"}else{"failed"},valid,now(),selection.encode()?])?;
        if valid {
            receive_worktree(c, link, order)?;
        }
        return Ok(true);
    }
    let target = local
        .sessions
        .get(to)
        .filter(|s| s.project == *project && s.binding == *anchor);
    // Freeze the actual local project and path, including unbound sessions.
    // These values never leave the worker's device.
    let accepted = target.is_some();
    if !accepted && order.worktree.is_some() {
        return Err(denied());
    }
    let (project, tool, native, path) = if accepted {
        dispatch::explicit_target(c, to)?
    } else {
        Default::default()
    };
    let stamp = now();
    if accepted {
        dispatch::insert_instruction(
            c,
            message,
            Some(to),
            &sender,
            body,
            Some(link),
            subject.as_deref(),
        )?;
    }
    c.execute("INSERT INTO dispatches(id,round,workspace_id,sender_session_id,target_session_id,project_id,native_id,tool,path_id,message_id,delivery,active,created_at,updated_at)
 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?13)",
 params![new_id(),round,link,sender,to,project,native,tool,path,message,if accepted{"queued"}else{"failed"},accepted,stamp])?;
    if accepted {
        receive_worktree(c, link, order)?;
    }
    Ok(true)
}

fn receive_worktree(c: &Connection, link: &str, order: &Order) -> Result<()> {
    if let Some(wire) = &order.worktree {
        item_worktrees::incoming(c, &order.message, link, wire)?;
        c.execute("UPDATE mailbox_messages SET headers=json_set(coalesce(headers,'{}'),'$.worktree',json(?2)) WHERE id=?1",
            params![order.message,serde_json::to_string(wire)?])?;
    }
    Ok(())
}

fn receive_supplements(c: &Connection, link: &str, order: &Order) -> Result<bool> {
    if order.supplements.is_empty() {
        return Ok(false);
    }
    let sender = format!("peer:{link}:{}", order.from);
    let Some(to)=c.query_row("SELECT d.target_session_id FROM dispatches d
         JOIN mailbox_messages m ON m.id=d.message_id
        JOIN remote_mail_links l ON l.peer_id=m.peer_id AND l.namespace='personal-mail' AND l.remote_epoch=m.remote_epoch
        WHERE d.message_id=? AND d.workspace_id=? AND d.sender_session_id=? AND d.round=?
        AND d.task_id IS NULL AND d.accepted_at IS NOT NULL AND d.active=1 AND m.body=?",
        params![order.message,link,sender,order.round,order.body],|r|r.get::<_,String>(0)).optional()? else { return Ok(false) };
    if !dispatch::valid_instruction(c, &to, &order.message, true)? {
        return Ok(false);
    }
    let mut changed = false;
    for s in &order.supplements {
        if s.to != to
            || !uuid(&s.id)
            || s.answer_to.as_deref().is_some_and(|id| !uuid(id))
            || !dispatch::valid_body(&s.body)
        {
            return Err(denied());
        }
        let replay = c
            .query_row(
                "SELECT recipient_session_id IS ?2 AND sender_session_id=?3
                AND json_extract(headers,'$.supplement_to') IS ?4 AND body=?5
                AND json_extract(headers,'$.answer_to') IS ?6
                FROM mailbox_messages WHERE id=?1",
                params![s.id, to, sender, order.message, s.body, s.answer_to],
                |r| r.get::<_, bool>(0),
            )
            .optional()?;
        match replay {
            Some(true) => continue,
            Some(false) => return Err(denied()),
            None => crate::storage::mailbox::insert_supplement(
                c,
                &s.id,
                &to,
                &sender,
                &s.body,
                Some(link),
                &order.message,
                s.answer_to.as_deref(),
            )?,
        }
        changed = true;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::task_progress;

    #[test]
    fn worktree_replays_cannot_add_remove_or_change_the_original_contract() {
        let temp = tempfile::tempdir().unwrap();
        let db = Db::open(&temp.path().join("test.db")).unwrap();
        let worker = new_id();
        let project = new_id();
        db.write()
            .execute(
                "INSERT INTO projects(id,name,created_at,updated_at) VALUES(?1,'fixture','x','x')",
                [&project],
            )
            .unwrap();
        db.write().execute("INSERT INTO workspace_paths(id,project_id,canonical_path) VALUES(?1,?1,'/synthetic-fixture')", [&project]).unwrap();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path,workspace_path_id) VALUES(?1,'codex',?1,'test','test',?2)", params![worker,project]).unwrap();
        let link = new_id();
        db.write().execute("INSERT INTO remote_mail_links(namespace,peer_id,epoch,remote_epoch,next_seq,through_seq) VALUES('personal-mail',?1,?2,?3,0,0)", params![link,new_id(),new_id()]).unwrap();
        let local = directory(&db.read()).unwrap();
        let wire = item_worktrees::Wire {
            item_id: new_id(),
            base_commit: "1".repeat(40),
            branch: format!("noending/{}", new_id()),
        };
        for isolated in [false, true] {
            let mut order = Order {
                worktree: isolated.then(|| wire.clone()),
                auto: None,
                message: new_id(),
                from: new_id(),
                to: worker.clone(),
                project: project.clone(),
                binding: local.sessions[&worker].binding.clone(),
                round: 1,
                subject: None,
                body: "implement".into(),
                supplements: vec![],
            };
            assert!(db.tx(|c| receive(c, &link, &order, &local)).unwrap());
            assert!(!db.tx(|c| receive(c, &link, &order, &local)).unwrap());
            if isolated {
                // A rework round moves the mutable latest-message pointer;
                // the original immutable letter still authenticates this replay.
                db.write()
                    .execute(
                        "UPDATE item_worktrees SET message_id=?2 WHERE message_id=?1",
                        params![order.message, new_id()],
                    )
                    .unwrap();
                assert!(!db.tx(|c| receive(c, &link, &order, &local)).unwrap());
            }
            for replacement in [
                None,
                Some(item_worktrees::Wire {
                    item_id: new_id(),
                    ..wire.clone()
                }),
            ] {
                if replacement == order.worktree {
                    continue;
                }
                order.worktree = replacement;
                assert!(db.tx(|c| receive(c, &link, &order, &local)).is_err());
                order.worktree = isolated.then(|| wire.clone());
            }
        }
        assert_eq!(
            db.read()
                .query_row("SELECT count(*) FROM dispatches", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
    }

    #[test]
    fn task_progress_imported_worker_exports_only_the_latest_note() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("noending.db")).unwrap();
        let worker = new_id();
        db.write().execute("INSERT INTO sessions(id,agent_tool,root_native_session_id,source_kind,source_path) VALUES(?1,'codex',?1,'test','test')", [&worker]).unwrap();
        let link = new_id();
        db.write().execute("INSERT INTO remote_mail_links(namespace,peer_id,epoch,remote_epoch,next_seq,through_seq) VALUES('personal-mail',?1,?2,?3,0,0)", params![link,new_id(),new_id()]).unwrap();
        let original = new_id();
        let local = directory(&db.read()).unwrap();
        let snapshot = Snapshot {
            directory: Directory::default(),
            orders: vec![Order {
                worktree: None,
                auto: None,
                message: original.clone(),
                from: new_id(),
                to: worker.clone(),
                project: String::new(),
                binding: local.sessions[&worker].binding.clone(),
                round: 1,
                body: "work".into(),
                subject: None,
                supplements: vec![],
            }],
            receipts: BTreeMap::new(),
            verified_stops: BTreeSet::new(),
            progress: BTreeMap::new(),
        };
        let incoming = Update {
            worktree_closed: BTreeSet::new(),
            revision: hash(&serde_json::to_string(&snapshot).unwrap()),
            snapshot: Some(snapshot),
            transient_progress: None,
        };
        assert!(accept(&db, "grant", &link, "peer", incoming).unwrap());
        let d = dispatch::next(&db).unwrap().unwrap();
        dispatch::claim(&db, &d, false).unwrap();
        dispatch::finish(&db, &d.id, "queued", "test").unwrap();
        let batch = crate::mailbox::receive::batch(&db, &worker, &new_id()).unwrap();
        assert_eq!(batch["items"][0]["id"], original);
        task_progress::update(&db, &worker, &d.id, "first transient note", "r1").unwrap();
        task_progress::update(&db, &worker, &d.id, "latest transient note", "r2").unwrap();
        let wire = serde_json::to_value(
            export(&db, &link, "auto.subject.append.progress1.", true, "").unwrap(),
        )
        .unwrap();
        assert!(!wire["snapshot"].to_string().contains("transient note"));
        assert_eq!(wire["transient_progress"].as_object().unwrap().len(), 1);
        assert_eq!(wire["transient_progress"][&original]["session"], worker);
        assert_eq!(wire["transient_progress"][&original]["round"], 1);
        assert_eq!(
            wire["transient_progress"][&original]["progress"]["message"],
            "latest transient note"
        );
        assert!(task_progress::export_conn(&db.read(), &new_id())
            .unwrap()
            .is_empty());
        let old_wire =
            serde_json::to_value(export(&db, &link, "auto.subject.append.", true, "").unwrap())
                .unwrap();
        assert!(old_wire.get("transient_progress").is_none());
        assert_eq!(old_wire["revision"], wire["revision"]);
    }
}

pub(crate) fn accept(db: &Db, grant: &str, link: &str, name: &str, update: Update) -> Result<bool> {
    let Update {
        worktree_closed,
        revision,
        snapshot,
        transient_progress,
    } = update;
    db.tx(|c| {
        let mut changed = accept_conn(c, grant, link, name, revision, snapshot)?;
        if worktree_closed.len() > CHECK_LIMIT || worktree_closed.iter().any(|id| !uuid(id)) {
            return Err(denied());
        }
        for mid in worktree_closed {
            // Missing orders, submitted reports and ordinary stop receipts do
            // not authorize worktree cleanup. Only this owner's final verdict does.
            let id: Option<String> = c.query_row("SELECT d.id FROM dispatches d
                JOIN item_worktrees w ON w.message_id=d.message_id
                WHERE d.message_id=?1 AND d.workspace_id=?2 AND d.task_id IS NULL
                AND d.active=0 AND w.finished=0", params![mid, link], |r| r.get(0)).optional()?;
            if let Some(id) = id {
                c.execute("UPDATE dispatches SET verified_stop='peer_confirmed',updated_at=?2 WHERE id=?1 AND stop_verified=0", params![id,now()])?;
                dispatch::exclude_unaccepted_stop(c, &id)?;
                item_worktrees::finish_peer(c, link, &mid)?;
                changed = true;
            }
        }
        crate::workspace::task_progress::accept_conn(
            c,
            link,
            transient_progress.unwrap_or_default(),
        )?;
        Ok(changed)
    })
}
fn accept_conn(
    c: &Connection,
    grant: &str,
    link: &str,
    name: &str,
    revision: String,
    snapshot: Option<Snapshot>,
) -> Result<bool> {
    if snapshot.is_none() {
        let touched=c.execute("UPDATE task_peer_cache SET seen=unixepoch(),name=?4 WHERE link=?1 AND grant_id=?2 AND revision=?3",params![link,grant,revision,name])?;
        if touched == 0 {
            return Err(denied());
        }
        return Ok(false);
    }
    let data = snapshot.unwrap();
    if hash(&serde_json::to_string(&data)?) != revision {
        return Err(denied());
    }
    let dir = &data.directory;
    if dir
        .projects
        .iter()
        .any(|(id, p)| !uuid(id) || p.name.trim().is_empty() || p.name.len() > 4096)
        || dir.sessions.iter().any(|(id, s)| {
            !uuid(id)
                || (!s.project.is_empty() && !dir.projects.contains_key(&s.project))
                || s.binding.len() != 64
                || !matches!(
                    s.tool.as_str(),
                    "codex" | "pi" | "claude_code" | "antigravity"
                )
        })
    {
        return Err(denied());
    }
    c.execute("INSERT OR REPLACE INTO task_peer_cache(link,grant_id,name,seen,revision,directory) VALUES(?,?,?,unixepoch(),?,?)",
 params![link,grant,name,revision,serde_json::to_string(dir)?])?;
    let mut changed = false;
    let active: Vec<_> = data.orders.iter().map(|o| &o.message).collect();
    // Revoke absent orders in the same transaction that admits the next round.
    changed|=c.execute("UPDATE dispatches SET active=0,closure='withdrawn',updated_at=?3,
 delivery=CASE WHEN attempted_at IS NULL THEN 'revoked' WHEN delivery='delivered' THEN delivery ELSE 'uncertain' END
 WHERE task_id IS NULL AND workspace_id=?1 AND closure IS NULL AND message_id NOT IN (SELECT value FROM json_each(?2))",
 params![link,serde_json::to_string(&active)?,now()])?>0;
    // Missing from a snapshot can also mean temporary loss of access. Only
    // the owner can confirm closure, and only for its own inactive orders.
    if !data.verified_stops.is_empty() {
        if data.verified_stops.len() > CHECK_LIMIT
            || data
                .verified_stops
                .iter()
                .any(|id| !uuid(id) || active.contains(&id))
        {
            return Err(denied());
        }
        let mut confirm=c.prepare("UPDATE dispatches SET verified_stop='peer_confirmed',updated_at=?3
 WHERE task_id IS NULL AND workspace_id=?1 AND active=0 AND stop_verified=0 AND delivery IN ('delivered','uncertain')
 AND message_id IN (SELECT value FROM json_each(?2)) RETURNING id")?;
        let confirmed = confirm
            .query_map(
                params![link, serde_json::to_string(&data.verified_stops)?, now()],
                |r| r.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in confirmed {
            dispatch::exclude_unaccepted_stop(c, &id)?;
            changed = true;
        }
    }
    if !data.orders.is_empty() {
        let local = directory(c)?;
        for order in &data.orders {
            changed |= receive(c, link, order, &local)?;
            changed |= receive_supplements(c, link, order)?;
        }
    }
    for (mid, p) in data.progress {
        if current_round(c, link, &mid)? {
            changed |= super::progress::apply(c, link, &mid, p, dir)?;
        }
    }
    for (mid, state) in data.receipts {
        if !uuid(&mid)
            || !matches!(
                state.as_str(),
                "delivered" | "uncertain" | "failed" | "revoked"
            )
        {
            return Err(denied());
        }
        if !current_round(c, link, &mid)? {
            continue;
        }
        changed|=dispatch::transitions(c,"UPDATE dispatches SET delivery=?2,updated_at=?3,
 reason=CASE WHEN ?2='delivered' THEN '' ELSE coalesce(
   nullif(issue,''),
   CASE WHEN ?2='uncertain' THEN '未收到送达确认' ELSE '对端未能投递' END) END,
 proof='个人互联对端投递回执',confirmed_at=CASE WHEN ?2='delivered' THEN ?3 END,
 active=CASE WHEN ?2 IN ('failed','revoked') THEN 0 ELSE active END
 WHERE message_id=?1 AND task_id IS NOT NULL AND project_id LIKE ?4 AND active=1 AND attempted_at IS NOT NULL
 AND proof!='peer_conflict'
 AND delivery IN ('queued','uncertain') AND delivery!=?2 RETURNING id",params![mid,state,now(),format!("peer:{link}:%")])?;
    }
    Ok(changed)
}
