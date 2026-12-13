//! Desktop-managed grants for one project. Store the authority separately
//! from the database so database write access cannot edit the grants file.
use super::home::NoEndingHome;
use crate::{
    agent::{document_hash, write_document},
    domain::Project,
    error::{other, Result},
    storage::Db,
};
use serde::{Deserialize, Serialize};

pub(crate) const DIRECTORY: &str = "project-permissions";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFilePermissions {
    pub vault: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    project_id: String,
    created_at: String,
    #[serde(deserialize_with = "read_grant")]
    permissions: ProjectFilePermissions,
}

// Accept the old shape only on disk. Never promote a partial grant.
fn read_grant<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<ProjectFilePermissions, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum Stored {
        Current(ProjectFilePermissions),
        Previous {
            database: bool,
            agent_archives: bool,
        },
    }
    Ok(match Stored::deserialize(input)? {
        Stored::Current(value) => value,
        Stored::Previous {
            database,
            agent_archives,
        } => ProjectFilePermissions {
            vault: database && agent_archives,
        },
    })
}

// IDs can originate in imported databases. Never interpolate them into paths.
pub(crate) fn filename(project_id: &str) -> String {
    format!("{}.json", document_hash(project_id))
}

fn read(
    home: &NoEndingHome,
    project: &Project,
) -> Result<(ProjectFilePermissions, Option<String>)> {
    let dir = home.data_dir.join(DIRECTORY);
    let name = filename(&project.id);
    #[cfg(not(windows))]
    let document = crate::agent::read_document(&dir, &name)?;
    #[cfg(windows)]
    let document = match crate::platform::file_lock::read_control(&dir.join(name)) {
        Ok(bytes) => {
            let revision = document_hash(&bytes);
            Some((String::from_utf8(bytes).map_err(other)?, revision))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let Some((text, revision)) = document else {
        return Ok((ProjectFilePermissions::default(), None));
    };
    let record: Record =
        serde_json::from_str(&text).map_err(|_| other("项目文件权限记录无效，无法确认权限。"))?;
    let permissions = if record.project_id == project.id && record.created_at == project.created_at
    {
        record.permissions
    } else {
        // Deleted or merged projects never donate permissions to another ID.
        ProjectFilePermissions::default()
    };
    Ok((permissions, Some(revision)))
}

pub(crate) fn load(home: &NoEndingHome, project: &Project) -> Result<ProjectFilePermissions> {
    read(home, project).map(|(permissions, _)| permissions)
}

/// Runtime-only union. Never persist an appointment on the project or
/// surface it as a checked project switch. The terminal has already matched
/// this agent to its own live archive in the caller's SQLite snapshot.
pub(crate) fn for_terminal(
    conn: &rusqlite::Connection,
    home: &NoEndingHome,
    project: &Project,
    agent: Option<uuid::Uuid>,
) -> Result<ProjectFilePermissions> {
    let direct = load(home, project)?;
    match agent {
        Some(id) if !direct.vault && project.visibility == "normal" => {
            crate::agent::position_file_permissions_conn(conn, home, id)
        }
        _ => Ok(direct),
    }
}

pub(crate) fn save(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    expected: ProjectFilePermissions,
    permissions: ProjectFilePermissions,
) -> Result<()> {
    let _lock = crate::agent::lock(home)?;
    let connection = db.write();
    let project = crate::storage::workspace::get_project_conn(&connection, project_id)?
        .ok_or_else(|| other("项目已不存在，请刷新。"))?;
    let root = home.data_dir.join(DIRECTORY);
    let (current, revision) = read(home, &project)?;
    if current != expected {
        return Err(other("项目文件权限已变更，请刷新后重新设置。"));
    }
    if current == permissions {
        return Ok(());
    }
    std::fs::create_dir_all(&root)?;
    #[cfg(windows)]
    let _store = crate::platform::file_lock::pin_store(&root.join(filename(project_id)))?;
    if root.canonicalize()? != home.data_dir.canonicalize()?.join(DIRECTORY)
        || !root.symlink_metadata()?.is_dir()
    {
        return Err(other("项目权限目录不可用。"));
    }
    let text = serde_json::to_string_pretty(&Record {
        project_id: project.id,
        created_at: project.created_at,
        permissions,
    })
    .map_err(other)?;
    write_document(&root, &filename(project_id), revision.as_deref(), &text)
}
