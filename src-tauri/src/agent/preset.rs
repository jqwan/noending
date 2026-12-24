//! A shipped value follows updates as long as it still matches its last receipt.
//! Bootstrap hashes are only for workspaces created before receipts existed.
//! Editing shipped documents does not require changing this list.
use super::files::document_hash;
use crate::{error::Result, storage::Db};
use uuid::Uuid;

/// Receipts, never names, identify the originally installed profile.
pub(super) struct Member {
    pub key: &'static str,
    pub name: &'static str,
    pub template_id: Uuid,
    pub guide: &'static str,
}

pub(super) const MORA: Member = Member {
    key: "mora",
    guide: include_str!("templates/MORA.md"),
    name: "Mora",
    template_id: uuid::uuid!("d1d885db-10e2-43f8-9763-755353ba767f"),
};
pub(super) const MEMBERS: &[Member] = &[MORA];

/// Compare text across LF and CRLF checkouts. Writers still verify the exact
/// revision of the whole file, including line endings and user-owned sections.
pub(super) fn fingerprint(text: &str) -> String {
    if text.contains("\r\n") {
        document_hash(text.replace("\r\n", "\n"))
    } else {
        document_hash(text)
    }
}

/// The current fingerprint may match any recognized revision during adoption
/// or while a previous write is being finalized.
pub(super) fn matches(current: &str, revisions: &str) -> bool {
    revisions.split_whitespace().any(|value| value == current)
}

pub(super) const GUIDE_NAME: &str = "AGENTS.md";

// A display name can change or be shared by several profiles.
pub(super) fn profile_guide(db: &Db, id: Uuid) -> Result<&'static str> {
    let current = db.get_setting(super::profiles::MORA_PRESET_ID)?;
    let original = match current.as_deref() {
        Some(value) if !value.is_empty() => current,
        _ => db.get_setting(super::profiles::PREVIOUS_MORA_PRESET_ID)?,
    };
    Ok(
        if original
            .as_deref()
            .and_then(|value| Uuid::parse_str(value).ok())
            == Some(id)
        {
            MORA.guide
        } else {
            super::files::STANDARD_ENTRY
        },
    )
}

pub(super) fn guide_key(id: Uuid) -> String {
    format!("agent.preset.defaults.{id}.{GUIDE_NAME}")
}

pub(super) fn follows(current: &str, installed: Option<&str>) -> bool {
    match installed {
        Some(revisions) => matches(current, revisions),
        None => PREVIOUS_ENTRY_REVISIONS.contains(&current),
    }
}

pub(super) fn refresh(
    db: &Db,
    id: Uuid,
    text: &str,
    desired: &str,
    write: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let key = guide_key(id);
    let installed = db.get_setting(&key)?;
    let current = fingerprint(text);
    let desired = fingerprint(desired);
    if current != desired {
        if !follows(&current, installed.as_deref()) {
            if installed.is_none() {
                // The legacy field was already customized when first seen.
                db.set_setting(&key, "")?;
            }
            return Ok(());
        }
        // A crash between publishing the document and finalizing its
        // receipt can leave either revision on disk.
        db.set_setting(&key, &format!("{current} {desired}"))?;
        write()?;
    }
    if installed.as_deref() != Some(desired.as_str()) {
        db.set_setting(&key, &desired)?;
    }
    Ok(())
}

const PREVIOUS_ENTRY_REVISIONS: &[&str] = &[
    "35059c651ef572bee05285f3b4da9ca6af9204e1cb2cf2d693a73b5225e59b8e",
    "159233959658706e37ddf7eb3cfa30460f1c9aa1083f6d90cb161717aecf00f6",
    "998a89fd35bd6c295c18c24551c713c1c9eb3e4f5a7bdd6fb4292497ddcab663",
    "64ed4bf273a27751e0112aa34033e140a609136dc99d56051101481b19ccaa76",
    "c51c7e9c6e6ca57b4efbf1f651f52542e174cdaefc94e6fb93dfa61cfbfbc62a",
    "47503a802a5cad0de26513d0614a2b271d9d85c12b167392b47fa4c93270863a",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::files;
    use std::fs;

    #[test]
    fn interrupted_default_write_only_accepts_the_old_or_new_revision() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("test.db")).unwrap();
        for current in ["before\r\n", "after", "edited"] {
            let id = Uuid::new_v4();
            refresh(&db, id, "before\n", "before\n", || panic!("no change")).unwrap();
            assert!(
                refresh(&db, id, "before\n", "after", || Err(crate::error::other(
                    "interrupted"
                )))
                .is_err()
            );
            let mut updated = false;
            refresh(&db, id, current, "next", || {
                updated = true;
                Ok(())
            })
            .unwrap();
            assert_eq!(updated, current != "edited");
            if updated {
                assert_eq!(
                    db.get_setting(&guide_key(id)).unwrap(),
                    Some(fingerprint("next"))
                );
            }
        }
    }

    #[test]
    fn only_the_registered_preset_receives_the_mora_guide() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = Db::open(&root.join("guide.db")).unwrap();
        let id = Uuid::new_v4();
        db.set_setting(super::super::profiles::MORA_PRESET_ID, &id.to_string())
            .unwrap();
        assert_eq!(
            profile_guide(&db, Uuid::new_v4()).unwrap(),
            files::STANDARD_ENTRY
        );
        let path = root.join(GUIDE_NAME);
        fs::write(&path, "previous guide").unwrap();
        db.set_setting(&guide_key(id), &fingerprint("previous guide"))
            .unwrap();
        files::refresh_defaults(&db, id, root).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), MORA.guide);
        fs::write(&path, "personal guide").unwrap();
        files::refresh_defaults(&db, id, root).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "personal guide");
    }

    #[test]
    fn archive_startup_updates_untouched_defaults_but_only_repairs_required_entries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = Db::open(&root.join("test.db")).unwrap();
        let id = Uuid::new_v4();
        let path = root.join(GUIDE_NAME);
        db.set_setting(&guide_key(id), &fingerprint("old\n"))
            .unwrap();
        fs::write(&path, "old\r\n").unwrap();
        files::refresh_defaults(&db, id, root).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), files::STANDARD_ENTRY);
        fs::remove_file(&path).unwrap();
        files::refresh_defaults(&db, id, root).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), files::STANDARD_ENTRY);
        assert!(!root.join("SOUL.md").exists());
    }
}
