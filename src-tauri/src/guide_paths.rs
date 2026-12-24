//! A tool's global instructions belong in its configuration directory, not
//! in a session store. Resolving candidates must never create or seed files.
use crate::{domain::AgentTool, error::Result, skills::Roots};
use std::path::{Path, PathBuf};

pub(crate) const CODEX: &[&str] = &["AGENTS.override.md", "AGENTS.md"];
pub(crate) const PI: &[&str] = &["AGENTS.override.md", "AGENTS.md", "CLAUDE.md"];
pub(crate) const AGY: &[&str] = &[
    "AGENTS.md",
    "GEMINI.md",
    "config/AGENTS.md",
    "config/GEMINI.md",
];

pub(crate) fn global(tool: AgentTool) -> Result<Vec<PathBuf>> {
    Ok(resolve(&Roots::current()?, tool))
}

fn existing_or_default(base: &Path, names: &[&str]) -> Vec<PathBuf> {
    let mut paths: Vec<_> = names
        .iter()
        .map(|name| base.join(name))
        .filter(|path| path.symlink_metadata().is_ok())
        .collect();
    if paths.is_empty() {
        paths.push(base.join("AGENTS.md"));
    }
    paths
}

fn resolve(roots: &Roots, tool: AgentTool) -> Vec<PathBuf> {
    use AgentTool::*;
    match tool {
        Codex => existing_or_default(&roots.codex, CODEX),
        ClaudeCode => vec![roots.claude.join("CLAUDE.md")],
        Pi => existing_or_default(&roots.pi, PI),
        Antigravity => existing_or_default(&roots.home.join(".gemini"), AGY),
        Dsh => vec![roots.dsh.join("AGENTS.md")],
        ZCode => vec![roots.home.join(".zcode/AGENTS.md")],
        Qoder => {
            let mut files: Vec<_> = [".qoder-cn", ".qoder"]
                .iter()
                .map(|name| roots.home.join(name))
                .filter(|dir| dir.is_dir())
                .map(|dir| dir.join("AGENTS.md"))
                .collect();
            if files.is_empty() {
                files.push(roots.home.join(".qoder-cn/AGENTS.md"));
            }
            files
        }
        // WorkBuddy's personal profile and memory files serve different roles.
        WorkBuddy => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn configuration_roots_and_existing_overrides_are_respected_without_writes() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let roots = Roots {
            codex: home.join("custom-codex"),
            claude: home.join("custom-cc"),
            pi: home.join("custom-pi"),
            dsh: home.join("custom-dsh"),
            home: home.clone(),
        };
        use AgentTool::*;
        for (tool, name) in [
            (Codex, "custom-codex/AGENTS.md"),
            (ClaudeCode, "custom-cc/CLAUDE.md"),
            (Pi, "custom-pi/AGENTS.md"),
            (Dsh, "custom-dsh/AGENTS.md"),
            (Antigravity, ".gemini/AGENTS.md"),
            (ZCode, ".zcode/AGENTS.md"),
        ] {
            assert_eq!(resolve(&roots, tool), [home.join(name)]);
        }
        assert!(resolve(&roots, WorkBuddy).is_empty());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
        for file in [
            "custom-codex/AGENTS.override.md",
            "custom-codex/AGENTS.md",
            "custom-pi/CLAUDE.md",
            ".gemini/config/GEMINI.md",
            ".qoder/AGENTS.md",
        ] {
            let file = home.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "custom").unwrap();
        }
        assert_eq!(
            resolve(&roots, Codex),
            [
                roots.codex.join("AGENTS.override.md"),
                roots.codex.join("AGENTS.md")
            ]
        );
        assert_eq!(resolve(&roots, Pi), [roots.pi.join("CLAUDE.md")]);
        assert_eq!(
            resolve(&roots, Antigravity),
            [home.join(".gemini/config/GEMINI.md")]
        );
        assert_eq!(resolve(&roots, Qoder), [home.join(".qoder/AGENTS.md")]);
        fs::create_dir(home.join(".qoder-cn")).unwrap();
        assert_eq!(resolve(&roots, Qoder).len(), 2);
    }
}
