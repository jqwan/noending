//! Persistent agent profiles.
//! Each profile owns a registered directory; native sessions reuse the shared
//! launcher, ingestion, project and Skill loading services.
mod card;
mod files;
#[cfg(not(windows))]
pub(crate) use files::read_document;
pub(crate) use files::{document_hash, write_document};
mod models;
mod preset;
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
