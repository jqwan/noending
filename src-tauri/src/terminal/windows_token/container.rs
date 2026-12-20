//! All embedded tools use PSEC to allow only the current project roots
//! and tool runtime, including descendants with independent DACLs.
//! ABI and v1.0 schema: microsoft/mxc, external/windows-sdk/ProcessSecurityEnvironment.fbs.
use super::{check, wide};
use flatbuffers::FlatBufferBuilder;
use std::{
    ffi::OsStr,
    io,
    mem::size_of,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HANDLE, HMODULE},
    System::{
        LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
        Threading::{UpdateProcThreadAttribute, LPPROC_THREAD_ATTRIBUTE_LIST},
    },
};

type Query = unsafe extern "system" fn(*mut u64) -> i32;
type Create = unsafe extern "system" fn(*const u8, u32, u32, *mut HANDLE) -> i32;
type Close = unsafe extern "system" fn(HANDLE);
const FILE_SYSTEM_DENY: u64 = 1;
const SECURITY_ENVIRONMENT: usize = 0x20023; // ProcThreadAttributeValue(35, false, true, false)

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: each successful LoadLibraryExW contributes one reference.
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

fn supported_library() -> Option<Library> {
    // SAFETY: only load the system DLL. Older systems may lack the module,
    // the API or specifically filesystem deny support.
    unsafe {
        let name = wide(OsStr::new("processmodel.dll"));
        let handle = LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if handle.is_null() {
            return None;
        }
        let lib = Library(handle);
        let query: Query = std::mem::transmute(GetProcAddress(
            handle,
            c"QueryProcessSecurityEnvironmentSupport".as_ptr().cast(),
        )?);
        let mut flags = 0;
        (query(&mut flags) >= 0 && flags & FILE_SYSTEM_DENY != 0).then_some(lib)
    }
}

pub(in crate::terminal) fn supported() -> bool {
    supported_library().is_some()
}

pub(super) struct Container {
    handle: HANDLE,
    close: Close,
    _lib: Library,
}

impl Container {
    pub(super) fn create(request: &[u8]) -> io::Result<Self> {
        let lib = supported_library().ok_or(io::ErrorKind::Unsupported)?;
        let policy: Policy = serde_json::from_slice(request)?;
        let policy = encode(&policy.rw, &policy.ro, &policy.deny);
        // SAFETY: signatures from the Windows PSEC API. Keep processmodel
        // loaded through CloseProcessSecurityEnvironment, even on failure.
        unsafe {
            let create: Create = std::mem::transmute(
                GetProcAddress(lib.0, c"CreateProcessSecurityEnvironment".as_ptr().cast())
                    .ok_or(io::ErrorKind::Unsupported)?,
            );
            let close: Close = std::mem::transmute(
                GetProcAddress(lib.0, c"CloseProcessSecurityEnvironment".as_ptr().cast())
                    .ok_or(io::ErrorKind::Unsupported)?,
            );
            let mut handle = null_mut();
            let hr = create(
                policy.as_ptr(),
                policy.len().try_into().map_err(io::Error::other)?,
                0,
                &mut handle,
            );
            if hr < 0 || handle.is_null() {
                return Err(io::Error::other(format!(
                    "Windows 终端隔离策略创建失败 (0x{hr:08x})"
                )));
            }
            Ok(Self {
                handle,
                close,
                _lib: lib,
            })
        }
    }

    pub(super) unsafe fn attach(&self, attrs: LPPROC_THREAD_ATTRIBUTE_LIST) -> io::Result<()> {
        // SAFETY: the caller reserves one attribute and keeps self alive
        // until after DeleteProcThreadAttributeList.
        unsafe {
            check(UpdateProcThreadAttribute(
                attrs,
                0,
                SECURITY_ENVIRONMENT,
                (&raw const self.handle).cast(),
                size_of::<HANDLE>(),
                null_mut(),
                null(),
            ))
        }
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        // SAFETY: unique owned PSEC handle, not a CloseHandle object.
        unsafe {
            (self.close)(self.handle);
        }
    }
}

fn local(path: &Path) -> io::Result<String> {
    let path = path.canonicalize()?;
    if path.parent().is_none()
        || !matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    path.to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(str::to_owned)
        .ok_or(io::ErrorKind::InvalidData.into())
}

