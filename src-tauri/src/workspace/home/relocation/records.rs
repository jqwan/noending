//! Re-key only paths of registered archives. A historical cwd belongs to a
//! particular native recording and Session, never to the next occupant of a path.
use super::*;
use crate::{
    domain::{AgentTool, Session},
    storage::{self, Db},
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::BTreeSet;

pub(super) fn database(home: &NoEndingHome) -> Result<Connection> {
    real(&home.db_path, false)?;
    let conn = Connection::open_with_flags(&home.db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let app: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if app != storage::DATABASE_APPLICATION_ID {
        return Err(other("迁移副本不是有效的 NoEnding 数据库。"));
    }
    storage::schema::open_or_create(&conn)?;
    Ok(conn)
}

const CWD_KEY: &str = "home.relocation.cwd.";
#[derive(Serialize, Deserialize)]
struct History {
    path_id: String,
    project: String,
    agent: AgentTool,
    native: String,
    names: BTreeSet<String>,
}

impl History {
    fn matches(
        &self,
        path: Option<&String>,
        project: Option<&String>,
        agent: AgentTool,
        native: &str,
    ) -> bool {
        path == Some(&self.path_id)
            && project == Some(&self.project)
            && self.agent == agent
            && self.native == native
    }
}

fn history(conn: &Connection, id: &str) -> Result<Option<History>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key=?1",
            [format!("{CWD_KEY}{id}")],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.map(|text| serde_json::from_str(&text)).transpose()?)
}

pub(crate) fn previous_session_cwds(db: &Db, session: &Session) -> Result<Vec<String>> {
    let Some(old) = history(&db.read(), &session.id)? else {
        return Ok(Vec::new());
    };
    if !old.matches(
        session.workspace_path_id.as_ref(),
        session.project_id.as_ref(),
        session.agent,
        &session.root_native_session_id,
    ) {
        return Ok(Vec::new());
    }
    Ok(old.names.into_iter().collect())
}

