//! The official plugin and on-demand MCP guides use the same embedded pages.
use crate::error::Result;
use std::{fs, path::Path};

#[derive(serde::Serialize)]
pub(crate) struct BundledSkill {
    pub name: &'static str,
    pub entry: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

macro_rules! skill {
    ($name:literal, $entry:literal $(, $file:literal)* $(,)?) => {
        BundledSkill {
            name: $name,
            entry: $entry,
            files: &[
                ("SKILL.md", include_str!(concat!("../../../skills/", $name, "/SKILL.md"))),
                $(($file, include_str!(concat!("../../../skills/", $name, "/", $file))),)*
            ],
        }
    };
}

pub(crate) const SKILLS: &[BundledSkill] = &[
    skill!(
        "noending",
        "index",
        "references/access.json",
        "references/cli.md",
        "references/service.md",
        "references/identity.md",
        "references/product.md",
        "references/schedule.md",
    ),
    skill!("ne-mail", "mailbox", "agents/openai.yaml"),
    skill!(
        "ne-task",
        "tasks",
        "agents/openai.yaml",
        "references/access.json",
        "references/planning.md",
        "references/dispatch.md",
        "references/execution.md",
        "references/review.md",
        "references/handoff.md",
        "references/commands.md",
    ),
    skill!("ne-brief", "brief", "agents/openai.yaml"),
    skill!("ne-recall", "memory", "agents/openai.yaml"),
    skill!("ne-extract", "extraction", "agents/openai.yaml"),
];

// Retire only byte-identical bundled pages, allowing for Windows line endings.
// Custom notes and symlinks in the support directory belong to the user.
pub(crate) fn retire_old_pages(references: &Path) -> Result<()> {
    use sha2::{Digest, Sha256};
    for (name, digest) in [
        (
            "memory.md",
            "fd6ade01b6177426abb6d7d1efe4672e389339b54db496ec3a7550a81050894a",
        ),
        (
            "extraction.md",
            "8a67f3aa57c51bd0c42d87e4685e3458b5db04b4161e33b3c53023fabe6c5244",
        ),
        (
            "mailbox.md",
            "daeceed5e8536361b30c8bbba1096e064e90f5bcd36caa74d2a5c1ef4d1a6eb0",
        ),
        (
            "task.md",
            "19c5f6faaeee3d898b677fe5a7ffc29df5ffbb5b4d4a7782e9d50e6fbdd0b8c9",
        ),
        (
            "task.md",
            "5e8a9e650443d331e592e07a261ddb84bae76873dd5d550465465316eccdf75f",
        ),
        (
            "workflow.md",
            "e8a015339f2100b4aa95a7cb2458e589b1a9157afbbaaeb0bb555e45c4e4fcc8",
        ),
        (
            "workflow.md",
            "dcf4aa75e84555ddc8e169b639c13ff3765400bf1f2cd98b6e6043a11b9dca29",
        ),
        (
            "access.md",
            "49c2b2f3fc8381f608247a31786cc958afd656742e724b7d57056dd52a28ae8e",
        ),
        (
            "agent.md",
            "5f42f0ab05f75df0996eb9b6a94ff8a2c44d80a9dca64500f298b10cf1b9de0e",
        ),
        (
            "extraction-protocol.md",
            "86e427a93a08f6af8714d0a592a4c51f1e6089105119893ed24eddcad2536221",
        ),
        (
            "team.md",
            "2ca84d3f586fb06296925326b52600fd84becd3bcf780e49b49664d7945cdc36",
        ),
        (
            "collaboration.md",
            "7a3e0c3b2604cbe7e90db7d22210631006a026ef6cea537f75fda412e91cc1f1",
        ),
    ] {
        let path = references.join(name);
        if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() < 65536) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if format!("{:x}", Sha256::digest(text.replace("\r\n", "\n"))) == digest {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
