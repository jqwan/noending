//! A shipped value follows updates as long as it still matches its last receipt.
//! Bootstrap hashes are only for workspaces created before receipts existed.
//! Editing shipped documents does not require changing this list.
use super::files::document_hash;
use crate::{error::Result, storage::Db};
use uuid::Uuid;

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Guide,
    Heartbeat,
    Soul,
    MoraSoul,
    Intro,
}
pub(super) use Field::*;

impl Field {
    pub fn name(self) -> &'static str {
        match self {
            Guide => "AGENTS.md",
            Heartbeat => "HEARTBEAT.md",
            Soul | MoraSoul => "SOUL.md",
            // Keep the receipt when the introduction moves to IDENTITY.md.
            Intro => "INTRO.md",
        }
    }

    pub fn key(self, id: Uuid) -> String {
        // A standard SOUL is not an installed Mora SOUL, even if the archive
        // was subsequently designated as the preset agent.
        let key = if self == Soul {
            "standard.SOUL.md"
        } else {
            self.name()
        };
        format!("agent.preset.defaults.{id}.{key}")
    }

    fn legacy(self) -> &'static [&'static str] {
        match self {
            Guide => PREVIOUS_ENTRY_REVISIONS,
            Heartbeat => PREVIOUS_HEARTBEATS,
            Soul => &["0543b9fa99a4a7ce8e17b0d29f21c3db02f60ebfad398827a1106cd7fce8bdd7"],
            MoraSoul => PREVIOUS_MORA_SOULS,
            Intro => PREVIOUS_MORA_INTROS,
        }
    }

    pub fn follows(self, current: &str, installed: Option<&str>) -> bool {
        match installed {
            Some(revisions) => matches(current, revisions),
            None => self.legacy().contains(&current),
        }
    }

    pub fn refresh(
        self,
        db: &Db,
        id: Uuid,
        text: &str,
        desired: &str,
        write: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let key = self.key(id);
        let installed = db.get_setting(&key)?;
        let current = fingerprint(text);
        let desired = fingerprint(desired);
        if current != desired {
            if !self.follows(&current, installed.as_deref()) {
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
}

const PREVIOUS_MORA_SOULS: &[&str] = &[
    "e87225fc61a280c492afedb17919d71d0074c4695a05d4a863995f5ccf3707d1",
    "55aec8583f72a0caa961cefa43260b433a41faef7c95bcc7665d819e0b78b25f",
    "52750952d712e63601a63b0337b14484398cb383be48bfb3de7e5da090a22c92",
];
const PREVIOUS_MORA_INTROS: &[&str] = &[
    "52fc5f3a3017c263e19c631e28b7224b09d8d039555e08d181f04bb293beae10",
    "d8e033dc32cb28f9cebf2c2c0d86c9677006208bab772e63dad4df96630f432f",
    "f37372084b0c2f80a6db9f147a1aab0db3edddd29f7bf099ca1cb23cdb88b6c8",
    "97c21b9a5219a6a76802e9719a794d85b1d36c29cdd336ff012a6dff86462ecd",
    "2c6d95e944c3f485506a29fdeb686674265596d6c62fd5cdc82d32e234e6bd60",
];
const PREVIOUS_HEARTBEATS: &[&str] = &[
    "a5f1634886914357e91c777ee29aa7d8f3682e1f6371b3018cb8274d26c3e8ff",
    "f48426108d5eecd00ed79342de22dd540c6ac87a7955ada5c1e5782e200d06bb",
    "91913e4286acc7b1ffa72971098e0cb5697211e0550ab8f58d15c0ec1d595de5",
];
const PREVIOUS_ENTRY_REVISIONS: &[&str] = &[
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
    use crate::agent::{card, files, AgentTemplateDocuments};
    use std::fs;

    #[test]
    fn new_archive_tracks_successive_releases_without_migrating_contacts_or_user_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = Db::open(&root.join("test.db")).unwrap();
        let id = Uuid::new_v4();
        let documents = AgentTemplateDocuments {
            soul: Some("性格 A\r\n".into()),
            intro: Some("简介 A".into()),
            ..Default::default()
        };
        files::initialize_profile(root, &documents).unwrap();
        card::initialize(root, id, "保留的名字", "简介 A").unwrap();
        db.tx(|tx| files::record_created_defaults(tx, id, &documents, true))
            .unwrap();
        drop(db);
        let db = Db::open(&root.join("test.db")).unwrap();
        let identity = root.join("IDENTITY.md");
        let original = fs::read_to_string(&identity).unwrap().replace(
            "暂无公开会话。",
            "### 日常（默认）\n\n- 会话 ID：`test-session`\n- 分工：日常联络",
        );
        assert!(original.contains("test-session"));
        fs::write(&identity, &original).unwrap();
        let legacy = root.join("INTRO.md");
        for (soul, intro, leftover) in [
            ("性格 B\n", "简介 B", "简介 A"),
            ("性格 C\n", "简介 C", "用户单独编辑的旧文件"),
        ] {
            fs::write(&legacy, leftover).unwrap();
            files::refresh_mora_defaults(&db, id, root, soul, intro).unwrap();
            assert_eq!(fs::read_to_string(root.join("SOUL.md")).unwrap(), soul);
            assert_eq!(
                fs::read_to_string(&identity).unwrap(),
                original.replace("简介 A", intro)
            );
            if leftover == "简介 A" {
                assert!(!legacy.exists());
            } else {
                assert_eq!(fs::read_to_string(&legacy).unwrap(), leftover);
                fs::remove_file(&legacy).unwrap();
            }
        }
        let before = db.write().total_changes();
        files::refresh_mora_defaults(&db, id, root, "性格 C\n", "简介 C").unwrap();
        assert_eq!(db.write().total_changes(), before);

        fs::remove_file(root.join("SOUL.md")).unwrap();
        let cleared = original.replace("简介 A", "");
        fs::write(&identity, &cleared).unwrap();
        files::refresh_mora_defaults(&db, id, root, "性格 D", "简介 D").unwrap();
        assert!(!root.join("SOUL.md").exists());
        assert!(!root.join("INTRO.md").exists());
        assert_eq!(fs::read_to_string(&identity).unwrap(), cleared);
    }

    #[test]
    fn interrupted_default_write_only_accepts_the_old_or_new_revision() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("test.db")).unwrap();
        for current in ["before\r\n", "after", "edited"] {
            let id = Uuid::new_v4();
            Guide
                .refresh(&db, id, "before\n", "before\n", || panic!("no change"))
                .unwrap();
            assert!(Guide
                .refresh(&db, id, "before\n", "after", || Err(crate::error::other(
                    "interrupted"
                )))
                .is_err());
            let mut updated = false;
            Guide
                .refresh(&db, id, current, "next", || {
                    updated = true;
                    Ok(())
                })
                .unwrap();
            assert_eq!(updated, current != "edited");
            if updated {
                assert_eq!(
                    db.get_setting(&Guide.key(id)).unwrap(),
                    Some(fingerprint("next"))
                );
            }
        }
    }

    #[test]
    fn archive_startup_updates_untouched_defaults_but_only_repairs_required_entries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = Db::open(&root.join("test.db")).unwrap();
        let id = Uuid::new_v4();
        for field in [Guide, Heartbeat, Soul] {
            let old = format!("{}\n", field.name());
            db.set_setting(&field.key(id), &fingerprint(&old)).unwrap();
            fs::write(root.join(field.name()), old.replace('\n', "\r\n")).unwrap();
        }
        files::refresh_defaults(&db, id, root, false).unwrap();
        for (field, default) in [
            (Guide, files::STANDARD_ENTRY),
            (Heartbeat, files::STANDARD_HEARTBEAT),
            (Soul, include_str!("templates/SOUL.md")),
        ] {
            assert_eq!(
                fs::read_to_string(root.join(field.name())).unwrap(),
                default
            );
            fs::remove_file(root.join(field.name())).unwrap();
        }
        files::refresh_defaults(&db, id, root, false).unwrap();
        assert!(root.join("AGENTS.md").is_file());
        assert!(root.join("HEARTBEAT.md").is_file());
        assert!(!root.join("SOUL.md").exists());
    }
}
