//! Codex on Windows without PSEC. Protect existing objects and inherit onto
//! newly created descendants. Same-volume moves can preserve an external DACL,
//! so rescan on every launch. Keep NoEnding's own staging directories covered.
use super::*;
use crate::terminal::isolation::windows::{physical_entry, CODEX_TREES, PROTECT_NAMES};
use std::fs;
use uuid::Uuid;

const TREE: u32 = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
const CHILDREN: u32 = TREE | INHERIT_ONLY_ACE;
const OWN: u32 = DELETE | WRITE_DAC | WRITE_OWNER | FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA;

pub(super) struct Scope {
    roots: Vec<PathBuf>,
    owner: Option<Uuid>,
}

impl Scope {
    pub(super) fn new(root: &Path, previous: &[PathBuf], owner: Option<Uuid>) -> Self {
        Self {
            roots: std::iter::once(root.to_owned())
                .chain(previous.iter().cloned())
                .collect(),
            owner,
        }
    }

    pub(super) fn id(&self, seed: Uuid) -> Uuid {
        let namespace = Boundary::marker(seed, b"codex-acl-v1");
        self.owner
            .map_or(namespace, |id| Boundary::marker(namespace, id.as_bytes()))
    }

    pub(super) fn install(self, seed: Uuid) -> io::Result<Lease> {
        let mut lease = Lease::with_id(self.id(seed))?;
        // Materialize lazy internal roots before attaching inheritance. Never
        // put a recursive template on Home itself (it may contain user code).
        for name in ["agents", "terminal-state", "mailbox-images"] {
            let path = self.roots[0].join(name);
            if !path.try_exists()? {
                fs::create_dir_all(&path)?;
            }
        }
        let pins = self.visit(&lease.marker, false);
        lease.compat = Some(self);
        for (path, mask, file) in pins? {
            lease.checks.push((path, mask));
            lease.files.push((file, 0));
        }
        Ok(lease)
    }

    pub(super) fn refresh(&self, marker: &Marker) -> io::Result<()> {
        self.visit(marker, false).map(drop)
    }

    pub(super) fn remove(&self, marker: &Marker) -> io::Result<()> {
        self.visit(marker, true).map(drop)
    }

    fn visit(&self, marker: &Marker, remove: bool) -> io::Result<Vec<(PathBuf, u32, File)>> {
        let mut pins = Vec::new();
        for (index, root) in self.roots.iter().enumerate() {
            let owner = self.owner.filter(|_| index == 0);
            let own = owner.map(|id| root.join("agents").join(id.to_string()));
            let root_mask = if own.is_some() {
                PROTECT_NAMES
            } else {
                FILE_ALL_ACCESS
            };
            let dir = Lease::open(root)?;
            edit(&dir, marker, if remove { 0 } else { root_mask }, 0)?;
            pins.push((root.clone(), root_mask, dir));
            for name in CODEX_TREES {
                let path = root.join(name);
                // Rollback must still release the other trees if a path was redirected.
                let present = if remove {
                    path.try_exists()?
                } else {
                    physical_entry(&path)?
                };
                if !present {
                    continue;
                }
                if *name == "agents" && own.is_some() {
                    let agents = Lease::open(&path)?;
                    edit(&agents, marker, if remove { 0 } else { PROTECT_NAMES }, 0)?;
                    edit(
                        &agents,
                        marker,
                        if remove { 0 } else { FILE_ALL_ACCESS },
                        CHILDREN,
                    )?;
                    pins.push((path.clone(), PROTECT_NAMES, agents));
                    for entry in path.read_dir()? {
                        let peer = entry?.path();
                        if Some(&peer) == own.as_ref() {
                            let file = Lease::open(&peer)?;
                            edit(&file, marker, if remove { 0 } else { OWN }, 0)?;
                            pins.push((peer, OWN, file));
                        } else {
                            tree(root, &peer, marker, remove)?;
                        }
                    }
                } else if let Some(file) = tree(root, &path, marker, remove)? {
                    pins.push((path, FILE_ALL_ACCESS, file));
                }
            }
        }
        Ok(pins)
    }
}

// Hold ancestors against rename while descending, then release internal
// directories so the host can still atomically publish files and profiles.
fn tree(root: &Path, path: &Path, marker: &Marker, remove: bool) -> io::Result<Option<File>> {
    let file = match Lease::open(path) {
        // Never follow or change a foreign object, including on rollback.
        Err(e)
            if remove
                && matches!(
                    e.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData
                ) =>
        {
            return Ok(None)
        }
        other => other?,
    };
    let directory = file.metadata()?.is_dir();
    let flags = if directory { TREE } else { 0 };
    edit(
        &file,
        marker,
        if remove { 0 } else { FILE_ALL_ACCESS },
        flags,
    )?;
    if remove {
        edit(&file, marker, 0, flags | INHERITED_ACE)?;
    }
    if directory {
        for child in path.read_dir()? {
            let child = child?.path();
            match tree(root, &child, marker, remove) {
                Err(e) if e.kind() == io::ErrorKind::NotFound && !child.try_exists()? => (),
                result => {
                    result?;
                }
            }
        }
    }
    Ok(directory.then_some(file))
}

