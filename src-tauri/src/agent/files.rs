//! The archive files are the source of the content shown in the project.
use super::{AgentFile, AgentPatch, AgentTemplateDocuments, ProjectAgent};
use crate::error::{other, AppError, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

const AGENTS: &str = "AGENTS.md";
const SOUL: &str = "SOUL.md";

const USER: &str = "USER.md";
const INTRO: &str = "INTRO.md";
const IDENTITY: &str = "IDENTITY.md";
const HEARTBEAT: &str = "HEARTBEAT.md";
const CLAUDE: &str = "CLAUDE.md";
const PERSONAL_SPACE: &str = "personal";
const PERSONAL_SPACE_INITIALIZED: &str = ".personal-space-initialized";
pub(super) const STANDARD_ENTRY: &str = include_str!("templates/AGENTS.md");
pub(super) const STANDARD_HEARTBEAT: &str = include_str!("templates/HEARTBEAT.md");
const PREVIOUS_HEARTBEATS: &[&str] = &[
    "f48426108d5eecd00ed79342de22dd540c6ac87a7955ada5c1e5782e200d06bb",
    "91913e4286acc7b1ffa72971098e0cb5697211e0550ab8f58d15c0ec1d595de5",
];
const PREVIOUS_ENTRY_REVISIONS: &[&str] = &[
    "e9068d1a39c62a8f206c52cdd667e40276c9edee64657ed73b5ab37c3b55be54",
    "4baa718541fb5e45f10587e2485e1e4019406d60581eada0f6e311bba8c41eb5",
    "ec9affb72f3ac6cefad50433f5d96270e5b90afcbcd35533f1ae01822c325ac5",
    "21dc8907186a8489f91d15a8c7aaaa97f43285fd76d6b7d6b230ac99dff3e139",
    "df5d484592e2c4efae376c0e199fad1e133b93bf17c35ba2ce694fba6a61aec7",
    "15a61f7f0cfaf81d6ebc2c2d27f4043e6e8dff48f5272691c8efb5c691cfd1f1",
    "36401b348b2e5c109a567505103906610695176eec8ca557ca63060ff8a27f5d",
    "e9760771047e3762a0a08bbe4f87701f45c82f34642573297e05b1f152763dd3",
    "34441463627b5bfe6db45304077b77b6ce46a69bf82cc1a687d5dbdb70dc7175",
    "3f90e2091843d535c93248129c749b6a7b20f94af6c6882095cf6719a6dbc60a",
];
const INTRO_LIMIT: usize = 200;

pub(super) fn read_intro(root: &Path) -> String {
    let document = inspect_document(root, INTRO);
    let text = document.content.trim();
    if text.chars().nth(INTRO_LIMIT).is_some() {
        return text.chars().take(INTRO_LIMIT - 1).chain(['…']).collect();
    }
    document.content
}

pub(super) fn validate_intro(content: &str) -> Result<()> {
    if content.trim().chars().count() > INTRO_LIMIT {
        return Err(other(format!("自我展示不能超过 {INTRO_LIMIT} 字")));
    }
    Ok(())
}

pub(super) fn initialize_profile(root: &Path, documents: &AgentTemplateDocuments) -> Result<()> {
    if let Some(content) = &documents.intro {
        validate_intro(content)?;
        create_document(root, INTRO, content)?;
    }
    if let Some(content) = &documents.user {
        create_document(root, USER, content)?;
    }
    if let Some(content) = &documents.heartbeat {
        create_document(root, HEARTBEAT, content)?;
    }
    initialize(root, documents.agents.as_deref(), documents.soul.as_deref())
}

pub(super) fn ensure_entry_points(root: &Path) -> Result<()> {
    refresh_default(root, AGENTS, PREVIOUS_ENTRY_REVISIONS, STANDARD_ENTRY)?;
    create_entry_points(root, STANDARD_ENTRY)
}

fn create_entry_points(root: &Path, guide: &str) -> Result<()> {
    create_missing_document(root, AGENTS, guide)?;
    create_missing_document(root, CLAUDE, "@AGENTS.md\n")
}

pub(super) fn refresh_mora_defaults(
    db: &crate::storage::Db,
    id: uuid::Uuid,
    root: &Path,
    soul: &str,
    intro: &str,
) -> Result<()> {
    // Bootstrap older installations that did not track their installed defaults.
    refresh_preset_default(
        db,
        id,
        root,
        SOUL,
        soul,
        &[
            "e87225fc61a280c492afedb17919d71d0074c4695a05d4a863995f5ccf3707d1",
            "55aec8583f72a0caa961cefa43260b433a41faef7c95bcc7665d819e0b78b25f",
            "52750952d712e63601a63b0337b14484398cb383be48bfb3de7e5da090a22c92",
        ],
    )?;
    refresh_preset_default(
        db,
        id,
        root,
        INTRO,
        intro,
        &[
            "d8e033dc32cb28f9cebf2c2c0d86c9677006208bab772e63dad4df96630f432f",
            "f37372084b0c2f80a6db9f147a1aab0db3edddd29f7bf099ca1cb23cdb88b6c8",
            "97c21b9a5219a6a76802e9719a794d85b1d36c29cdd336ff012a6dff86462ecd",
            "2c6d95e944c3f485506a29fdeb686674265596d6c62fd5cdc82d32e234e6bd60",
        ],
    )
}

fn refresh_preset_default(
    db: &crate::storage::Db,
    id: uuid::Uuid,
    root: &Path,
    name: &str,
    content: &str,
    legacy: &[&str],
) -> Result<()> {
    let Some((bytes, revision)) = read_document_bytes(root, name)? else {
        return Ok(());
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(());
    };
    let key = format!("agent.preset.defaults.{id}.{name}");
    let installed = db.get_setting(&key)?;
    let current = default_revision(text);
    let desired = default_revision(content);
    if current != desired {
        let known = match installed.as_deref() {
            Some(revisions) => revisions.split_whitespace().any(|value| value == current),
            None => legacy.contains(&current.as_str()),
        };
        if !known {
            return Ok(());
        }
        // Record both revisions before writing. A restart can recover whether
        // it sees the old document or the replacement.
        db.set_setting(&key, &format!("{current} {desired}"))?;
        save_document(root, name, &revision, content)?;
    }
    if installed.as_deref() != Some(desired.as_str()) {
        db.set_setting(&key, &desired)?;
    }
    Ok(())
}

fn default_revision(content: &str) -> String {
    if content.contains("\r\n") {
        document_hash(content.replace("\r\n", "\n"))
    } else {
        document_hash(content)
    }
}

fn refresh_default(root: &Path, name: &str, defaults: &[&str], content: &str) -> Result<()> {
    if let Some((bytes, revision)) = read_document_bytes(root, name)? {
        // Git checkouts can embed shipped defaults with CRLF. Only normalize for
        // default recognition; the write still checks the exact file revision.
        let matches_default = defaults.contains(&revision.as_str())
            || std::str::from_utf8(&bytes)
                .ok()
                .filter(|text| text.contains("\r\n"))
                .is_some_and(|text| defaults.contains(&default_revision(text).as_str()));
        if matches_default {
            save_document(root, name, &revision, content)?;
        }
    }
    Ok(())
}

pub(super) fn seed_heartbeat(root: &Path) -> Result<()> {
    create_missing_document(root, HEARTBEAT, STANDARD_HEARTBEAT)
}

pub(super) fn refresh_heartbeat(root: &Path) -> Result<()> {
    refresh_default(root, HEARTBEAT, PREVIOUS_HEARTBEATS, STANDARD_HEARTBEAT)?;
    seed_heartbeat(root)
}

pub(super) fn is_previous_heartbeat(text: &str) -> bool {
    PREVIOUS_HEARTBEATS.contains(&default_revision(text).as_str())
}

pub(super) fn seed_personal_space(root: &Path) -> Result<()> {
    // Keep provisioning state outside the agent-owned space so removing its
    // files or the whole directory does not trigger a later restore.
    match fs::symlink_metadata(root.join(PERSONAL_SPACE_INITIALIZED)) {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let personal = root.join(PERSONAL_SPACE);
    match fs::create_dir(&personal) {
        Ok(()) => {
            if let Err(error) = create_document(
                &personal,
                "README.md",
                include_str!("templates/personal/README.md"),
            ) {
                let _ = fs::remove_dir(&personal);
                return Err(error.into());
            }
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    Ok(create_document(root, PERSONAL_SPACE_INITIALIZED, "")?)
}

pub(super) fn read_document_bytes(root: &Path, name: &str) -> Result<Option<(Vec<u8>, String)>> {
    let path = root.join(name);
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.is_dir() => return Err(other("智能体档案目录不可用")),
        Ok(_) => {}
    }
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.is_file() => return Err(other(format!("{name} 必须是普通文件"))),
        Ok(_) => {}
    }
    let instructions = fs::read(&path)?;
    let revision = document_hash(&instructions);
    Ok(Some((instructions, revision)))
}

pub(crate) fn read_document(root: &Path, name: &str) -> Result<Option<(String, String)>> {
    read_document_bytes(root, name)?
        .map(|(bytes, revision)| {
            Ok((
                String::from_utf8(bytes)
                    .map_err(|_| other(format!("{name} 不是有效的 UTF-8 文件")))?,
                revision,
            ))
        })
        .transpose()
}

pub fn inspect(root: &Path) -> ProjectAgent {
    ProjectAgent {
        agents: inspect_document(root, AGENTS),
        soul: inspect_document(root, SOUL),
        heartbeat: inspect_document(root, HEARTBEAT),
        user: inspect_document(root, USER),
        intro: inspect_document(root, INTRO),
    }
}

fn inspect_document(root: &Path, name: &str) -> AgentFile {
    match read_document(root, name) {
        Ok(Some((content, revision))) => AgentFile {
            content,
            revision: Some(revision),
            state: "current",
        },
        result => AgentFile {
            content: String::new(),
            revision: None,
            state: if result.is_err() {
                "unavailable"
            } else {
                "missing"
            },
        },
    }
}

pub(super) fn initialize(root: &Path, agents: Option<&str>, soul: Option<&str>) -> Result<()> {
    match agents {
        Some(guide) => create_entry_points(root, guide)?,
        None => ensure_entry_points(root)?,
    }
    create_missing_document(
        root,
        SOUL,
        soul.unwrap_or(include_str!("templates/SOUL.md")),
    )?;
    seed_heartbeat(root)?;
    seed_personal_space(root)
}

pub(super) fn sync_identity(root: &Path, id: &str, name: &str) -> Result<()> {
    let name = name.replace(['\r', '\n'], " ");
    let content = format!("# 身份\n\n- 名称：{name}\n- 智能体 ID：`{id}`\n");
    match read_document(root, IDENTITY)? {
        Some((current, _)) if current == content => Ok(()),
        Some((_, revision)) => save_document(root, IDENTITY, &revision, &content),
        None => Ok(create_document(root, IDENTITY, &content)?),
    }
}

fn create_document(root: &Path, name: &str, content: &str) -> std::io::Result<()> {
    create_document_bytes(root, name, content.as_bytes())
}

fn create_missing_document(root: &Path, name: &str, content: &str) -> Result<()> {
    match create_document(root, name, content) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => Ok(result?),
    }
}

fn create_document_bytes(root: &Path, name: &str, content: &[u8]) -> std::io::Result<()> {
    let path = root.join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(error) = file.write_all(content).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(())
}

pub(crate) fn document_hash(content: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(content))
}

