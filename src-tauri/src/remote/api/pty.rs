//! Authorized desktop mirror of an existing terminal. Never forward launch
//! settings, private process metadata or terminal registry credentials.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    identity_revision: u64,
    input_revision: u64,
    data: String,
    binary: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Management {
    identity_revision: u64,
    input_revision: u64,
    managed: bool,
    draft_revision: Option<u64>,
}

fn check_session(db: &Db, session: Option<&str>) -> CliResult<()> {
    if let Some(id) = session {
        active_session(db, id)?;
    }
    Ok(())
}

pub(super) fn read(
    db: &Db,
    registry: &TerminalRegistry,
    id: &str,
    expected_session: Option<&str>,
    q: &HashMap<String, String>,
) -> CliResult<Value> {
    query_allowed(q, &["offset", "identity"])?;
    let offset = query_number(q, "offset", 0, i64::MAX)?.map(|v| v as u64);
    let identity = query_number(q, "identity", 0, i64::MAX)?.map(|v| v as u64);
    if offset.is_some() != identity.is_some() {
        return Err(invalid());
    }
    let state = registry.notification_state(id).map_err(|_| missing())?;
    let current = state.session_id.as_deref();
    if expected_session.is_some_and(|s| Some(s) != current)
        || identity.is_some_and(|i| i != state.identity_revision)
    {
        return Err(err("terminal_changed", "终端身份已变化，请重新打开。"));
    }
    check_session(db, current)?;
    let snapshot = registry.remote_output(id, offset).map_err(|_| missing())?;
    if snapshot.summary.identity_revision != state.identity_revision
        || snapshot.summary.session_id != state.session_id
    {
        return Err(rejected());
    }
    Ok(json!({
        "terminal_id":id,"session_id":current,"live":snapshot.summary.live,
        "cols":snapshot.cols,"rows":snapshot.rows,
        "output_offset":snapshot.output_offset,"scrollback":snapshot.scrollback,
        "identity_revision":state.identity_revision,"input_revision":state.input_revision,
        "managed":state.managed,"writing":state.writing,"waiting":state.waiting,
        "draft_revision":state.draft_revision,"revision":state.revision,"error":null
    }))
}

pub(super) fn control(
    db: &Db,
    registry: &TerminalRegistry,
    id: &str,
    action: &str,
    body: &[u8],
) -> CliResult<Value> {
    let current = registry.notification_state(id).map_err(|_| missing())?;
    check_session(db, current.session_id.as_deref())?;
    match action {
        "input" => {
            let input: Input = decode(body)?;
            if input.data.is_empty() || input.data.len() > 16384 {
                return Err(invalid());
            }
            if input.identity_revision != current.identity_revision
                || input.input_revision != current.input_revision
            {
                return Err(rejected());
            }
            let data = if input.binary {
                input
                    .data
                    .chars()
                    .map(|ch| u8::try_from(ch as u32).map_err(|_| invalid()))
                    .collect::<CliResult<Vec<_>>>()?
            } else {
                input.data.into_bytes()
            };
            registry
                .remote_input(id, &data, input.input_revision, input.identity_revision)
                .map_err(|_| rejected())?;
            Ok(json!({"accepted":true}))
        }
        "managed" => {
            let mode: Management = decode(body)?;
            if mode.identity_revision != current.identity_revision
                || mode.input_revision != current.input_revision
            {
                return Err(rejected());
            }
            let state = registry
                .set_managed_at_revision(
                    db,
                    id,
                    mode.identity_revision,
                    mode.managed,
                    mode.draft_revision,
                    Some(mode.input_revision),
                )
                .map_err(|_| rejected())?;
            Ok(json!({"managed":state.managed}))
        }
        _ => Err(invalid()),
    }
}
