use super::*;
use serde_json::json;

// An older page carries the same thread ID as the current one. Verify that
// only the shared writable head can bind to the resumed NoEnding session.
pub(super) fn seed_paginated_session(
    db: &Db,
    home: &NoEndingHome,
    original: &Path,
    scope: &FileScope,
    state: &NativeState,
) -> String {
    use crate::terminal::identity::NativeIdentityEvent;
    let cwd = &scope.cwd;
    let agent = AgentTool::Codex;
    let id = crate::storage::new_id();
    let timestamp = "2026-01-02T03:04:05.000Z";
    let message = |ordinal: usize, text: &str| {
        json!({"type":"response_item","timestamp":timestamp,"ordinal":ordinal,
        "payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}})
    };
    let mut history = None;
    let mut paths = Vec::new();
    for (i, text) in ["first-page-text", "second-page-text", "current-page-text"]
        .iter()
        .enumerate()
    {
        let version = if i == 0 {
            id.clone()
        } else {
            crate::storage::new_id()
        };
        let suffix = if i == 0 {
            String::new()
        } else {
            format!("_{version}")
        };
        let path = PathBuf::from(format!(
            "sessions/2026/01/02/rollout-2026-01-02T03-04-0{i}-{id}{suffix}.jsonl"
        ));
        fs::create_dir_all(original.join(&path).parent().unwrap()).unwrap();
        let meta = json!({"type":"session_meta","timestamp":timestamp,"ordinal":i*2,
            "payload":{"id":id,"session_id":id,"cwd":cwd,"timestamp":timestamp,"originator":"codex_cli_rs",
            "cli_version":"0.177.3","source":"cli","model_provider":"offline_fixture",
            "history_mode":"paginated","history_base":history}});
        let mut body = format!("{meta}\n{}\n", message(i * 2 + 1, text));
        history = Some(
            json!({"thread_id":version,"end_ordinal_exclusive":i*2+2,"end_byte_offset":body.len()}),
        );
        if i < 2 {
            body.push_str(&format!("{}\n", message(i * 2 + 2, "discarded-page-text")));
        }
        fs::write(original.join(&path), body).unwrap();
        paths.push(path);
    }
    let stored = db
        .upsert_logical_session(
            agent,
            &id,
            None,
            None,
            cwd.to_str(),
            None,
            None,
            None,
            None,
            "fixture",
            original.join(&paths[2]).to_str().unwrap(),
            &json!({}),
        )
        .unwrap()
        .0;
    seed_session(
        &db.get_session(&stored).unwrap().unwrap(),
        original,
        home,
        &state.tool_home,
    )
    .unwrap();
    let mut identity = RestrictedIdentity::new(state, scope, Some(&stored));
    for (i, path) in paths.iter().enumerate() {
        let event = NativeIdentityEvent {
            native_id: id.clone(),
            cwd: Some(cwd.to_str().unwrap().into()),
            source_path: Some(state.tool_home.join(path).to_str().unwrap().into()),
            source: Some("resume".into()),
            activity: None,
            input: None,
        };
        assert_eq!(
            identity.admit(db, agent, Some(&id), &event).unwrap(),
            i == 2
        );
    }
    id
}

#[test]
fn only_current_page_can_report_a_resumed_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let original = root.join("desktop");
    let cwd = root.join("project");
    fs::create_dir(&cwd).unwrap();
    let scope = FileScope {
        project: "test".into(),
        agent: None,
        cwd: cwd.clone(),
        grants: std::collections::BTreeMap::from([(cwd.clone(), (0, 0))]),
        excluded: BTreeSet::new(),
        archive_root: None,
        own_archives: BTreeSet::new(),
    };
    let home = NoEndingHome::new(root.join("noending").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let db = Db::open(&home.db_path).unwrap();
    let state = stage_at(
        home.root
            .join("terminal-state")
            .join(crate::storage::new_id()),
        AgentTool::Codex,
    );
    let id = seed_paginated_session(&db, &home, &original, &scope, &state);
    let old = db
        .find_session_by_root_native_id(AgentTool::Codex, &id)
        .unwrap()
        .unwrap();
    let native = Path::new(&old.source_path);
    let alias = state
        .tool_home
        .join(native.strip_prefix(&original).unwrap());
    let reindex = || {
        let (stored, is_new) = db
            .upsert_logical_session(
                AgentTool::Codex,
                &id,
                None,
                None,
                cwd.to_str(),
                None,
                None,
                None,
                None,
                "fixture",
                alias.to_str().unwrap(),
                &json!({}),
            )
            .unwrap();
        assert!(!is_new);
        assert_eq!(stored, old.id);
        db.get_session(&stored).unwrap().unwrap().source_path
    };
    assert_eq!(reindex(), old.source_path);
    fs::remove_file(native).unwrap();
    assert_eq!(reindex(), alias.to_str().unwrap());
}