pub(crate) fn historical_cwd(
    db: &Db,
    tool: AgentTool,
    native: &str,
    source: &Path,
    cwd: Option<&str>,
) -> Result<Option<String>> {
    let Some(raw) = cwd else {
        return Ok(None);
    };
    let session_id: Option<String> = db
        .read()
        .query_row(
            "SELECT s.id FROM sessions s JOIN settings k ON k.key=?1||s.id
        WHERE s.agent_tool=?2 AND s.root_native_session_id=?3 AND s.cwd!=?4",
            params![CWD_KEY, tool.as_str(), native, raw],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = session_id else {
        return Ok(None);
    };
    let Some(session) = db.get_session(&id)? else {
        return Ok(None);
    };
    if !previous_session_cwds(db, &session)?
        .iter()
        .any(|name| name == raw)
    {
        return Ok(None);
    }
    let old = Path::new(&session.source_path);
    #[cfg(target_os = "macos")]
    let matched = crate::terminal::native_history::same_transcript(old, source);
    #[cfg(not(target_os = "macos"))]
    let matched = old == source;
    if !matched {
        return Err(other("历史工作目录只可用于原会话已核验的转录。"));
    }
    Ok(session.cwd)
}

fn protection(home: &NoEndingHome) -> PathBuf {
    home.data_dir
        .join(crate::workspace::file_permissions::DIRECTORY)
        .join("previous-homes.json")
}
pub(crate) fn previous_homes(home: &NoEndingHome) -> Result<BTreeSet<PathBuf>> {
    let path = protection(home);
    if !exists(&path)? {
        return Ok(BTreeSet::new());
    }
    real(&path, false)?;
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

struct Mapping<'a> {
    from: &'a NoEndingHome,
    staged: &'a NoEndingHome,
    to: &'a NoEndingHome,
    source: PathBuf,
    target: PathBuf,
    archives: BTreeMap<PathBuf, String>,
}

impl Mapping<'_> {
    // Fold only the managed aliases inspected by vault, and only in the old Home.
    fn relative(&self, path: &Path) -> Option<PathBuf> {
        let tail = path
            .strip_prefix(&self.from.root)
            .or_else(|_| path.strip_prefix(&self.source))
            .ok()?;
        if tail
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        let logical = vault::logical(&self.source, &self.source.join(tail));
        Some(logical.strip_prefix(&self.source).ok()?.to_owned())
    }
    fn archive(&self, path: &Path) -> Option<(PathBuf, &str)> {
        let rel = self.relative(path)?;
        self.archives
            .iter()
            .find(|(root, _)| rel.starts_with(root))
            .map(|(_, project)| (rel, project.as_str()))
    }
    fn physical(&self, rel: &Path) -> Result<PathBuf> {
        let staged = vault::physical(&self.staged.root, rel);
        Ok(self
            .target
            .join(staged.strip_prefix(&self.staged.root).map_err(other)?))
    }
    fn source_path(&self, path: &Path) -> Result<Option<PathBuf>> {
        let Some(rel) = self.relative(path) else {
            return Ok(None);
        };
        if !rel.starts_with("terminal-state") && self.archive(path).is_none() {
            return Ok(None);
        }
        let next = self.staged.root.join(&rel);
        if !next.try_exists()? || resolved(&next)? != vault::physical(&self.staged.root, &rel) {
            return Err(other(format!(
                "未能核验迁移后的会话来源：{}",
                path.display()
            )));
        }
        Ok(Some(self.physical(&rel)?))
    }

    fn paths(&self, tx: &Connection) -> Result<()> {
        for row in storage::workspace::list_workspace_paths_conn(tx)? {
            let Some((rel, project)) = self.archive(Path::new(&row.canonical_path)) else {
                continue;
            };
            if row.project_id != project || identity::path_identity(&row.canonical_path) != row.id {
                return Err(other("档案内存在归属冲突的工作目录。"));
            }
            let logical = self.to.root.join(&rel);
            let name = logical.to_str().ok_or_else(|| other("工作目录编码无效"))?;
            let id = identity::path_identity(name);
            let mut st = tx.prepare(
                "SELECT s.id,s.cwd,s.agent_tool,s.root_native_session_id,p.project_id
                 FROM sessions s LEFT JOIN project_session_membership p ON p.session_id=s.id
                 WHERE s.workspace_path_id=?1",
            )?;
            let rows = st
                .query_map([&row.id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // project_agents has ON UPDATE CASCADE. Sessions deliberately have no FK.
            tx.execute(
                "UPDATE workspace_paths SET id=?1,canonical_path=?2 WHERE id=?3",
                params![id, name, row.id],
            )?;
            for (session, cwd, tool, native, membership) in rows {
                if membership.as_deref() != Some(project) {
                    return Err(other("会话项目与档案归属不符，未迁移。"));
                }
                let mut new_cwd = None;
                if let Some(old) = cwd {
                    let Some((cwd_rel, owner)) = self.archive(Path::new(&old)) else {
                        return Err(other("会话目录与登记档案不一致，未迁移。"));
                    };
                    if owner != project || cwd_rel != rel {
                        return Err(other("会话工作目录归属不一致。"));
                    }
                    let agent = serde_json::from_value(tool.into())?;
                    let mut names = history(tx, &session)?
                        .filter(|h| h.matches(Some(&row.id), membership.as_ref(), agent, &native))
                        .map(|h| h.names)
                        .unwrap_or_default();
                    names.insert(old);
                    names.insert(row.canonical_path.clone());
                    names.insert(
                        vault::physical(&self.source, &rel)
                            .to_string_lossy()
                            .into_owned(),
                    );
                    let record = History {
                        path_id: id.clone(),
                        project: project.to_string(),
                        agent,
                        native,
                        names,
                    };
                    tx.execute(
                        "INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)",
                        params![
                            format!("{CWD_KEY}{session}"),
                            serde_json::to_string(&record)?
                        ],
                    )?;
                    new_cwd = Some(name);
                }
                tx.execute(
                    "UPDATE sessions SET workspace_path_id=?1,cwd=?2 WHERE id=?3",
                    params![id, new_cwd, session],
                )?;
                storage::index_session_conn(tx, &session)?;
            }
        }
        for (rel, project) in &self.archives {
            let id = identity::path_identity(&self.to.root.join(rel).to_string_lossy());
            if storage::agent_profiles::path_for_project(tx, project)?.as_ref() != Some(&id) {
                return Err(other("档案登记迁移校验未通过。"));
            }
        }
        Ok(())
    }

    fn sources(&self, tx: &Connection) -> Result<()> {
        for (select, update) in [
            (
                "SELECT id,path FROM ingest_sources",
                "UPDATE ingest_sources SET path=?1 WHERE id=?2",
            ),
            (
                "SELECT id,source_path FROM sessions",
                "UPDATE sessions SET source_path=?1 WHERE id=?2",
            ),
        ] {
            let mut st = tx.prepare(select)?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (id, path) in rows {
                if let Some(new) = self.source_path(Path::new(&path))? {
                    tx.execute(update, params![new.to_string_lossy(), id])?;
                }
            }
        }
        Ok(())
    }
}

fn mailbox(
    tx: &Connection,
    from: &NoEndingHome,
    staged: &NoEndingHome,
    to: &NoEndingHome,
) -> Result<()> {
    let root = staged.root.join("mailbox-images");
    if !root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let folder = entry?.path();
        if !folder.is_dir() {
            continue;
        }
        for image in fs::read_dir(&folder)? {
            let image = image?.path();
            if !image.is_file() {
                continue;
            }
            let rel = image.strip_prefix(&staged.root).map_err(other)?;
            let old = from.root.join(rel);
            let new = to.root.join(rel);
            tx.execute(
                "UPDATE mailbox_messages SET body=replace(body,?1,?2)
                WHERE recipient_session_id=?3 AND instr(body,?1)>0",
                params![
                    old.to_string_lossy(),
                    new.to_string_lossy(),
                    folder.file_name().unwrap().to_string_lossy()
                ],
            )?;
        }
    }
    Ok(())
}

pub(super) fn rebind(
    from: &NoEndingHome,
    staged: &NoEndingHome,
    to: &NoEndingHome,
    _snapshot: &mut files::Snapshot,
) -> Result<()> {
    let mut previous = protected_homes(from)?;
    let source = resolved(&from.root)?;
    let target = resolved(&to.root)?;
    previous.insert(source.clone());
    previous.remove(&target);
    let protected = protection(staged);
    fs::create_dir_all(protected.parent().unwrap())?;
    fs::write(protected, serde_json::to_vec(&previous)?)?;

    let team = crate::agent::relocation_team_revision(from)?;
    if team != crate::agent::relocation_team_revision(staged)? {
        return Err(other("团队配置与原目录不一致，未切换。"));
    }
    let mut conn = database(staged)?;
    if team.is_none()
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE key=?1)",
            [crate::agent::MORA_PRESET_ID],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(other("原工作区缺少已初始化的团队文件，请先核对。"));
    }
    let tx = conn.transaction()?;
    let archives = storage::agent_profiles::registered_agents(&tx, true)?
        .into_iter()
        .map(|row| {
            (
                PathBuf::from("agents").join(row.id.to_string()),
                row.project_id,
            )
        })
        .collect();
    let map = Mapping {
        from,
        staged,
        to,
        source,
        target,
        archives,
    };
    #[cfg(target_os = "macos")]
    map.admissions(&tx, _snapshot)?;
    for project in tx
        .prepare("SELECT id FROM projects")?
        .query_map([], |r| r.get::<_, String>(0))?
    {
        let project = storage::workspace::get_project_conn(&tx, &project?)?
            .ok_or_else(|| other("项目已变化"))?;
        if crate::workspace::file_permissions::load(from, &project)?
            != crate::workspace::file_permissions::load(staged, &project)?
        {
            return Err(other("项目授权未能完整复制。"));
        }
    }
    map.paths(&tx)?;
    map.sources(&tx)?;
    mailbox(&tx, from, staged, to)?;
    let integrity: String = tx.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if integrity != "ok" || tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(other("迁移副本数据库完整性核验未通过。"));
    }
    tx.commit()?;
    conn.close().map_err(|(_, e)| e)?;
    Ok(())
}

