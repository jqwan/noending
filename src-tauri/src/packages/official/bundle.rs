//! Distribution artifacts are private to the Home. The live adapters use
//! the compiled definitions, never execute a modified on-disk manifest.
use super::guides::SKILLS;
use super::{hook, AgentTool, NoEndingHome, Result, VERSION};
use crate::{cli, error::other};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const MARKER: &str = "noending-builtin-v1\n";
const OWNER: &str = ".noending-managed";
pub(super) struct Bundle<'a> {
    home: &'a NoEndingHome,
    tool: AgentTool,
    exe: &'a Path,
}
pub(super) struct Check {
    pub current: bool,
    pub skill: bool,
    pub mcp: bool,
    pub cli: bool,
}

fn safe(path: &Path, dir: bool) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if m.file_attributes() & 0x400 != 0 {
                    return Err(other("插件路径不能使用重解析点"));
                }
            }
            if (dir && m.is_dir()) || (!dir && m.is_file()) {
                Ok(true)
            } else {
                Err(other(format!(
                    "插件路径已占用或被重定向：{}",
                    path.display()
                )))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn ensure_dir(path: &Path) -> Result<()> {
    if !safe(path, true)? {
        fs::create_dir(path)?;
    }
    Ok(())
}
fn matches_file(path: &Path, expected: &str) -> Result<bool> {
    Ok(safe(path, false)?
        && path.metadata()?.len() == expected.len() as u64
        && fs::read(path)? == expected.as_bytes())
}
fn publish(path: &Path, content: &str) -> Result<()> {
    if !matches_file(path, content)? {
        cli::transport::publish_private(path, content).map_err(|e| other(e.message))?;
    }
    Ok(())
}
impl<'a> Bundle<'a> {
    pub fn new(home: &'a NoEndingHome, tool: AgentTool, exe: &'a Path) -> Self {
        Self { home, tool, exe }
    }
    pub fn root(&self) -> PathBuf {
        self.home
            .data_dir
            .join("official-plugins")
            .join(self.tool.as_str())
    }
    fn owned(&self, create: bool) -> Result<bool> {
        let root = self.root();
        let parent = root.parent().unwrap();
        if create {
            ensure_dir(parent)?
        }
        if !safe(parent, true)? {
            return Ok(false);
        }
        if !safe(&root, true)? {
            if !create {
                return Ok(false);
            }
            let stage = tempfile::tempdir_in(parent)?;
            publish(&stage.path().join(OWNER), MARKER)?;
            fs::rename(stage.path(), &root)?;
        }
        if !matches_file(&root.join(OWNER), MARKER)? {
            return Err(other("同名目录不是 NoEnding 管理的插件，已保留原内容。"));
        }
        Ok(true)
    }
    pub fn fingerprint(&self) -> String {
        static CONTENT: OnceLock<String> = OnceLock::new();
        let hash =
            CONTENT.get_or_init(|| super::super::files::key(serde_json::to_vec(&SKILLS).unwrap()));
        super::super::files::key(format!(
            "v1:{VERSION}:{hash}:{}:{}:{}",
            self.tool.as_str(),
            self.home.root_str(),
            self.exe.display()
        ))
    }
    fn manifest(&self) -> String {
        json!({"name":"noending","tool":self.tool,"version":VERSION,"revision":self.fingerprint(),
            "skills":SKILLS.iter().map(|s|format!("skills/{}/SKILL.md",s.name)).collect::<Vec<_>>(),"cli":cli_path(),"mcp":self.mcp_file(),
            "hook":hook(self.tool),"settings":super::key(self.tool)})
        .to_string()
    }
    pub fn mcp_file(&self) -> &'static str {
        match self.tool {
            AgentTool::Codex => "mcp.json",
            AgentTool::ClaudeCode => ".mcp.json",
            AgentTool::Antigravity => "mcp_config.json",
            _ => "transport.json",
        }
    }
    fn transport(&self) -> String {
        // A host connection uses the signed connector. Embedded sessions use
        // the authenticated terminal RPC. Never persist keys in either recipe.
        let home = self.home.root_str();
        let mut args = super::mcp_args(self.tool, &home).to_vec();
        if cfg!(debug_assertions) {
            args.insert(0, "--cli");
        }
        json!({"mcpServers":{(crate::external_session::MCP_SERVER):{"command":self.exe,"args":args}}}).to_string()
    }
    fn native(&self) -> Option<(&'static str, String)> {
        let base = json!({"name":"noending","version":VERSION,"description":"NoEnding workspace collaboration"});
        match self.tool{
            AgentTool::Codex=>Some((".codex-plugin/plugin.json",base.to_string())),
            AgentTool::ClaudeCode=>Some((".claude-plugin/plugin.json",base.to_string())),
            AgentTool::Pi=>Some(("package.json",json!({"name":"noending","version":VERSION,"keywords":["pi-package"],"pi":{"skills":["./skills"]}}).to_string())),
            AgentTool::Antigravity=>Some(("plugin.json",base.to_string())),
            _=>None,
        }
    }
    fn skill_files(&self) -> impl Iterator<Item = (PathBuf, String)> + '_ {
        SKILLS.iter().flat_map(move |skill| {
            skill.files.iter().map(move |&(name, body)| {
                let text = if name == "references/access.json" {
                    json!({"home":self.home.root_str(),"cli":self.root().join(cli_path())})
                        .to_string()
                } else {
                    body.into()
                };
                (self.root().join("skills").join(skill.name).join(name), text)
            })
        })
    }
    fn dirs(&self, create: bool) -> Result<bool> {
        let mut dirs = vec![PathBuf::from("bin"), PathBuf::from("skills")];
        for skill in SKILLS {
            let base = Path::new("skills").join(skill.name);
            dirs.push(base.clone());
            for (file, _) in skill.files {
                if let Some((parent, _)) = file.split_once('/') {
                    let path = base.join(parent);
                    if !dirs.contains(&path) {
                        dirs.push(path);
                    }
                }
            }
        }
        if let Some((path, _)) = self.native() {
            if let Some((parent, _)) = path.split_once('/') {
                dirs.push(parent.into());
            }
        }
        for dir in dirs {
            let path = self.root().join(dir);
            if create {
                ensure_dir(&path)?
            } else if !safe(&path, true)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    // Only grant read access to verified guides and CLI launchers, never the data directory.
    #[cfg(target_os = "macos")]
    pub fn terminal_files(&self) -> Result<Vec<PathBuf>> {
        let status = self.check()?;
        if !status.cli || !status.skill {
            return Ok(Vec::new());
        }
        let root = self.root().canonicalize()?;
        self.skill_files()
            .map(|(p, _)| p)
            .chain(["bin/ne", "bin/noending"].map(|p| self.root().join(p)))
            .map(|p| {
                let real = p.canonicalize()?;
                if real != root.join(p.strip_prefix(self.root()).unwrap()) {
                    return Err(other("官方插件资源路径已改变"));
                }
                Ok(real)
            })
            .collect()
    }

    pub fn install(&self) -> Result<()> {
        self.owned(true)?;
        self.dirs(true)?;
        let root = self.root();
        cli::install_workspace_entry(&root.join("bin"), &self.home.root, self.exe)
            .map_err(|e| other(e.message))?;
        for (file, text) in self.skill_files() {
            publish(&file, &text)?;
        }
        // Keep any notes in the former task directory. Only remove the exact
        // bundled entry point so native discovery will not list it twice.
        let previous = root.join("skills/noending-tasks");
        if safe(&previous, true)? {
            let entry = previous.join("SKILL.md");
            if safe(&entry, false)? {
                use sha2::{Digest, Sha256};
                if let Ok(text) = fs::read_to_string(&entry) {
                    if format!("{:x}", Sha256::digest(text.replace("\r\n", "\n")))
                        == "70aa9347a949bdd7827627c3a8a967b5a195c9ddff9390b628bc17052993d77a"
                    {
                        fs::remove_file(entry)?;
                    }
                }
            }
        }
        super::guides::retire_old_pages(&root.join("skills/noending/references"))?;
        if let Some((path, content)) = self.native() {
            publish(&root.join(path), &content)?;
        }
        publish(&root.join(self.mcp_file()), &self.transport())?;
        publish(&root.join("noending.json"), &self.manifest())
    }
    pub fn manifest_current(&self) -> Result<bool> {
        Ok(self.owned(false)?
            && matches_file(&self.root().join("noending.json"), &self.manifest())?)
    }
    pub fn check(&self) -> Result<Check> {
        let mut state = Check {
            current: false,
            skill: false,
            cli: false,
            mcp: false,
        };
        if !self.owned(false)? || !self.dirs(false)? {
            return Ok(state);
        }
        let root = self.root();
        state.skill = self
            .skill_files()
            .all(|(f, text)| matches_file(&f, &text).unwrap_or(false));
        state.mcp = matches_file(&root.join(self.mcp_file()), &self.transport())?;
        state.cli = self.exe.is_file()
            && cli::workspace_entry_current(&root.join("bin"), &self.home.root, self.exe)?;
        let native = match self.native() {
            Some((path, body)) => matches_file(&root.join(path), &body)?,
            None => true,
        };
        state.current =
            state.cli && state.skill && state.mcp && native && self.manifest_current()?;
        Ok(state)
    }
}
fn cli_path() -> &'static str {
    if cfg!(windows) {
        "bin/ne.cmd"
    } else {
        "bin/ne"
    }
}
