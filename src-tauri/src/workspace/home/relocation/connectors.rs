//! Connector hand-off authority comes from the committed desktop bootstrap,
//! outside both Homes. Never accept a claim written inside a supplied Home.
use super::*;
use std::sync::Mutex;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Origin {
    pub(crate) root: String,
    connector: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Committed {
    #[serde(flatten)]
    pointer: BootstrapPointer,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    relocated_from: Vec<Origin>,
}

// A caller of prepare_home_with can supply its own bootstrap. Only a successful
// publication may register that trusted path, never CLI --home or connector args.
static PUBLISHED: Mutex<BTreeMap<PathBuf, PathBuf>> = Mutex::new(BTreeMap::new());

fn read(path: &Path, current: &str) -> Vec<Origin> {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Committed>(&b).ok())
        .filter(|p| p.pointer.current_home.as_deref() == Some(current))
        .map(|p| p.relocated_from)
        .unwrap_or_default()
}

pub(in crate::workspace::home) fn save(
    pointer: &BootstrapPointer,
    path: &Path,
    from: Option<&Path>,
) -> Result<()> {
    let current = pointer.current_home.as_deref().unwrap_or_default();
    let mut origins = read(path, from.and_then(Path::to_str).unwrap_or(current));
    if let Some(old) = from {
        let old_root = old.to_str().ok_or_else(|| other("原存储目录编码无效"))?;
        origins.retain(|o| o.root != old_root && o.root != current);
        let base = old.canonicalize()?;
        origins.push(Origin {
            root: old_root.to_owned(),
            connector: vault::physical(&base, Path::new("data")).join("desktop-connector/ne"),
        });
    }
    let record = Committed {
        pointer: pointer.clone(),
        relocated_from: origins,
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = super::super::pointer_staging_path(path);
    // Never write through a link left at the previous staging name.
    if exists(&temp)? {
        real(&temp, false)?;
        fs::remove_file(&temp)?;
    }
    let mut out = File::create_new(&temp)?;
    out.write_all(&serde_json::to_vec_pretty(&record)?)?;
    out.sync_all()?;
    drop(out);
    fs::rename(temp, path)?;
    if let Some(parent) = path.parent() {
        let _ = sync_dir(parent);
    }
    if from.is_some() {
        PUBLISHED
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(PathBuf::from(current), path.to_owned());
    }
    Ok(())
}

pub(crate) fn origins(current: &str) -> Vec<Origin> {
    let path = PUBLISHED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(Path::new(current))
        .cloned()
        .or_else(super::super::default_pointer_path);
    path.map(|p| read(&p, current)).unwrap_or_default()
}

impl Origin {
    pub(crate) fn command_matches(&self, command: &str, new_command: &Path) -> bool {
        #[cfg(windows)]
        {
            return new_command.to_str() == Some(command)
                && crate::external_session::trusted_launch::managed_connector_path(command);
        }
        #[cfg(not(windows))]
        {
            let _ = new_command;
            self.connector.to_str() == Some(command)
                || Path::new(&self.root)
                    .join("data/desktop-connector/ne")
                    .to_str()
                    == Some(command)
        }
    }
}
