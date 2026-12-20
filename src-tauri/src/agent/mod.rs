//! Persistent agent profiles.
//! Each profile owns a registered directory; native sessions reuse the shared
//! launcher, ingestion, project and Skill loading services.
mod card;
mod contacts;
pub(crate) use contacts::{public_card, valid_contact_directory, ContactProfile};
mod files;
pub(crate) use files::document_hash;
mod models;
mod preset;
mod profiles;
mod rename;
mod roles;
mod teams;
mod templates;
pub use models::*;
pub use profiles::*;
pub(crate) use rename::*;
pub use roles::*;
pub use teams::*;
pub use templates::*;

use crate::workspace::home::NoEndingHome;
use std::path::PathBuf;

const ARCHIVE_DIRECTORY_NAME: &str = "agents";

pub fn directory(home: &NoEndingHome) -> PathBuf {
    home.root.join(ARCHIVE_DIRECTORY_NAME)
}
