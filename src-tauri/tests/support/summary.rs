pub fn seed_summary(
    db: &noending_lib::storage::Db,
    id: &str,
    revision: i64,
    summary: noending_lib::domain::Summary,
) -> noending_lib::error::Result<noending_lib::domain::Summary> {
    let summary = summary.resolve_ids()?;
    let generation = db.get_session_ingest_state(id)?.0;
    let conn = db.write();
    conn.execute("INSERT INTO session_contexts(session_id,summary,revision,ingest_generation,updated_at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(session_id) DO UPDATE SET summary=?2,revision=?3",rusqlite::params![id,summary,revision,generation,noending_lib::storage::now()])?;
    Ok(summary)
}