#[cfg(target_os = "macos")]
impl Mapping<'_> {
    fn verify_unreported(
        &self,
        tx: &Connection,
        session: &str,
        source: &Path,
        aliases: &[PathBuf],
    ) -> Result<()> {
        use crate::terminal::native_history;
        let invalid = || other("无法确认未完成续接的原始记录或目录归属，未切换。");
        let mut query = tx.prepare(
            "SELECT s.agent_tool,s.root_native_session_id,s.cwd,w.id,w.project_id,w.canonical_path
             FROM sessions s JOIN workspace_paths w ON w.id=s.workspace_path_id
             WHERE s.id=?1 AND s.source_path=?2 AND s.archived_at IS NULL",
        )?;
        let mut rows = query.query(params![session, source.to_string_lossy()])?;
        let row = rows.next()?.ok_or_else(invalid)?;
        let agent: AgentTool = serde_json::from_value(row.get::<_, String>(0)?.into())?;
        let native: String = row.get(1)?;
        let cwd: String = row.get::<_, Option<String>>(2)?.ok_or_else(invalid)?;
        let path: String = row.get(3)?;
        let project: String = row.get(4)?;
        let registered: String = row.get(5)?;
        let physical = Path::new(&registered).canonicalize()?;
        if path != identity::path_identity(&registered)
            || !physical.is_dir()
            || physical != Path::new(&cwd).canonicalize()?
            || self
                .archive(&physical)
                .is_some_and(|(_, owner)| owner != project)
            || !source.is_absolute()
            || source.canonicalize()? != source
            || self.relative(source).is_some_and(|rel| {
                rel.starts_with(".access")
                    || rel.starts_with(vault::NAME)
                    || MIGRATABLE_DIRS.iter().any(|name| rel.starts_with(name))
            })
        {
            return Err(invalid());
        }
        let private = self.from.root.join("terminal-state");
        for alias in aliases {
            let mut rel = alias.strip_prefix(&private).map_err(other)?.components();
            let stage = private.join(rel.next().ok_or_else(invalid)?);
            if !stage.join(".noending-terminal.lock").is_file()
                || exists(&stage.join(".noending-transcript.json"))?
                || !native_history::same_transcript(source, alias)
                || !native_history::is_resume_seed(agent, &native, source, rel.as_path(), &physical)
            {
                return Err(invalid());
            }
        }
        let mut names = history(tx, session)?
            .filter(|h| h.matches(Some(&path), Some(&project), agent, &native))
            .map(|h| h.names)
            .unwrap_or_default();
        names.insert(registered);
        names.insert(physical.to_string_lossy().into_owned());
        native_history::check_header(
            &files::input(source)?,
            agent,
            &native,
            Some(&cwd),
            &names.into_iter().collect::<Vec<_>>(),
        )
    }

    fn admissions(&self, tx: &Connection, snapshot: &mut files::Snapshot) -> Result<()> {
        use crate::terminal::{isolated_transcript, TranscriptAdmission};
        let private = self.source.join("terminal-state");
        let next = self.staged.root.join("terminal-state");
        use std::os::unix::fs::MetadataExt;
        let volume = self.target.metadata()?.dev();
        let mut writable = tx.prepare(
            "SELECT id,source_path FROM sessions WHERE archived_at IS NULL
             AND agent_tool IN ('codex','pi','claude_code')",
        )?;
        let mut rows = writable.query([])?;
        while let Some(row) = rows.next()? {
            let path = PathBuf::from(row.get::<_, String>(1)?);
            if path.extension().is_none_or(|ext| ext != "jsonl")
                || self
                    .relative(&path)
                    .is_some_and(|p| p.starts_with("terminal-state"))
                || self.archive(&path).is_some()
            {
                continue;
            }
            if !path.try_exists()? {
                continue;
            }
            let meta = path.metadata()?;
            if meta.dev() != volume {
                return Err(other("可续接的外部原生会话与目标不在同一磁盘卷，无法共享可写历史。原目录保持有效，请在原生记录所在卷选择空目录。"));
            }
            if let Some(aliases) = snapshot.unreported.remove(&(meta.dev(), meta.ino())) {
                self.verify_unreported(tx, &row.get::<_, String>(0)?, &path, &aliases)?;
                snapshot.watch_external(&path, meta);
            }
        }
        if !snapshot.unreported.is_empty() {
            return Err(other("无法确认共享历史对应的原生会话，未切换。"));
        }
        let mut verified = BTreeSet::new();
        if next.is_dir() {
            for entry in fs::read_dir(&next)? {
                let dir = entry?.path();
                let file = dir.join(".noending-transcript.json");
                if !file.try_exists()? {
                    continue;
                }
                let mut issued: TranscriptAdmission = serde_json::from_slice(&fs::read(&file)?)?;
                let original = private.join(dir.file_name().unwrap());
                if !issued.source.starts_with(original.join("home"))
                    || !original.join(".noending-terminal.lock").is_file()
                {
                    return Err(other("隔离转录不属于已登记的终端。"));
                }
                // Pi may announce an empty terminal before writing a transcript.
                if !issued.source.try_exists()? {
                    fs::remove_file(&file)?;
                    continue;
                }
                let old = isolated_transcript(&private, &issued.source)
                    .ok_or_else(|| other("无法核验原始转录。"))??;
                if old != issued {
                    return Err(other("搬迁期间转录许可发生变化。"));
                }
                let observed = issued.cwd.canonicalize()?;
                if let Some((rel, project)) = self.archive(&issued.cwd) {
                    if issued.project != project || observed != vault::physical(&self.source, &rel)
                    {
                        return Err(other("转录与智能体档案项目不一致。"));
                    }
                    issued.cwd = self.physical(&rel)?;
                } else if observed != issued.cwd {
                    return Err(other("原始转录的工作目录已变更。"));
                }
                let mut bindings = tx.prepare(
                    "SELECT s.agent_tool,s.root_native_session_id,s.cwd,p.project_id,s.id,s.workspace_path_id
                     FROM sessions s LEFT JOIN project_session_membership p ON p.session_id=s.id
                     WHERE s.source_path=?1",
                )?;
                let mut rows = bindings.query([issued.source.to_string_lossy()])?;
                while let Some(row) = rows.next()? {
                    let cwd: Option<String> = row.get(2)?;
                    let project: Option<String> = row.get(3)?;
                    if row.get::<_, String>(0)? != issued.agent.as_str()
                        || row.get::<_, String>(1)? != issued.native_id
                        || project.as_ref() != Some(&issued.project)
                        || cwd
                            .as_deref()
                            .and_then(|p| Path::new(p).canonicalize().ok())
                            != Some(observed.clone())
                    {
                        return Err(other("终端转录和原会话归属不一致。"));
                    }
                    if issued.agent == AgentTool::Pi {
                        let path_id: Option<String> = row.get(5)?;
                        let mut previous = history(tx, &row.get::<_, String>(4)?)?
                            .filter(|h| {
                                h.matches(
                                    path_id.as_ref(),
                                    project.as_ref(),
                                    issued.agent,
                                    &issued.native_id,
                                )
                            })
                            .map(|h| h.names)
                            .unwrap_or_default();
                        previous.insert(observed.to_string_lossy().into_owned());
                        crate::terminal::native_history::check_header(
                            &files::input(&issued.source)?,
                            issued.agent,
                            &issued.native_id,
                            cwd.as_deref(),
                            &previous.into_iter().collect::<Vec<_>>(),
                        )?;
                    }
                }
                verified.insert(issued.source.clone());
                issued.source = self
                    .source_path(&issued.source)?
                    .ok_or_else(|| other("原生转录未随终端移动。"))?;
                fs::write(file, serde_json::to_vec(&issued)?)?;
            }
        }
        let mut st = tx.prepare("SELECT source_path FROM sessions")?;
        for row in st.query_map([], |r| r.get::<_, String>(0))? {
            let path = PathBuf::from(row?);
            if self
                .relative(&path)
                .is_some_and(|p| p.starts_with("terminal-state"))
                && !verified.contains(&path)
            {
                return Err(other("会话缺少终端转录许可，原工作区未切换。"));
            }
        }
        Ok(())
    }
}
