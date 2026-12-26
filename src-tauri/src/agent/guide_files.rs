//! Native guide files are resolved from a tool or a registered project on every
//! request. The path returned to the webview is a selector, never a write target.
use super::{files, preset, profiles, templates, AgentFile, AgentTemplateVersion};
use crate::{
    commands::{run_on_blocking_worker, AppState},
    domain::AgentTool,
    error::{other, Result},
    platform::paths,
    storage::{workspace as store, Db},
    workspace::{archive_paths, home::NoEndingHome, wiring::HomePolicy},
};
use serde::{Deserialize, Serialize};
use std::{fs, io::ErrorKind, path::Path};
use tauri::{AppHandle, Emitter, State};

const GLOBAL: &str = include_str!("templates/GLOBAL.md");
const PROJECT: &str = include_str!("templates/PROJECT.md");

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum GuideScope {
    Tool { tool: AgentTool },
    Project { project_id: String },
    Agent { project_id: String },
}

#[derive(Serialize)]
pub(crate) struct GuideFile {
    path: String,
    filename: String,
    preset: &'static str,
    #[serde(flatten)]
    file: AgentFile,
}

// Only a tool's configuration directory may be created. A missing project
// directory can mean an offline volume or a removed worktree.
fn check_root(root: &Path, home: &NoEndingHome, allow_missing: bool) -> Result<()> {
    if !root.is_absolute()
        || root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(other("运行指南目录无效"));
    }
    for ancestor in root.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Err(e) if allow_missing && e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
            Ok(m) if !m.is_dir() => return Err(other("运行指南目录不可用")),
            Ok(_) => {}
        }
        let physical = ancestor.canonicalize()?;
        if !profiles::registered_location(ancestor, &physical) {
            return Err(other("运行指南目录已重定向，请检查原路径"));
        }
        if home.reserved().contains(&root.to_string_lossy())
            || physical.starts_with(home.root.canonicalize()?.join("agents"))
        {
            return Err(other("不能将工作区内部目录作为运行指南目录"));
        }
        return Ok(());
    }
    Err(other("运行指南目录不存在"))
}

impl GuideFile {
    fn inspect(path: &Path, preset: &'static str, available: bool) -> Result<Self> {
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| other("运行指南文件名无效"))?;
        let root = path.parent().ok_or_else(|| other("运行指南路径无效"))?;
        let file = if available {
            files::inspect_document(root, filename)
        } else {
            AgentFile::unavailable()
        };
        Ok(Self {
            path: path
                .to_str()
                .ok_or_else(|| other("运行指南路径无效"))?
                .to_owned(),
            filename: filename.to_owned(),
            preset,
            file,
        })
    }
}

fn list(db: &Db, home: &NoEndingHome, scope: &GuideScope, writing: bool) -> Result<Vec<GuideFile>> {
    match scope {
        GuideScope::Tool { tool } => crate::guide_paths::global(*tool)?
            .into_iter()
            .map(|path| {
                let root = path.parent().ok_or_else(|| other("运行工具目录无效"))?;
                GuideFile::inspect(&path, GLOBAL, check_root(root, home, true).is_ok())
            })
            .collect(),
        GuideScope::Agent { project_id } => {
            if writing
                && store::get_project_conn(&db.read(), project_id)?
                    .is_none_or(|project| project.visibility != "normal")
            {
                return Err(other("已归档智能体的运行指南只可查看"));
            }
            let (_, path) = profiles::registered_path_conn(&db.read(), project_id)?
                .ok_or_else(|| other("项目没有智能体设置"))?;
            let guide = Path::new(&path.canonical_path).join(preset::GUIDE_NAME);
            Ok(vec![GuideFile::inspect(
                &guide,
                files::STANDARD_ENTRY,
                profiles::validate_directory(home, &path).is_ok(),
            )?])
        }
        GuideScope::Project { project_id } => {
            let directories = {
                let c = db.read();
                let project =
                    store::get_project_conn(&c, project_id)?.ok_or_else(|| other("项目不存在"))?;
                if project.id == "noending-system"
                    || profiles::registered_path_conn(&c, project_id)?.is_some()
                {
                    return Err(other("请选择普通项目"));
                }
                if writing && project.visibility != "normal" {
                    return Err(other("已归档项目的运行指南只可查看"));
                }
                store::list_workspace_paths_for_project_conn(&c, project_id)?
            };
            let policy = HomePolicy::new(home);
            let mut guides = Vec::new();
            for dir in directories {
                let root = Path::new(&dir.canonical_path);
                let available = check_root(root, home, false).is_ok()
                    && archive_paths::owner(&db.read(), &policy, &dir.canonical_path)?.is_none();
                guides.push(GuideFile::inspect(
                    &root.join(preset::GUIDE_NAME),
                    PROJECT,
                    available,
                )?);
                if available {
                    for name in [
                        "AGENTS.override.md",
                        "CLAUDE.md",
                        "GEMINI.md",
                        "CODEBUDDY.md",
                    ] {
                        let path = root.join(name);
                        if path.symlink_metadata().is_ok() {
                            guides.push(GuideFile::inspect(&path, PROJECT, true)?);
                        }
                    }
                }
            }
            Ok(guides)
        }
    }
}