pub(crate) fn write_document(
    root: &Path,
    name: &str,
    previous: Option<&str>,
    content: &str,
) -> Result<()> {
    match previous {
        Some(revision) => save_document(root, name, revision, content),
        None => {
            let temporary = format!(".{name}-{}.tmp", crate::storage::new_id());
            create_document(root, &temporary, content)?;
            let staged = root.join(temporary);
            let result = match fs::hard_link(&staged, root.join(name)) {
                Err(error) if error.kind() == ErrorKind::Unsupported => {
                    create_document(root, name, content)
                }
                result => result,
            };
            let _ = fs::remove_file(staged);
            Ok(result?)
        }
    }
}

pub(super) fn save(root: &Path, revision: Option<&str>, patch: AgentPatch) -> Result<()> {
    let (name, content) = match patch {
        AgentPatch::Agents { content } => (AGENTS, content),
        AgentPatch::Soul { content } => (SOUL, content),
        AgentPatch::Heartbeat { content } => (HEARTBEAT, content),
        AgentPatch::User { content } => (USER, content),
        AgentPatch::Intro { content } => {
            validate_intro(&content)?;
            (INTRO, content)
        }
    };
    match write_document(root, name, revision, &content) {
        Err(AppError::Io(error)) if error.kind() == ErrorKind::AlreadyExists => {
            Err(other(format!("{name} 已变化，请重新读取")))
        }
        result => result,
    }
}

fn save_document(root: &Path, name: &str, revision: &str, content: &str) -> Result<()> {
    let path = root.join(name);
    let temporary = root.join(format!(".{name}-{}.tmp", crate::storage::new_id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::set_permissions(&temporary, fs::symlink_metadata(&path)?.permissions())?;
        crate::platform::file_lock::publish(&temporary, &path, || {
            if !read_document_bytes(root, name)?.is_some_and(|(_, current)| current == revision) {
                return Err(other(format!("{name} 已变化，请重新读取")));
            }
            Ok(())
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
