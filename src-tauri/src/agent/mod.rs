//! Persistent agent profiles.
//! Each profile owns a registered directory; native sessions reuse the shared
//! launcher, ingestion, project and Skill loading services.
mod files;
pub(crate) use files::{document_hash, read_document, write_document};
mod models;
mod profiles;
mod roles;
mod teams;
mod templates;
pub use models::*;
pub use profiles::*;
pub use roles::*;
pub use teams::*;
pub use templates::*;

use crate::workspace::home::NoEndingHome;
use std::path::PathBuf;

const ARCHIVE_DIRECTORY_NAME: &str = "agents";

pub fn directory(home: &NoEndingHome) -> PathBuf {
    home.root.join(ARCHIVE_DIRECTORY_NAME)
}
