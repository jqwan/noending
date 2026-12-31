//! Native shortcuts are opt-in. The MCP and CLI read the same embedded pages.
use crate::error::Result;
use std::{fs, path::Path};

macro_rules! pages {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../../guides/", $name, ".md"))),)*]
    };
}

pub(super) const PAGES: &[(&str, &str)] = pages![
    "index",
    "mail",
    "tasks",
    "planning",
    "dispatch",
    "execution",
    "review",
    "handoff",
    "memory",
    "ideas",
    "workbench",
    "identity",
    "schedule",
    "service",
    "product",
    "cli",
];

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
    skill!("ne-task", "tasks", "agents/openai.yaml"),
    skill!("ne-recall", "memory", "agents/openai.yaml"),
    skill!("ne-idea", "ideas", "agents/openai.yaml"),
];

pub(super) struct RetiredSkill {
    pub name: &'static str,
    pub title: &'static str,
    pub entries: &'static [&'static str],
    pub interfaces: &'static [&'static str],
}

pub(super) const RETIRED: &[RetiredSkill] = &[
    RetiredSkill {
        name: "ne-mail",
        title: "查收信件",
        entries: &["8c9523ffcc837e75bce2ecd6892f61b78c58cb1412bdbe2d46eeec7a2b2657b4"],
        interfaces: &["3d76d30634fef3be13275163cecd495987b2bcff39e9e44b1b03f3c04979457f"],
    },
    RetiredSkill {
        name: "ne-brief",
        title: "工作简报",
        entries: &["82083664f68f054d7035de3d1c4b7dc2211cc7e268452fba8c2450e6389e7f7c"],
        interfaces: &["3d53c4f3d00bce03b71dce62c7c9e47e93aa0a18aa35f9019c10b91579aa19f1"],
    },
    RetiredSkill {
        name: "ne-extract",
        title: "提取摘要",
        entries: &[
            "cbc2da7cab52c254b6e6af2ff02e41049addfbcdf385691ecb9520a131223138",
            "e383adfe14b317e4ee896f90ce6e52b09693c81be3afd955cc503e4c1e8b9e88",
            "69b333bbff5942829f08cba5e4eb0c888cbf76fb6ee137d047a5b71ea9497a94",
        ],
        interfaces: &[
            "b5ea5b4280fbb8aa029a52267e3b71779c5bfe7b492de10d3d840329eb1547da",
            "703e9acb88edbb23e5aaa67b292e6132df977dfc5dfbd23bd7f73d190c32ce2a",
            "26b462801b482be54bcfdf8c17005629d58f5594b34c0dfbe8f2a3f05f516a77",
        ],
    },
];

// Retire only byte-identical bundled pages, allowing for Windows line endings.
// Custom notes and symlinks in the support directory belong to the user.
fn retire_old_pages(references: &Path) -> Result<()> {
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
        remove_bundled_file(&references.join(name), digest)?;
    }
    Ok(())
}

fn remove_bundled_file(path: &Path, digest: &str) -> Result<()> {
    if !crate::skills::shortcuts::is_link(path)
        && fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() < 65536)
        && fs::read_to_string(path)
            .is_ok_and(|s| crate::skills::key(s.replace("\r\n", "\n")) == digest)
    {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(super) fn retire_shortcuts(parent: &Path) -> Result<()> {
    for skill in RETIRED {
        let dir = parent.join(skill.name);
        if crate::skills::shortcuts::is_link(&dir) || !dir.is_dir() {
            continue;
        }
        for digest in skill.entries {
            remove_bundled_file(&dir.join("SKILL.md"), digest)?;
        }
        let agents = dir.join("agents");
        if !crate::skills::shortcuts::is_link(&agents) && agents.is_dir() {
            for digest in skill.interfaces {
                remove_bundled_file(&agents.join("openai.yaml"), digest)?;
            }
            let _ = fs::remove_dir(agents);
        }
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

// Only remove known files from the former bundled guide trees. Never follow
// a redirected parent, or interpret a filename supplied by a local stamp.
pub(super) fn retire_guides(parent: &Path, access: &str) -> Result<()> {
    for name in ["noending", "ne-task"] {
        let dir = parent.join(name);
        if crate::skills::shortcuts::is_link(&dir) || !dir.is_dir() {
            continue;
        }
        if name == "noending" {
            for digest in [
                "4cf7706f68f0d695ca0c00d0e9adc1477105189cb81048a3d350e5f22f72931d",
                "d51eef42ec1a4e078f318487fa5fd0f72eac3eae35dfc0b7bc9d04d89fa1b82f",
            ] {
                remove_bundled_file(&dir.join("SKILL.md"), digest)?;
            }
        }
        let references = dir.join("references");
        if !crate::skills::shortcuts::is_link(&references) && references.is_dir() {
            if name == "noending" {
                retire_old_pages(&references)?;
            }
            for &(owner, file, digest) in LEGACY_PAGES {
                if name == owner {
                    remove_bundled_file(&references.join(file), digest)?;
                }
            }
            remove_bundled_file(&references.join("access.json"), &crate::skills::key(access))?;
            let _ = fs::remove_dir(references);
        }
        if name == "noending" {
            let _ = fs::remove_dir(dir);
        }
    }
    Ok(())
}

const LEGACY_PAGES: &[(&str, &str, &str)] = &[
    (
        "noending",
        "cli.md",
        "b5dccc23dd2ff5415bcce60c3640e2810f58428ff6c298530463fa2293452159",
    ),
    (
        "noending",
        "identity.md",
        "637c2638482c1f657b6b7a36c8f2cac74f4e7ee101837022aa3de00dceb97081",
    ),
    (
        "noending",
        "product.md",
        "15d4471b6617a4a990fd8109cd814a2e7907f9acaa632703ae545c579ac5e45a",
    ),
    (
        "noending",
        "schedule.md",
        "c0e2312518cae9ffaba447c3f4438dfeafaf163d1de2d266ed1c1f398f9d4798",
    ),
    (
        "noending",
        "service.md",
        "13861709d2422a84de71ec4d48f0a6d02d93fb9b643626f8c218eb4ef981c82a",
    ),
    (
        "ne-task",
        "commands.md",
        "e34baf8a887438a4d0671c4509bfa3665b7d9687abf16a6e193d160033f29438",
    ),
    (
        "ne-task",
        "dispatch.md",
        "7d51306fd5373b087690c86646a53e4702fedcbb8a2a9961f90f9c6f2a452c3a",
    ),
    (
        "ne-task",
        "execution.md",
        "5a686ec2e7837a2e9f4cc89e8b64cd2ee16c3b07079ff78333648b387a80d73c",
    ),
    (
        "ne-task",
        "handoff.md",
        "0c776a780a848d34af957c243b487b1439db7c8f191b4aaf50c8fe910ede06c1",
    ),
    (
        "ne-task",
        "planning.md",
        "130e9ba2fb57f0791b13da5bc3d81627c01a1f435e79cca494629479a81b5d45",
    ),
    (
        "ne-task",
        "review.md",
        "b528c8a7072c4b78aca769e9a86fe011e42682d9823b1c8cf886ed9ea6775e82",
    ),
];
