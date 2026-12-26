//! Persistent agent profiles.
//! Each profile owns a registered directory; native sessions reuse the shared
//! launcher, ingestion, project and Skill loading services.
mod contacts;
pub(crate) use contacts::{
    contact_state, project_contacts, valid_contact_directory, ContactProfile, ContactState,
};
mod files;
pub(crate) mod guide_files;
pub(crate) use files::document_hash;
mod models;
mod preset;
mod profiles;
mod templates;
pub use models::*;
pub use profiles::*;
pub use templates::*;

use crate::workspace::home::NoEndingHome;
use std::path::PathBuf;

const ARCHIVE_DIRECTORY_NAME: &str = "agents";

pub fn directory(home: &NoEndingHome) -> PathBuf {
    home.root.join(ARCHIVE_DIRECTORY_NAME)
}

#[cfg(test)]
pub(crate) fn test_profile(
    db: &crate::storage::Db,
    home: &NoEndingHome,
    layer: &crate::workspace::wiring::WorkspaceLayer,
) -> uuid::Uuid {
    create_user_profile(
        db,
        home,
        layer,
        AgentCreate {
            name: "Test agent".into(),
            agents: None,
        },
    )
    .unwrap()
    .0
}
