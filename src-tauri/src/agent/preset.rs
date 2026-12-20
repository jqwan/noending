//! A shipped value follows updates as long as it still matches its last receipt.
//! Bootstrap hashes are only for workspaces created before receipts existed.
//! Editing shipped documents does not require changing this list.
use super::files::document_hash;
use crate::{error::Result, storage::Db};
use uuid::Uuid;

/// Templates and first-run profiles share a catalogue. Only the saved agent
/// ID links a profile to subsequent releases. Neither the title nor the text
/// of a card confers any appointment.
pub(super) struct Member {
    pub key: &'static str,
    pub name: &'static str,
    pub template_id: Uuid,
    pub specialty: &'static str,
    pub focus: &'static str,
    // Exact public introduction of the original, manually provisioned starter.
    // A matching name alone must never enroll or rewrite an existing agent.
    pub previous_intro: &'static str,
}

impl Member {
    pub fn heartbeat(&self) -> String {
        format!("{}\n{}\n", super::files::STANDARD_HEARTBEAT, self.focus)
    }

    pub fn setting(&self) -> String {
        format!("agent.preset.{}.id", self.key)
    }
}

pub(super) const MORA: Member = Member {
    key: "mora",
    name: "Mora",
    template_id: uuid::uuid!("d1d885db-10e2-43f8-9763-755353ba767f"),
    specialty: "组织协作、需求分析、智能体设计",
    focus: "看一眼手上几件事的交接处。有没有人等着一个决定，或者两边都以为对方会接手？有的话，找当事人把下一步说清。",
    previous_intro: "9de46507f642d1f1dbb5b0b3f2af8a1fbdec95cab0d0c39ab404fd5ecaa1987c",
};

pub(super) const MEMBERS: &[Member] = &[
    MORA,
    Member {
        key: "ned",
        name: "Ned",
        template_id: uuid::uuid!("18de9ee1-e356-4d36-9599-98f39445d5ea"),
        specialty: "软件工程、功能开发、工程交付",
        focus: "回看手头还没交付的改动。有没有做了一半的修复，或者已经改完却还没走过一遍的使用步骤？优先补上影响交付的那一步。",
        previous_intro: "18f7580452513e7cc48f032453109c06806df3622be8619b2d1d47ec7573a10e",
    },
    Member {
        key: "tet",
        name: "Tet",
        template_id: uuid::uuid!("94f7938e-970b-488b-91c5-286579e1e9c0"),
        specialty: "系统架构、技术选型、疑难问题分析",
        focus: "留意已有方案里最影响结果的假设。新证据有没有推翻它？若有，说明会影响哪个决定，以及怎样用一次小实验验证。",
        previous_intro: "e38228711d654f65c4c51e3e7a62d09c810a14c93c51411bfbd54a6ccc6264af",
    },
    Member {
        key: "iris",
        name: "Iris",
        template_id: uuid::uuid!("155ad358-dfdf-45c4-8d35-26edfea9f284"),
        specialty: "产品设计、交互设计、视觉与可用性",
        focus: "从最近的反馈里找一个让人停顿的瞬间。若同一步又让人找不到入口或反复确认，记下当时的目标和具体卡点。",
        previous_intro: "fafa51c9dd9be794e06bdca7ff849b6de5a94a51855abe540d2f7e3f01945323",
    },
    Member {
        key: "quinn",
        name: "Quinn",
        template_id: uuid::uuid!("84552003-3414-4167-be13-93b8f803fab3"),
        specialty: "测试设计、缺陷复现、质量验收",
        focus: "对照约定的验收条件和已有证据。哪一项只在模拟环境通过，哪一个原故障还没复测？先指出最可能影响结论的缺口。",
        previous_intro: "c0e38040f4ef83fa02f5acce4939eb5ec5168f557e0850335903e7ea2b34f67c",
    },
];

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
    Specialty,
}
pub(super) use Field::*;

impl Field {
    pub fn name(self) -> &'static str {
        match self {
            Guide => "AGENTS.md",
            Heartbeat => "HEARTBEAT.md",
            Specialty => "IDENTITY.specialty",
        }
    }

    pub fn key(self, id: Uuid) -> String {
        let key = self.name();
        format!("agent.preset.defaults.{id}.{key}")
    }

    fn legacy(self) -> &'static [&'static str] {
        match self {
            Guide => PREVIOUS_ENTRY_REVISIONS,
            Heartbeat => PREVIOUS_HEARTBEATS,
            Specialty => &[],
        }
    }

    pub fn follows(self, current: &str, installed: Option<&str>) -> bool {
        match installed {
            Some(revisions) => matches(current, revisions),
            None => {
                self.legacy().contains(&current)
                    || (self == Specialty && current == fingerprint(""))
            }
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

const PREVIOUS_HEARTBEATS: &[&str] = &[
    "a5f1634886914357e91c777ee29aa7d8f3682e1f6371b3018cb8274d26c3e8ff",
    "f48426108d5eecd00ed79342de22dd540c6ac87a7955ada5c1e5782e200d06bb",
    "91913e4286acc7b1ffa72971098e0cb5697211e0550ab8f58d15c0ec1d595de5",
];
const PREVIOUS_ENTRY_REVISIONS: &[&str] = &[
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
    use crate::agent::{files, AgentTemplateDocuments};
    use std::fs;

    #[test]
    fn free_form_soul_is_optional_and_never_reseeded() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = Db::open(&root.join("test.db")).unwrap();
        let id = Uuid::new_v4();
        files::initialize_profile(root, &AgentTemplateDocuments::default()).unwrap();
        let path = root.join("SOUL.md");
        assert!(!path.exists());
        let key = format!("agent.preset.defaults.{id}.SOUL.md");
        let original = "原来的预置内容";
        fs::write(&path, original).unwrap();
        db.set_setting(&key, &fingerprint(original)).unwrap();
        files::retire_soul(&db, id, root, true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        fs::write(&path, "想留给自己的一句话。").unwrap();
        files::retire_soul(&db, id, root, true).unwrap();
        files::refresh_defaults(&db, id, root, Some(&MORA)).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "想留给自己的一句话。");
        fs::remove_file(&path).unwrap();
        files::refresh_defaults(&db, id, root, Some(&MORA)).unwrap();
        assert!(!path.exists());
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
        for field in [Guide, Heartbeat] {
            let old = format!("{}\n", field.name());
            db.set_setting(&field.key(id), &fingerprint(&old)).unwrap();
            fs::write(root.join(field.name()), old.replace('\n', "\r\n")).unwrap();
        }
        files::refresh_defaults(&db, id, root, None).unwrap();
        for (field, default) in [
            (Guide, files::STANDARD_ENTRY),
            (Heartbeat, files::STANDARD_HEARTBEAT),
        ] {
            assert_eq!(
                fs::read_to_string(root.join(field.name())).unwrap(),
                default
            );
            fs::remove_file(root.join(field.name())).unwrap();
        }
        files::refresh_defaults(&db, id, root, None).unwrap();
        assert!(root.join("AGENTS.md").is_file());
        assert!(root.join("HEARTBEAT.md").is_file());
        assert!(!root.join("SOUL.md").exists());
    }
}
