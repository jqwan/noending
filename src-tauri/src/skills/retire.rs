//! Retire the former library copies after the official bundles are installed.
//! Preserve the old tree outside discovery so local edits are recoverable.
use super::{operations, registry, Roots};
use crate::{
    error::{other, Result},
    storage::Db,
    workspace::home::NoEndingHome,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub(crate) fn retire_builtin_sources(db: &Db, home: &NoEndingHome) -> Result<()> {
    retire(db, home, Roots::current)
}

fn retire(db: &Db, home: &NoEndingHome, roots: impl FnOnce() -> Result<Roots>) -> Result<()> {
    let _guard = super::MUTATION
        .lock()
        .map_err(|_| other("配置操作锁不可用"))?;
    let mut registry = registry::load(db)?;
    let mut sources = BTreeMap::new();
    let mut keys = Vec::new();
    for name in ["noending", "noending-tasks"] {
        let key = format!("skills.{name}_initialized");
        let initialized = db.get_setting(&key)?.is_some();
        if initialized {
            keys.push(key);
        }
        // A relocated Home can still point at its original library.
        let local = home.root.join("skills").join(name);
        let suffix = Path::new("skills").join(name).join("SKILL.md");
        let registered = registry
            .sources
            .iter()
            .filter(|s| s.name == name && Path::new(&s.path).ends_with(&suffix))
            .filter_map(|s| Path::new(&s.path).parent());
        for dir in registered.chain(std::iter::once(local.as_path())) {
            let marker = dir.join(format!(".{name}"));
            if !dir.is_absolute()
                || operations::is_link(dir)
                || operations::is_link(dir.parent().unwrap())
                || operations::is_link(&marker)
            {
                continue;
            }
            let owned =
                marker.is_file() && fs::read_to_string(&marker).ok().as_deref() == Some(name);
            if owned || (initialized && dir == local && !dir.try_exists()?) {
                let path = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
                sources.insert(path, owned);
            }
        }
    }
    if !sources.is_empty() {
        let roots = roots()?;
        let cwds: Vec<PathBuf> = db
            .list_workspace_paths()?
            .into_iter()
            .map(|p| PathBuf::from(p.canonical_path))
            .collect();
        for (dir, owned) in sources {
            let file = dir.join("SKILL.md");
            let id = super::source_id(&file.to_string_lossy());
            if !owned && super::find_source(&registry, &id).is_none() {
                continue;
            }
            operations::remove_source_links(&roots, &cwds, &id, &dir)?;
            if owned {
                let backup = dir.parent().unwrap().parent().unwrap().join(format!(
                    ".retired-{}-{}",
                    dir.file_name().unwrap().to_string_lossy(),
                    uuid::Uuid::new_v4()
                ));
                fs::rename(&dir, backup)?;
            }
            super::remove_source(&mut registry, &id);
            registry::save(db, &registry)?;
            super::invalidate_catalog();
        }
    }
    for key in keys {
        db.delete_setting(&key)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent, skills, workspace::wiring::WorkspaceLayer};

    #[test]
    #[cfg_attr(all(windows, feature = "embedded-tests"), ignore = "junctions")]
    fn upgrade_retires_owned_sources_and_links_only_once() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = NoEndingHome::new(root.join("work").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let db = Db::open(&home.db_path).unwrap();
        let roots = Roots {
            home: root.join("user"),
            codex: root.join("codex"),
            claude: root.join("claude"),
            pi: root.join("pi"),
            dsh: root.join("dsh"),
        };
        let project = agent::create_profile(
            &db,
            &home,
            &WorkspaceLayer::new(&home),
            agent::AgentCreate {
                name: "Test".into(),
                agents: None,
            },
        )
        .unwrap();
        let cwd = PathBuf::from(
            &db.list_workspace_paths_for_project(&project.id).unwrap()[0].canonical_path,
        );
        let mut registry = registry::SkillRegistry::default();
        let custom = root.join("external/skills/noending");
        let mut links = Vec::new();
        for (name, dir) in [
            ("noending", home.root.join("skills/noending")),
            (
                "noending-tasks",
                root.join("previous/skills/noending-tasks"),
            ),
            ("noending", custom.clone()),
        ] {
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: sample\n---\nPersonal edits"),
            )
            .unwrap();
            let info = skills::register_source_dir(&dir).unwrap();
            skills::register_source(&mut registry, &info.source_path, name, &info.description);
            if dir == custom {
                continue;
            }
            fs::write(dir.join(format!(".{name}")), name).unwrap();
            db.set_setting(&format!("skills.{name}_initialized"), "true")
                .unwrap();
            for loc in skills::inventory::locations(&roots, Some(&cwd))
                .into_iter()
                .filter(|l| l.agent.is_none())
            {
                skills::link_skill(&roots, Some(&cwd), &dir, &loc.id).unwrap();
                links.push(PathBuf::from(loc.path).join(name));
            }
        }
        registry::save(&db, &registry).unwrap();
        assert!(links.iter().all(|p| p.join("SKILL.md").is_file()));
        retire(&db, &home, || Ok(roots.clone())).unwrap();
        retire(&db, &home, || {
            panic!("second launch should not scan native roots")
        })
        .unwrap();
        assert!(links.iter().all(|p| p.symlink_metadata().is_err()));
        let retained = registry::load(&db).unwrap();
        assert_eq!(retained.sources.len(), 1);
        assert_eq!(
            Path::new(&retained.sources[0].path),
            custom.join("SKILL.md").canonicalize().unwrap()
        );
        for (parent, name) in [
            (&home.root, "noending"),
            (&root.join("previous"), "noending-tasks"),
        ] {
            assert!(db
                .get_setting(&format!("skills.{name}_initialized"))
                .unwrap()
                .is_none());
            assert!(!parent.join("skills").join(name).exists());
            let backup = fs::read_dir(parent)
                .unwrap()
                .flatten()
                .find(|e| e.file_name().to_string_lossy().starts_with(".retired-"))
                .unwrap();
            assert!(fs::read_to_string(backup.path().join("SKILL.md"))
                .unwrap()
                .contains("Personal edits"));
        }
    }
}