// More specific grants override parent denials. Never grant a descendant
// from PATH, a custom tool store or a project redirect. Only the exact own
// archive, already validated by FileScope and the ACL lease, may be nested.
pub(in crate::terminal) fn policy(
    home: &Path,
    previous: &[std::path::PathBuf],
    own: Option<&Path>,
    writable: &[&Path],
    readable: &[&Path],
    hook: Option<&Path>,
    nested: &[&Path],
) -> io::Result<Vec<u8>> {
    use crate::workspace::is_within;
    let mut deny = vec![local(home)?];
    for old in previous {
        deny.push(local(old)?);
    }
    // The ACL layer pins these physical paths. Do not follow an alias
    // to a different archive (or to a control directory) when making a grant.
    if let Some(path) = own {
        if path.canonicalize()? != path || path.parent() != Some(home.join("agents").as_path()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    let owner = own.map(local).transpose()?;
    // The TEMP parent can be writable. Deny every session's identity files
    // and grant only the current hook directory, read-only.
    let hook = if let Some(path) = hook {
        let root = super::super::identity::windows_resource_root().canonicalize()?;
        let dir = path.canonicalize()?;
        let key = local(&dir)?;
        if dir.parent() != Some(&root) || deny.iter().any(|d| is_within(&key, d)) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        deny.push(local(&root)?);
        Some(key)
    } else {
        None
    };
    // Explicit nested registrations override a broader project grant.
    // Missing paths stay denied when they appear later.
    for path in nested {
        let value = if path.try_exists()? {
            local(path)?
        } else {
            path.to_str()
                .and_then(|s| s.strip_prefix(r"\\?\"))
                .ok_or(io::ErrorKind::PermissionDenied)?
                .to_owned()
        };
        if !deny.iter().any(|d| is_within(&value, d)) {
            deny.push(value);
        }
    }
    let mut rw = Vec::new();
    let mut ro = Vec::new();
    for (entries, result) in [(writable, &mut rw), (readable, &mut ro)] {
        for path in entries {
            let dir = local(path)?;
            if deny.iter().any(|d| is_within(&dir, d)) {
                if owner.as_ref() == Some(&dir) {
                    continue;
                }
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if !result.contains(&dir) {
                result.push(dir);
            }
        }
    }
    if let Some(dir) = owner {
        rw.push(dir);
    }
    ro.retain(|path| !rw.iter().any(|p| is_within(path, p)));
    ro.extend(hook);
    Ok(serde_json::to_vec(&Policy { rw, ro, deny })?)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Policy {
    rw: Vec<String>,
    ro: Vec<String>,
    deny: Vec<String>,
}

fn encode(rw: &[String], ro: &[String], deny: &[String]) -> Vec<u8> {
    // vtable slots in the stable PSEC 1.0 schema. No generated SDK or
    // external runtime DLL is required. Egress preserves CLI networking.
    let mut b = FlatBufferBuilder::new();
    let capabilities = b.create_string("internetClient,privateNetworkClientServer,networkLoopback");
    let [write, read, blocked] = [rw, ro, deny].map(|paths| {
        let offsets = paths.iter().map(|p| b.create_string(p)).collect::<Vec<_>>();
        b.create_vector(&offsets)
    });
    let endpoint = b.start_table();
    b.push_slot_always(4, 1u8); // EndpointPolicy.default_action = allow
    let egress = b.end_table(endpoint);
    let network = b.start_table();
    b.push_slot_always(6, egress);
    let network = b.end_table(network);
    let root = b.start_table();
    b.push_slot_always(4, 1u32); // inline SchemaVersion { major: 1u16, minor: 0u16 }
    b.push_slot_always(6, capabilities);
    b.push_slot_always(12, write);
    b.push_slot_always(14, read);
    b.push_slot_always(16, blocked);
    b.push_slot_always(18, network);
    let root = b.end_table(root);
    b.finish(root, Some("PSEC"));
    b.finished_data().to_vec()
}

#[test]
fn nested_tool_or_path_grants_cannot_override_protected_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let old = tmp.path().join("retired");
    let store = home.join("data/.codex");
    let bin = old.join("tools");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    for (rw, ro) in [
        (vec![store.as_path()], vec![]),
        (vec![], vec![bin.as_path()]),
    ] {
        assert_eq!(
            policy(&home, std::slice::from_ref(&old), None, &rw, &ro, None, &[])
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}

#[test]
fn grants_are_explicit_and_nested_projects_stay_private() {
    let temp = tempfile::tempdir().unwrap();
    let root = local(temp.path()).unwrap();
    let root = Path::new(&root);
    let home = root.join("home");
    let old = root.join("previous");
    let tool = root.join("worker");
    let reserved = root.join("system");
    let ordinary = root.join("普通项目");
    for path in [&home, &old, &tool, &reserved, &ordinary] {
        std::fs::create_dir(path).unwrap();
    }
    let vault = home.join("vault");
    std::fs::create_dir(&vault).unwrap();
    junction::create(&vault, root.join("alias")).unwrap();
    let foreign = ordinary.join("another-project");
    std::fs::create_dir(&foreign).unwrap();
    let request = policy(
        &home,
        std::slice::from_ref(&old),
        None,
        &[&ordinary],
        &[&tool],
        None,
        &[&foreign],
    )
    .unwrap();
    let grants: Policy = serde_json::from_slice(&request).unwrap();
    assert_eq!(grants.rw, [local(&ordinary).unwrap()]);
    assert_eq!(grants.ro, [local(&tool).unwrap()]);
    assert_eq!(
        grants.deny,
        [
            local(&home).unwrap(),
            local(&old).unwrap(),
            local(&foreign).unwrap()
        ]
    );
    assert!(policy(&home, &[], None, &[&root.join("alias")], &[], None, &[]).is_err());
    assert!(policy(
        &home,
        &[],
        None,
        &[&ordinary],
        &[&foreign],
        None,
        &[&foreign]
    )
    .is_err());
}