#[cfg(test)]
#[test]
#[ignore = "requires a Windows desktop terminal with ACL and restricted token support"]
fn windows_terminal_integration_codex_acl_follows_publication_and_recovers_after_the_last_worker() {
    use crate::terminal::windows_token::Job;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = NoEndingHome::new(root.join("home").to_str().unwrap(), None).unwrap();
    home.ensure_dirs().unwrap();
    let _access = home.acquire_access().unwrap();
    let _db = crate::storage::Db::open(&home.db_path).unwrap();
    let id = Uuid::new_v4();
    let own = format!(r"home\agents\{id}\notes");
    let peer = r"home\agents\peer\docs\notes";
    let credential = r"home\vault\data\control";
    for path in [own.as_str(), peer, credential] {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "before").unwrap();
    }
    let acquire = || Boundary::acquire(&home, Some(&root));
    let boundary = acquire().unwrap();
    let policy = |layout| Marker::from_id(boundary.policy(layout, true).unwrap().0).unwrap();
    let ordinary = policy(Layout::Private);
    let owner = policy(Layout::Owner(id));
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let run = |marker: &Marker, command: &str| {
        Job::probe(marker, &exe, &format!("/d /c {command}"), temp.path(), true)
            .unwrap()
            .wait()
            .unwrap()
            == 0
    };
    let read = |marker: &Marker, path: &str| run(marker, &format!("type {path} >nul"));
    assert!(read(&owner, &own));
    assert!(run(&owner, &format!("echo mine >>{own}")));
    assert!(fs::read_to_string(root.join(&own))
        .unwrap()
        .contains("mine"));
    assert!(!read(&ordinary, &own));
    assert!(!read(&owner, peer));
    assert!(!run(&owner, &format!("echo changed >{peer}")));
    assert!(!run(
        &owner,
        &format!(r"%SystemRoot%\System32\cmd.exe /d /c type {credential} >nul")
    ));
    assert!(run(&ordinary, "echo allowed >project.txt"));
    let stage = home.runtime_dir.join("agent-create-test");
    fs::create_dir_all(stage.join("nested")).unwrap();
    fs::write(stage.join("nested/new"), "new").unwrap();
    fs::rename(&stage, home.root.join("agents/new")).unwrap();
    crate::cli::transport::publish_private(&root.join(credential), "after").unwrap();
    let new = r"home\agents\new\nested\new";
    let remote = r"home\vault\remote\new";
    fs::write(root.join(remote), "secret").unwrap();
    for path in [credential, new, remote, peer] {
        for marker in [&owner, &ordinary] {
            assert!(!read(marker, path), "{path}");
        }
    }
    let incoming = r"home\agents\peer\imported";
    fs::rename(root.join("project.txt"), root.join(incoming)).unwrap();
    let again = policy(Layout::Owner(id));
    assert!(!read(&again, incoming));
    let worker = worker_lock(&home.root, false).unwrap();
    drop(boundary);
    assert!(acquire().is_err());
    assert!(!read(&owner, new));
    drop(worker);
    let _recovered = acquire().unwrap();
    for path in [credential, new, remote, peer, incoming] {
        assert!(read(&owner, path), "{path}");
        assert!(read(&ordinary, path), "{path}");
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a Windows desktop terminal with ACL and restricted token support"]
fn windows_terminal_integration_codex_acl_rejects_shared_files_and_protects_retired_archives() {
    use crate::terminal::windows_token::Job;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("active");
    let old = root.join("old");
    let id = Uuid::new_v4();
    let path = format!(r"agents\{id}\notes");
    for base in [&home, &old] {
        let notes = base.join(&path);
        fs::create_dir_all(notes.parent().unwrap()).unwrap();
        fs::write(notes, "fixture").unwrap();
    }
    let seed = Uuid::new_v4();
    let scope = || Scope::new(&home, std::slice::from_ref(&old), Some(id));
    let marker = Marker::from_id(scope().id(seed)).unwrap();
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let read = |name: &str| {
        Job::probe(
            &marker,
            &exe,
            &format!("/d /c type {name} >nul"),
            temp.path(),
            true,
        )
        .unwrap()
        .wait()
        .unwrap()
            == 0
    };
    let alias = home.join("agents/alias");
    fs::write(root.join("outside"), "project").unwrap();
    fs::hard_link(root.join("outside"), &alias).unwrap();
    assert!(scope().install(seed).is_err());
    assert!(read("outside"));
    fs::remove_file(alias).unwrap();
    let teams = home.join("vault/teams");
    fs::create_dir_all(&teams).unwrap();
    fs::write(teams.join("notes"), "keep").unwrap();
    fs::write(home.join("vault/.noending-v1"), []).unwrap();
    junction::create(&teams, home.join("teams")).unwrap();
    assert!(scope().install(seed).is_err());
    fs::remove_dir(home.join("teams")).unwrap();
    let lease = scope().install(seed).unwrap();
    assert!(!read(r"active\vault\teams\notes"));
    assert!(read(&format!(r"active\{path}")));
    assert!(!read(&format!(r"old\{path}")));
    drop(lease);
    assert!(read(r"active\vault\teams\notes"));
    assert!(read(&format!(r"old\{path}")));
}