fn selected(
    db: &Db,
    home: &NoEndingHome,
    scope: &GuideScope,
    path: &str,
    writing: bool,
) -> Result<GuideFile> {
    let guide = list(db, home, scope, writing)?
        .into_iter()
        .find(|g| g.path == path)
        .ok_or_else(|| other("运行指南位置已变化，请刷新后重试"))?;
    if guide.file.state == "unavailable" {
        return Err(other("运行指南不可用，请检查目录或文件"));
    }
    Ok(guide)
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ApplyMode {
    Replace,
    Append,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum ApplyResult {
    Applied { file: GuideFile },
    Unchanged { file: GuideFile },
    Conflict { file: GuideFile },
}

// Only format the incoming block. Existing text may have mixed line endings
// or meaningful Markdown indentation and must survive an append byte for byte.
fn render(current: &str, template: &str, mode: ApplyMode) -> String {
    let text = current.trim_start_matches('\u{feff}');
    let crlf = text
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'));
    let newline = if crlf { "\r\n" } else { "\n" };
    let block = template.replace("\r\n", "\n");
    let mut result = String::new();
    if mode == ApplyMode::Append && !text.trim().is_empty() {
        let normalized = text.replace("\r\n", "\n");
        if format!("\n{normalized}\n").contains(&format!("\n{}\n", block.trim_matches('\n'))) {
            return current.to_owned();
        }
        result.push_str(current);
        if !normalized.ends_with('\n') {
            result.push_str(newline);
        }
        if !normalized.ends_with("\n\n") {
            result.push_str(newline);
        }
    } else if current.starts_with('\u{feff}') {
        result.push('\u{feff}');
    }
    if crlf {
        result.push_str(&block.replace('\n', newline));
    } else {
        result.push_str(&block);
    }
    result
}

fn apply(
    db: &Db,
    home: &NoEndingHome,
    scope: &GuideScope,
    path: &str,
    revision: Option<&str>,
    mode: ApplyMode,
    template: Option<&AgentTemplateVersion>,
) -> Result<ApplyResult> {
    let _lock = profiles::lock(home)?;
    let mut file = selected(db, home, scope, path, true)?;
    let content = match template {
        None => file.preset.to_owned(),
        Some(version) => templates::load_current(home, version)?
            .input
            .documents
            .agents
            .unwrap_or_default(),
    };
    let content = content.trim_start_matches('\u{feff}');
    if content.trim().is_empty() {
        return Err(other("模板内容为空，请重新选择"));
    }
    // An external editor can still change the file between reading and publishing.
    let mut retries = 2;
    loop {
        let next = render(&file.file.content, content, mode);
        if next == file.file.content {
            return Ok(ApplyResult::Unchanged { file });
        }
        if mode == ApplyMode::Replace && file.file.revision.as_deref() != revision {
            return Ok(ApplyResult::Conflict { file });
        }
        match persist(home, scope, &file, &next) {
            Ok(file) => return Ok(ApplyResult::Applied { file }),
            Err(error) => {
                let latest = selected(db, home, scope, path, true)?;
                if latest.file.revision == file.file.revision || retries == 0 {
                    return Err(error);
                }
                retries -= 1;
                file = latest;
            }
        }
    }
}

fn persist(
    home: &NoEndingHome,
    scope: &GuideScope,
    guide: &GuideFile,
    content: &str,
) -> Result<GuideFile> {
    let revision = guide.file.revision.as_deref();
    let path = Path::new(&guide.path);
    let root = path.parent().ok_or_else(|| other("运行指南目录无效"))?;
    if matches!(scope, GuideScope::Tool { .. }) && revision.is_none() {
        fs::create_dir_all(root)?;
    }
    // Registered agent directories have already passed validate_directory in list().
    if !matches!(scope, GuideScope::Agent { .. }) {
        check_root(root, home, false)?;
    }
    files::write_document(root, &guide.filename, revision, content)?;
    GuideFile::inspect(path, guide.preset, true)
}

#[tauri::command]
pub(crate) async fn list_guide_files(
    home: State<'_, NoEndingHome>,
    state: State<'_, AppState>,
    scope: GuideScope,
) -> Result<Vec<GuideFile>> {
    let db = state.db.clone();
    let home = home.inner().clone();
    run_on_blocking_worker(move || list(&db, &home, &scope, false)).await?
}

#[tauri::command]
pub(crate) async fn apply_guide_template(
    app: AppHandle,
    home: State<'_, NoEndingHome>,
    state: State<'_, AppState>,
    scope: GuideScope,
    path: String,
    revision: Option<String>,
    mode: ApplyMode,
    template: Option<AgentTemplateVersion>,
) -> Result<ApplyResult> {
    let db = state.db.clone();
    let home = home.inner().clone();
    let result = run_on_blocking_worker(move || {
        apply(
            &db,
            &home,
            &scope,
            &path,
            revision.as_deref(),
            mode,
            template.as_ref(),
        )
    })
    .await??;
    if matches!(result, ApplyResult::Applied { .. }) {
        let _ = app.emit("cli-data-changed", ());
    }
    Ok(result)
}

#[tauri::command]
pub(crate) async fn reveal_guide_file(
    home: State<'_, NoEndingHome>,
    state: State<'_, AppState>,
    scope: GuideScope,
    path: String,
) -> Result<()> {
    let db = state.db.clone();
    let home = home.inner().clone();
    run_on_blocking_worker(move || {
        let guide = selected(&db, &home, &scope, &path, false)?;
        let path = Path::new(&guide.path);
        if guide.file.state == "missing" {
            paths::open_directory(path.parent().ok_or_else(|| other("运行指南目录无效"))?)
        } else {
            paths::reveal_file(path)
        }
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Db, NoEndingHome) {
        // GitHub's Windows TEMP may use an 8.3 alias, unlike registered paths.
        let parent = std::env::temp_dir().canonicalize().unwrap();
        let temp =
            tempfile::tempdir_in(crate::platform::paths::normalize_external_path(&parent)).unwrap();
        let home = NoEndingHome::new(temp.path().join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        db.write()
            .execute_batch(
                "INSERT INTO projects (id,name,visibility,created_at,updated_at) VALUES
             ('p','Project','normal','now','now'), ('a','Agent','normal','now','now'),
             ('noending-system','System','normal','now','now');",
            )
            .unwrap();
        (temp, db, home)
    }

    #[test]
    fn projects_only_save_the_selected_registered_file_at_the_expected_revision() {
        let (temp, db, home) = fixture();
        let scope = GuideScope::Project {
            project_id: "p".into(),
        };
        let root = temp.path().join("repo");
        let worktree = temp.path().join("worktree");
        let gone = temp.path().join("missing");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&worktree).unwrap();
        for dir in [&root, &worktree, &gone] {
            store::insert_workspace_path_conn(&db.write(), dir.to_str().unwrap(), "p").unwrap();
        }
        fs::write(root.join("CLAUDE.md"), "existing").unwrap();
        let before = list(&db, &home, &scope, false).unwrap();
        assert_eq!(before.len(), 4);
        assert_eq!(before[0].file.state, "unavailable");
        assert!(!gone.exists());
        let target = worktree.join("AGENTS.md");
        let path = target.to_str().unwrap();
        let create = |p: &str| apply(&db, &home, &scope, p, None, ApplyMode::Replace, None);
        assert!(!root.join("AGENTS.md").exists() && !target.exists());
        assert!(create(gone.join("AGENTS.md").to_str().unwrap()).is_err());
        assert!(!gone.exists());
        assert!(create(worktree.join("other.md").to_str().unwrap()).is_err());
        assert!(create(temp.path().join("AGENTS.md").to_str().unwrap()).is_err());
        let ApplyResult::Applied { file: created } = create(path).unwrap() else {
            panic!()
        };
        assert_eq!(created.file.content, PROJECT.replace("\r\n", "\n"));
        assert!(!root.join("AGENTS.md").exists());
        assert_eq!(
            fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
            "existing"
        );

        let replace =
            |rev: Option<&str>| apply(&db, &home, &scope, path, rev, ApplyMode::Replace, None);
        fs::write(path, "manual").unwrap();
        assert!(matches!(
            create(path).unwrap(),
            ApplyResult::Conflict { .. }
        ));
        let ApplyResult::Conflict { file: changed } =
            replace(created.file.revision.as_deref()).unwrap()
        else {
            panic!()
        };
        assert_eq!(changed.file.content, "manual");
        fs::write(path, "changed again").unwrap();
        let ApplyResult::Conflict { file: latest } =
            replace(changed.file.revision.as_deref()).unwrap()
        else {
            panic!()
        };
        assert_eq!(fs::read_to_string(path).unwrap(), "changed again");
        assert!(matches!(
            replace(latest.file.revision.as_deref()).unwrap(),
            ApplyResult::Applied { .. }
        ));
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            PROJECT.replace("\r\n", "\n")
        );
        db.write()
            .execute("UPDATE projects SET visibility='archived' WHERE id='p'", [])
            .unwrap();
        assert!(create(path).is_err());
    }

    #[test]
    fn append_uses_the_latest_file_and_checks_the_complete_template() {
        let (temp, db, home) = fixture();
        let root = temp.path().join("repo");
        fs::create_dir(&root).unwrap();
        store::insert_workspace_path_conn(&db.write(), root.to_str().unwrap(), "p").unwrap();
        let target = root.join("AGENTS.md");
        let scope = GuideScope::Project {
            project_id: "p".into(),
        };
        let mut version = crate::agent::save_agent_template(
            &home,
            crate::agent::AgentTemplateInput {
                name: "Guide".into(),
                documents: crate::agent::AgentTemplateDocuments {
                    agents: Some("one\ntwo\n".into()),
                },
            },
            None,
        )
        .unwrap()
        .version;
        let add = |v: &AgentTemplateVersion| {
            apply(
                &db,
                &home,
                &scope,
                target.to_str().unwrap(),
                Some("old"),
                ApplyMode::Append,
                Some(v),
            )
        };
        let manual = "\u{feff}prefix one\r\ntwo\r\n";
        fs::write(&target, manual).unwrap();
        assert!(matches!(
            add(&version).unwrap(),
            ApplyResult::Applied { .. }
        ));
        let expected = format!("{manual}\r\none\r\ntwo\r\n");
        assert_eq!(fs::read_to_string(&target).unwrap(), expected);
        fs::write(&target, format!("{expected}later")).unwrap();
        assert!(matches!(
            add(&version).unwrap(),
            ApplyResult::Unchanged { .. }
        ));
        version.revision = "old".into();
        assert!(add(&version).is_err());
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            format!("{expected}later")
        );
    }

    #[test]
    fn agent_and_system_projects_cannot_be_edited_as_ordinary_guides() {
        let (_temp, db, home) = fixture();
        let id = uuid::Uuid::new_v4();
        let root = crate::agent::directory(&home).join(id.to_string());
        fs::create_dir_all(&root).unwrap();
        let path = crate::domain::WorkspacePath::new(root.to_str().unwrap(), "a".to_owned());
        store::insert_workspace_path_conn(&db.write(), &path.canonical_path, "a").unwrap();
        crate::storage::agent_profiles::register(&db.write(), id, &path).unwrap();
        for project_id in ["noending-system", "a"] {
            assert!(list(
                &db,
                &home,
                &GuideScope::Project {
                    project_id: project_id.into()
                },
                false
            )
            .is_err());
        }
        let scope = GuideScope::Agent {
            project_id: "a".into(),
        };
        let guide = list(&db, &home, &scope, false).unwrap().pop().unwrap();
        assert_eq!(guide.file.state, "missing");
        let add = || {
            apply(
                &db,
                &home,
                &scope,
                &guide.path,
                None,
                ApplyMode::Append,
                None,
            )
        };
        assert!(matches!(add().unwrap(), ApplyResult::Applied { .. }));
        assert_eq!(
            fs::read_to_string(&guide.path).unwrap(),
            guide.preset.replace("\r\n", "\n")
        );
        assert!(matches!(add().unwrap(), ApplyResult::Unchanged { .. }));
        db.write()
            .execute("UPDATE projects SET visibility='archived' WHERE id='a'", [])
            .unwrap();
        assert!(add().is_err());
        assert!(check_root(&home.data_dir, &home, false).is_err());
    }

    #[test]
    fn applying_preserves_bom_indentation_and_existing_mixed_line_endings() {
        let current = "\u{feff}one\r\ntwo\n";
        assert_eq!(
            render(current, "new\nsecond\r\n", ApplyMode::Replace),
            "\u{feff}new\r\nsecond\r\n"
        );
        let template = "    line 1\n    line 2  \n";
        let added = render(current, template, ApplyMode::Append);
        assert_eq!(
            added,
            format!("{current}\r\n    line 1\r\n    line 2  \r\n")
        );
        assert_eq!(render(&added, template, ApplyMode::Append), added);
    }

    #[test]
    fn global_directory_is_only_created_on_explicit_save() {
        let (temp, _db, home) = fixture();
        let root = temp.path().join("config").join("tool");
        let file = root.join("AGENTS.md");
        let initial =
            GuideFile::inspect(&file, GLOBAL, check_root(&root, &home, true).is_ok()).unwrap();
        assert_eq!(initial.file.state, "missing");
        assert!(!root.exists());
        let scope = GuideScope::Tool {
            tool: AgentTool::Codex,
        };
        let result = persist(&home, &scope, &initial, "custom").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "custom");
        assert_eq!(result.preset, GLOBAL);
    }

    #[test]
    fn global_guide_rejects_hardlinked_file() {
        let (temp, _db, home) = fixture();
        let root = temp.path().join("config").join("tool");
        let file = root.join("AGENTS.md");
        let scope = GuideScope::Tool {
            tool: AgentTool::Codex,
        };
        let initial =
            GuideFile::inspect(&file, GLOBAL, check_root(&root, &home, true).is_ok()).unwrap();
        persist(&home, &scope, &initial, "custom").unwrap();
        fs::hard_link(&file, root.join("copy.md")).unwrap();
        assert_eq!(
            GuideFile::inspect(&file, GLOBAL, true).unwrap().file.state,
            "unavailable"
        );
    }

    #[cfg(unix)]
    #[test]
    fn redirected_roots_and_files_never_expose_or_modify_the_destination() {
        use std::os::unix::fs::symlink;
        let (temp, db, home) = fixture();
        let root = temp.path().join("project");
        let dest = temp.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&dest).unwrap();
        let outside = dest.join("AGENTS.md");
        fs::write(&outside, "private").unwrap();
        let guide = root.join("AGENTS.md");
        store::insert_workspace_path_conn(&db.write(), root.to_str().unwrap(), "p").unwrap();
        let scope = GuideScope::Project {
            project_id: "p".into(),
        };
        symlink(&outside, &guide).unwrap();
        let check = || {
            let rows = list(&db, &home, &scope, false).unwrap();
            assert_eq!(rows[0].file.state, "unavailable");
            assert!(rows[0].file.content.is_empty());
            assert!(apply(
                &db,
                &home,
                &scope,
                guide.to_str().unwrap(),
                None,
                ApplyMode::Append,
                None
            )
            .is_err());
            assert_eq!(fs::read_to_string(&outside).unwrap(), "private");
        };
        check();
        fs::remove_file(&guide).unwrap();
        fs::remove_dir(&root).unwrap();
        symlink(&dest, &root).unwrap();
        check();
    }
}
