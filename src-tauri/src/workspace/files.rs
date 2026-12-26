//! Read-only project file browsing. Files are opened relative to a registered
//! directory handle; client input consists only of individual entry names.
mod locations;
pub use locations::{locate, FileLocation};

use base64::Engine;
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::fs::{Dir, File, Metadata, OpenOptions};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    ffi::OsStr,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use crate::{
    domain::{Project, ProjectPurpose, WorkspacePath},
    error::{other, Result},
    storage::Db,
    workspace::{archive_paths, home::NoEndingHome, is_within, wiring::HomePolicy},
};

const PAGE_SIZE: usize = 200;
const PREVIEW_BYTES: usize = 1024 * 1024;
const MAX_DEPTH: usize = 128;

/// A session's file sidebar needs registered roots without loading the project's
/// session history, workstreams or agent profile.
#[derive(Serialize)]
pub struct ProjectFileRoots {
    project: Project,
    purpose: Option<ProjectPurpose>,
    workspace_paths: Vec<WorkspacePath>,
}

pub fn roots(
    db: &Db,
    project_id: &str,
    policy: &dyn crate::workspace::project::WorkspacePolicy,
) -> Result<Option<ProjectFileRoots>> {
    let Some(project) = db.get_project(project_id)? else {
        return Ok(None);
    };
    let workspace_paths = db.list_workspace_paths_for_project(project_id)?;
    let paths = workspace_paths
        .iter()
        .map(|p| p.canonical_path.clone())
        .collect::<Vec<_>>();
    let purpose = crate::workspace::project::project_purpose(project_id, &paths, policy);
    Ok(Some(ProjectFileRoots {
        project,
        purpose,
        workspace_paths,
    }))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EntryKind {
    Directory,
    File,
    Unavailable,
}

#[derive(Debug, Serialize)]
pub struct FileEntry {
    name: String,
    kind: EntryKind,
}

#[derive(Debug, Serialize)]
pub struct DirectoryPage {
    entries: Vec<FileEntry>,
    next_cursor: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PreviewKind {
    Text,
    Binary,
}

#[derive(Debug, Serialize)]
pub struct FilePreview {
    revision: String,
    kind: PreviewKind,
    text: Option<String>,
    size: u64,
    truncated: bool,
}

struct FileScope {
    root_path: PathBuf,
    root: Dir,
    excluded_paths: Vec<String>,
    excluded_directories: HashSet<(u64, u64)>,
}

/// Git operates recursively. A root with protected subtrees cannot safely
/// expose a repository-wide status, diff or mutation.
pub(crate) fn git_root(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    root_id: &str,
) -> Result<PathBuf> {
    let scope = FileScope::open(db, home, project_id, root_id)?;
    if scope
        .excluded_paths
        .iter()
        .any(|p| within(Path::new(p), &scope.root_path.to_string_lossy()))
    {
        return Err(other(
            "工作目录包含受保护的子目录或其他项目，不能执行 Git 操作",
        ));
    }
    Ok(scope.root_path)
}

impl FileScope {
    fn open(db: &Db, home: &NoEndingHome, project_id: &str, root_id: &str) -> Result<Self> {
        let rows = db.list_workspace_paths()?;
        let root = rows
            .iter()
            .find(|row| row.id == root_id && row.project_id == project_id)
            .ok_or_else(|| other("工作目录未关联到当前项目。"))?;
        Self::from_registry(db, home, root, &rows)
    }

    fn from_registry(
        db: &Db,
        home: &NoEndingHome,
        row: &WorkspacePath,
        rows: &[WorkspacePath],
    ) -> Result<Self> {
        let project_id = row.project_id.as_str();
        let root_path = system_alias(Path::new(&row.canonical_path), true)?.into_owned();
        let base = system_alias(&home.root, true)?;
        let root = open_registered_directory(&root_path)?;
        let home_path = home.root_str();
        let physical_home = home.root.canonicalize().ok();
        let root_in_home = within(&root_path, &home_path)
            || physical_home
                .as_ref()
                .is_some_and(|path| within(&root_path, &path.to_string_lossy()));
        if root_in_home
            && archive_paths::owner(
                &db.read(),
                &HomePolicy::new(home),
                &root_path.to_string_lossy(),
            )?
            .is_some_and(|owner| owner != project_id)
        {
            return Err(other("该工作目录不属于当前项目。"));
        }

        let mut excluded_paths: Vec<String> = rows
            .iter()
            .filter(|row| row.project_id != project_id)
            .map(|row| {
                let other = Path::new(&row.canonical_path);
                let other = system_alias(other, false).unwrap_or(Cow::Borrowed(other));
                other.into_owned()
            })
            .filter(|other| within(other, &root_path.to_string_lossy()))
            .map(|other| other.to_string_lossy().into_owned())
            .collect();
        let archives = base.join("agents");
        let archive_id = crate::storage::agent_profiles::path_for_project(&db.read(), project_id)?;
        let own = archive_id
            .and_then(|id| {
                rows.iter()
                    .find(|r| r.id == id && r.project_id == project_id)
            })
            .and_then(|r| Path::new(&r.canonical_path).canonicalize().ok())
            .is_some_and(|path| {
                let key = |p: &Path| {
                    super::identity::observed_key(&p.to_string_lossy(), super::PathStyle::current())
                };
                path.parent()
                    .is_some_and(|parent| key(parent) == key(&archives))
                    && (within(&root_path, &path.to_string_lossy())
                        || (root_path.parent()
                            == Some(archives.join(".noending-worktrees").as_path())
                            && super::item_worktrees::managed(&db.read(), &row.id)
                                .unwrap_or(false)
                            && root_path
                                .canonicalize()
                                .is_ok_and(|dir| super::archive_git::linked(&path, &dir))))
            });
        // Desktop file browsing never inherits a terminal grant. An agent's
        // own registered archive is the sole exception inside the vault.
        // A registered Home (or its ancestor) must not expose service
        // credentials, terminal admission records or live control channels.
        for part in ["runtime", ".access", "terminal-state"] {
            excluded_paths.push(base.join(part).to_string_lossy().into_owned());
        }
        if !own {
            for part in ["vault", "agents", "teams"] {
                excluded_paths.push(base.join(part).to_string_lossy().into_owned());
            }
        }
        if let Ok(data) = home.data_dir.canonicalize() {
            excluded_paths.push(data.to_string_lossy().into_owned());
        }
        let excluded_directories = excluded_paths
            .iter()
            .filter_map(|path| {
                Dir::open_ambient_dir(path, cap_std::ambient_authority())
                    .ok()
                    .and_then(|directory| directory.dir_metadata().ok())
                    .map(|meta| file_identity(&meta))
            })
            .collect();
        let scope = Self {
            root_path,
            root,
            excluded_paths,
            excluded_directories,
        };
        scope.check_directory(&scope.root_path, &scope.root)?;
        Ok(scope)
    }

    fn excludes(&self, path: &Path) -> bool {
        self.excluded_paths
            .iter()
            .any(|excluded| within(path, excluded))
    }

    fn check_directory(&self, path: &Path, directory: &Dir) -> Result<()> {
        let metadata = directory.dir_metadata()?;
        if !plain_directory(&metadata)
            || self.excludes(path)
            || self
                .excluded_directories
                .contains(&file_identity(&metadata))
        {
            return Err(other("该目录超出当前项目的浏览范围。"));
        }
        Ok(())
    }

    fn directory(&self, path: &[String]) -> Result<(Dir, PathBuf)> {
        if path.len() > MAX_DEPTH {
            return Err(other("目录层级超过浏览范围。"));
        }
        let mut directory = self.root.try_clone()?;
        let mut location = self.root_path.clone();
        for name in path {
            let name = component(name)?;
            let meta = directory.symlink_metadata(name).map_err(entry_error)?;
            if !plain_directory(&meta) {
                return Err(other("只能展开项目内的普通目录。"));
            }
            location.push(name);
            directory = directory.open_dir_nofollow(name).map_err(entry_error)?;
            self.check_directory(&location, &directory)?;
        }
        Ok((directory, location))
    }
}

pub fn list(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    root_id: &str,
    path: &[String],
    cursor: Option<&str>,
) -> Result<DirectoryPage> {
    let scope = FileScope::open(db, home, project_id, root_id)?;
    let (directory, location) = scope.directory(path)?;
    let mut page = BTreeMap::new();
    for entry in directory.entries().map_err(entry_error)? {
        let entry = entry.map_err(entry_error)?;
        let name = entry.file_name();
        let display = entry_name(&name);
        let kind = if name
            .to_str()
            .and_then(|name| component(name).ok())
            .is_none()
            || scope.excludes(&location.join(&name))
        {
            EntryKind::Unavailable
        } else {
            // Do not use DirEntry::metadata here. On Windows its metadata
            // lacks file identity and link count. The no-follow stat uses a
            // handle and supplies those fields as well as reparse attributes.
            match directory.symlink_metadata(&name) {
                Ok(meta)
                    if plain_directory(&meta)
                        && !scope.excluded_directories.contains(&file_identity(&meta)) =>
                {
                    EntryKind::Directory
                }
                Ok(meta) if plain_file(&meta) => EntryKind::File,
                _ => EntryKind::Unavailable,
            }
        };
        let order = if kind == EntryKind::Directory {
            '0'
        } else {
            '1'
        };
        let key = format!("{order}:{display}");
        if cursor.is_some_and(|cursor| key.as_str() <= cursor) {
            continue;
        }
        page.insert(
            key,
            FileEntry {
                name: display,
                kind,
            },
        );
        if page.len() > PAGE_SIZE + 1 {
            page.pop_last();
        }
    }
    let next_cursor = if page.len() > PAGE_SIZE {
        page.pop_last();
        page.last_key_value().map(|(key, _)| key.clone())
    } else {
        None
    };
    Ok(DirectoryPage {
        entries: page.into_values().collect(),
        next_cursor,
    })
}

pub fn read(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    root_id: &str,
    path: &[String],
) -> Result<FilePreview> {
    // Editors may update in place or replace the path while the prefix is being
    // read. Retry once with a fresh scope and handle; never pair mixed bytes
    // with a newer revision that would keep the preview looking current.
    for _ in 0..2 {
        let scope = FileScope::open(db, home, project_id, root_id)?;
        let (file, meta) = open_file(&scope, path)?;
        let before = handle_revision(&file, &meta);
        if let Some(preview) = read_stable_preview(&file, &meta, before)? {
            return Ok(preview);
        }
    }
    Err(other("文件正在变化，请稍后重试。"))
}

pub fn revision(
    db: &Db,
    home: &NoEndingHome,
    project_id: &str,
    root_id: &str,
    path: &[String],
) -> Result<String> {
    let scope = FileScope::open(db, home, project_id, root_id)?;
    let (file, meta) = open_file(&scope, path)?;
    Ok(handle_revision(&file, &meta))
}

fn read_stable_preview(
    file: &File,
    meta: &Metadata,
    before: String,
) -> Result<Option<FilePreview>> {
    let mut bytes = Vec::new();
    file.take(PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(entry_error)?;
    let after = file.metadata().map_err(entry_error)?;
    if !plain_file(&after) || handle_revision(file, &after) != before {
        return Ok(None);
    }
    let size = meta.len().max(bytes.len() as u64);
    let truncated = bytes.len() > PREVIEW_BYTES;
    bytes.truncate(PREVIEW_BYTES);
    let text = text_preview(&bytes, truncated);
    Ok(Some(FilePreview {
        revision: before,
        kind: if text.is_some() {
            PreviewKind::Text
        } else {
            PreviewKind::Binary
        },
        text,
        size,
        truncated,
    }))
}

// Exclude access time: reading a preview must not invalidate its own revision.
#[cfg(unix)]
fn handle_revision(_file: &File, meta: &Metadata) -> String {
    use cap_std::fs::MetadataExt as NativeMetadataExt;
    let (device, inode) = file_identity(meta);
    format!(
        "{device}:{inode}:{}:{}:{}:{}:{}",
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec()
    )
}

#[cfg(windows)]
fn handle_revision(file: &File, meta: &Metadata) -> String {
    use cap_std::fs::MetadataExt as NativeMetadataExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO,
    };

    let (volume, index) = file_identity(meta);
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: the file stays open throughout the call; basic is a writable buffer
    // of exactly the type and size required by FileBasicInfo.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    // Filesystems without a change-time query still provide the handle's write
    // time, file ID and length. Ordinary previews remain available there.
    let change_time = if ok != 0 { basic.ChangeTime } else { 0 };
    format!(
        "{volume}:{index}:{}:{}:{change_time}",
        meta.len(),
        meta.last_write_time()
    )
}

fn open_file(scope: &FileScope, path: &[String]) -> Result<(File, Metadata)> {
    let (name, parents) = path.split_last().ok_or_else(|| other("请选择一个文件。"))?;
    let name = component(name)?;
    let (directory, location) = scope.directory(parents)?;
    if scope.excludes(&location.join(name)) {
        return Err(other("该文件超出当前项目的浏览范围。"));
    }
    let meta = directory.symlink_metadata(name).map_err(entry_error)?;
    if !plain_file(&meta) {
        return Err(other("只能预览项目内的普通文件。"));
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No).nonblock(true);
    let file = directory.open_with(name, &options).map_err(entry_error)?;
    let meta = file.metadata()?;
    if !plain_file(&meta) {
        return Err(other("文件已变更，无法预览。"));
    }

    Ok((file, meta))
}

fn entry_name(name: &OsStr) -> String {
    if let Some(name) = name.to_str() {
        return name.into();
    }
    let suffix = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(name.as_encoded_bytes());
    format!("{} [{}]", name.to_string_lossy(), suffix)
}

fn text_preview(bytes: &[u8], truncated: bool) -> Option<String> {
    // Windows tools commonly write BOM-marked UTF-16. Without a BOM, stick to
    // UTF-8 so arbitrary binary data isn't displayed as guessed text.
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let little_endian = bytes.starts_with(&[0xff, 0xfe]);
        let code_units = bytes[2..].chunks_exact(2);
        if !truncated && !code_units.remainder().is_empty() {
            return None;
        }
        let mut code_units: Vec<u16> = code_units
            .map(|pair| {
                if little_endian {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        if truncated
            && code_units
                .last()
                .is_some_and(|last| (0xd800..=0xdbff).contains(last))
        {
            code_units.pop();
        }
        return String::from_utf16(&code_units)
            .ok()
            .filter(|text| is_text(text));
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if truncated && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    is_text(text).then(|| text.to_string())
}

fn is_text(text: &str) -> bool {
    !text
        .bytes()
        .any(|byte| byte.is_ascii_control() && !matches!(byte, b'\n' | b'\r' | b'\t' | 0x0c))
}

#[cfg(not(windows))]
fn open_registered_directory(path: &Path) -> Result<Dir> {
    let mut parts = path.components();
    let anchor = match parts.next() {
        Some(Component::RootDir) => PathBuf::from(std::path::MAIN_SEPARATOR_STR),
        Some(Component::Prefix(prefix)) if parts.next() == Some(Component::RootDir) => {
            PathBuf::from(prefix.as_os_str()).join(std::path::MAIN_SEPARATOR_STR)
        }
        _ => return Err(other("工作目录路径无效。")),
    };
    let mut directory =
        Dir::open_ambient_dir(anchor, cap_std::ambient_authority()).map_err(root_error)?;
    for component in parts {
        let Component::Normal(name) = component else {
            return Err(other("工作目录路径无效。"));
        };
        if !plain_directory(&directory.symlink_metadata(name).map_err(root_error)?) {
            return Err(other("工作目录已被替换或指向链接，请检查项目的关联目录。"));
        }
        directory = directory.open_dir_nofollow(name).map_err(root_error)?;
        if !plain_directory(&directory.dir_metadata().map_err(root_error)?) {
            return Err(other("工作目录在打开期间发生变化，请重试。"));
        }
    }
    Ok(directory)
}

#[cfg(windows)]
fn open_registered_directory(path: &Path) -> Result<Dir> {
    use std::{
        fs,
        os::windows::{fs::MetadataExt, io::AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(other("工作目录路径无效。"));
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(other("工作目录路径无效。"));
    }
    let mut current = PathBuf::from(prefix.as_os_str()).join(std::path::MAIN_SEPARATOR_STR);
    // Inspect each component without opening the volume root for directory
    // enumeration. Restricted Windows tokens may deny that open (OS 5) while
    // allowing the registered project directory itself.
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(other("工作目录路径无效。"));
        };
        current.push(name);
        let metadata = fs::symlink_metadata(&current).map_err(root_error)?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(other("工作目录已被替换或指向链接，请检查项目的关联目录。"));
        }
    }
    let directory =
        Dir::open_ambient_dir(path, cap_std::ambient_authority()).map_err(root_error)?;
    if !plain_directory(&directory.dir_metadata().map_err(root_error)?) {
        return Err(other("工作目录在打开期间发生变化，请重试。"));
    }
    // Ancestor inspection and the final open can race. Compare the path of
    // the opened handle, not a second lookup by name, before using it.
    let handle = directory.as_raw_handle();
    let len = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, 0) };
    if len == 0 {
        return Err(root_error(io::Error::last_os_error()));
    }
    let mut buffer = vec![0u16; len as usize + 1];
    let written =
        unsafe { GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0) };
    if written == 0 || written as usize >= buffer.len() {
        return Err(root_error(io::Error::last_os_error()));
    }
    let observed =
        String::from_utf16(&buffer[..written as usize]).map_err(|_| other("工作目录路径无效。"))?;
    let key = |path: &str| super::identity::observed_key(path, super::PathStyle::Windows);
    if key(&observed) != key(&path.to_string_lossy()) {
        return Err(other("工作目录在打开期间发生变化，请重试。"));
    }
    Ok(directory)
}

fn component(name: &str) -> Result<&OsStr> {
    let mut parts = Path::new(name).components();
    if let (Some(Component::Normal(part)), None) = (parts.next(), parts.next()) {
        if part == OsStr::new(name) && !name.contains('\0') {
            #[cfg(windows)]
            if name.contains(':') || name.ends_with(['.', ' ']) {
                return Err(other("无效的文件或目录名。"));
            }
            return Ok(part);
        }
    }
    Err(other("无效的文件或目录名。"))
}

fn within(path: &Path, parent: &str) -> bool {
    let path = system_alias(path, false).expect("lexical alias mapping cannot fail");
    let parent = system_alias(Path::new(parent), false).expect("lexical alias mapping cannot fail");
    let (path, parent) = (path.to_string_lossy(), parent.to_string_lossy());
    // macOS volumes are commonly case-insensitive. The handle check also
    // covers physical aliases whose spellings are otherwise different.
    #[cfg(target_os = "macos")]
    return is_within(&path.to_lowercase(), &parent.to_lowercase());
    #[cfg(not(target_os = "macos"))]
    is_within(&path, &parent)
}

#[cfg(target_os = "macos")]
fn system_alias(path: &Path, verify: bool) -> Result<Cow<'_, Path>> {
    for (alias, expected) in [
        ("/tmp", "/private/tmp"),
        ("/var", "/private/var"),
        ("/etc", "/private/etc"),
    ] {
        let Ok(suffix) = path.strip_prefix(alias) else {
            continue;
        };
        if verify {
            // These three root-level links are created by macOS. Resolve
            // only their known target, then use no-follow opens underneath it.
            let target = std::fs::read_link(alias).map_err(root_error)?;
            if Path::new("/").join(target) != Path::new(expected) {
                return Err(other("系统目录别名的目标已变更，无法打开工作目录。"));
            }
        }
        return Ok(Cow::Owned(Path::new(expected).join(suffix)));
    }
    Ok(Cow::Borrowed(path))
}

#[cfg(not(target_os = "macos"))]
fn system_alias(path: &Path, _verify: bool) -> Result<Cow<'_, Path>> {
    Ok(Cow::Borrowed(path))
}

fn file_identity(meta: &Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

fn plain_directory(meta: &Metadata) -> bool {
    meta.is_dir() && !reparse_point(meta)
}

fn plain_file(meta: &Metadata) -> bool {
    meta.is_file() && !reparse_point(meta) && meta.nlink() == 1
}

fn reparse_point(_meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt as WindowsMetadataExt;
        return _meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0;
    }
    #[cfg(not(windows))]
    false
}

fn root_error(error: io::Error) -> crate::error::AppError {
    file_error(error, "工作目录不存在或已移走。", "无法读取工作目录。")
}

fn entry_error(error: io::Error) -> crate::error::AppError {
    file_error(
        error,
        "文件或目录不存在，可能已移走。",
        "无法读取文件或目录。",
    )
}

fn file_error(error: io::Error, missing: &str, other_message: &str) -> crate::error::AppError {
    match error.kind() {
        io::ErrorKind::NotFound => other(missing),
        io::ErrorKind::PermissionDenied => other("没有权限读取文件或目录。"),
        _ => other(format!("{other_message}（{error}）")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::Project,
        storage::{now, workspace as store},
    };
    use std::fs;

    struct Fixture {
        base: PathBuf,
        home: NoEndingHome,
        db: Db,
        _temp: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let base = temp.path().canonicalize().unwrap();
            let home =
                NoEndingHome::new(base.join("noending-home").to_str().unwrap(), None).unwrap();
            home.ensure_dirs().unwrap();
            let db = Db::open(&home.db_path).unwrap();
            for id in ["project", "other", "home"] {
                db.upsert_project(&Project {
                    id: id.into(),
                    name: id.into(),
                    git_id: None,
                    name_customized: false,
                    visibility: "normal".into(),
                    created_at: now(),
                    updated_at: now(),
                })
                .unwrap();
            }
            Self {
                _temp: temp,
                base,
                home,
                db,
            }
        }

        fn register(&self, project: &str, path: &Path) -> String {
            store::insert_workspace_path_conn(&self.db.write(), path.to_str().unwrap(), project)
                .unwrap()
        }

        fn list(&self, root: &str, path: &[&str], cursor: Option<&str>) -> Result<DirectoryPage> {
            list(&self.db, &self.home, "project", root, &names(path), cursor)
        }

        fn read(&self, root: &str, path: &[&str]) -> Result<FilePreview> {
            read(&self.db, &self.home, "project", root, &names(path))
        }
    }

    fn names(path: &[&str]) -> Vec<String> {
        path.iter().map(|name| (*name).into()).collect()
    }

    #[test]
    fn project_files_browses_registered_roots_and_paginates_each_directory() {
        let fixture = Fixture::new();
        let one = fixture.base.join("one");
        let two = fixture.base.join("two");
        fs::create_dir_all(one.join("empty")).unwrap();
        fs::create_dir(&two).unwrap();
        fs::write(one.join(".hidden"), "隐藏文件").unwrap();
        fs::write(two.join(".hidden"), "第二个根目录").unwrap();
        for idx in 0..=PAGE_SIZE {
            fs::write(one.join(format!("row-{idx:04}")), "").unwrap();
        }
        let first = fixture.register("project", &one);
        let second = fixture.register("project", &two);
        let page = fixture.list(&first, &[], None).unwrap();
        assert_eq!(page.entries.len(), PAGE_SIZE);
        assert_eq!(page.entries[0].name, "empty");
        assert_eq!(page.entries[0].kind, EntryKind::Directory);
        assert_eq!(page.entries[1].name, ".hidden");
        assert_eq!(page.entries.last().unwrap().name, "row-0197");
        let rest = fixture
            .list(&first, &[], page.next_cursor.as_deref())
            .unwrap();
        assert_eq!(
            rest.entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["row-0198", "row-0199", "row-0200"]
        );
        assert!(rest.next_cursor.is_none());
        assert!(fixture
            .list(&first, &["empty"], None)
            .unwrap()
            .entries
            .is_empty());
        assert_eq!(
            fixture.read(&first, &[".hidden"]).unwrap().text.as_deref(),
            Some("隐藏文件")
        );
        assert_eq!(
            fixture.read(&second, &[".hidden"]).unwrap().text.as_deref(),
            Some("第二个根目录")
        );

        fs::remove_dir_all(two).unwrap();
        assert!(fixture
            .list(&second, &[], None)
            .unwrap_err()
            .to_string()
            .contains("不存在"));
    }

    #[test]
    fn project_files_session_roots_include_only_this_projects_registrations() {
        let f = Fixture::new();
        let ids = [
            f.register("project", &f.base.join("alpha")),
            f.register("project", &f.base.join("beta")),
        ];
        f.register("other", &f.base.join("other"));
        f.register("home", &f.home.root);
        let policy = HomePolicy::new(&f.home);
        let roots_for = |id| roots(&f.db, id, &policy).unwrap();
        let result = roots_for("project").unwrap();
        assert_eq!(result.project.id, "project");
        assert_eq!(
            result
                .workspace_paths
                .iter()
                .map(|p| &p.id)
                .collect::<HashSet<_>>(),
            ids.iter().collect()
        );
        assert!(roots_for("home").is_some());
        assert!(roots_for("missing").is_none());
    }

    #[test]
    fn project_files_locates_cwd_absolute_and_ambiguous_root_references() {
        let fixture = Fixture::new();
        let first = fixture.base.join("one");
        let second = fixture.base.join("two");
        fs::create_dir_all(first.join("src/lib")).unwrap();
        fs::create_dir_all(second.join("src")).unwrap();
        fs::write(first.join("src/main.rs"), "one").unwrap();
        fs::write(second.join("src/main.rs"), "two").unwrap();
        let first_id = fixture.register("project", &first);
        let second_id = fixture.register("project", &second);
        let find = |path: &Path, cwd: Option<&Path>| {
            locate(
                &fixture.db,
                &fixture.home,
                "project",
                path.to_str().unwrap(),
                cwd.and_then(Path::to_str),
            )
            .unwrap()
        };
        let expected = FileLocation {
            root_id: first_id.clone(),
            path: names(&["src", "main.rs"]),
        };
        let ambiguous = find(Path::new("src/main.rs"), None);
        assert_eq!(ambiguous.len(), 2);
        assert!(ambiguous.contains(&expected));
        assert!(ambiguous.contains(&FileLocation {
            root_id: second_id,
            path: names(&["src", "main.rs"])
        }));
        let preferred = find(Path::new("src/main.rs"), Some(&first));
        assert_eq!(preferred.as_slice(), std::slice::from_ref(&expected));
        assert_eq!(
            find(Path::new("../main.rs"), Some(&first.join("src/lib")))[0],
            expected
        );
        assert_eq!(find(&first.join("src/main.rs"), None)[0], expected);
        assert!(find(Path::new("./src/main.rs"), Some(&first.join("src/lib"))).is_empty());
        // One physical path is also registered through a more specific root.
        let nested = fixture.register("project", &first.join("src"));
        assert_eq!(
            find(&first.join("src/main.rs"), None),
            [FileLocation {
                root_id: nested,
                path: names(&["main.rs"])
            }]
        );
        #[cfg(windows)]
        assert_eq!(
            find(
                &PathBuf::from(second.to_str().unwrap().to_uppercase()).join("SRC/Main.RS"),
                None
            )
            .len(),
            1
        );
    }

    #[test]
    fn project_files_locating_never_returns_inaccessible_or_outside_paths() {
        let fixture = Fixture::new();
        let root = fixture.base.join("project");
        let foreign = root.join("nested");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(root.join("public"), "ok").unwrap();
        fs::write(foreign.join("private"), "other project").unwrap();
        fixture.register("project", &root);
        fixture.register("other", &foreign);
        let find = |path: &str| locate(&fixture.db, &fixture.home, "project", path, None);
        for path in [
            "nested/private",
            "nested/../public",
            "../project/public",
            "missing",
        ] {
            assert!(find(path).unwrap().is_empty(), "{path}");
        }
        assert!(
            find(fixture.base.join("project-other/public").to_str().unwrap())
                .unwrap_err()
                .to_string()
                .contains("不在当前项目")
        );
        assert_eq!(find("public").unwrap().len(), 1);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&foreign, root.join("link")).unwrap();
            assert!(find("link/../public").unwrap().is_empty());
            assert!(find("link/private").unwrap().is_empty());
        }
        fixture.register("home", &fixture.home.root);
        assert!(locate(&fixture.db, &fixture.home, "home", "public", None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn project_files_cannot_list_read_or_locate_hardlinked_content() {
        let fixture = Fixture::new();
        let root = fixture.base.join("project");
        let foreign = root.join("nested");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("private"), "other project").unwrap();
        fs::hard_link(foreign.join("private"), root.join("alias")).unwrap();
        let id = fixture.register("project", &root);
        fixture.register("other", &foreign);
        let page = fixture.list(&id, &[], None).unwrap();
        assert_eq!(
            page.entries
                .iter()
                .find(|e| e.name == "alias")
                .unwrap()
                .kind,
            EntryKind::Unavailable
        );
        assert!(fixture.read(&id, &["alias"]).is_err());
        assert!(locate(&fixture.db, &fixture.home, "project", "alias", None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn project_files_revision_tracks_same_length_writes_and_atomic_replacements() {
        use std::time::{Duration, SystemTime};
        let fixture = Fixture::new();
        let root = fixture.register("project", &fixture.base);
        let path = names(&["notes.txt"]);
        let target = fixture.base.join(&path[0]);
        let revision_now = || revision(&fixture.db, &fixture.home, "project", &root, &path);
        let read_now = || read(&fixture.db, &fixture.home, "project", &root, &path);
        let timestamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::write(&target, "first").unwrap();
        fs::File::options()
            .write(true)
            .open(&target)
            .unwrap()
            .set_modified(timestamp)
            .unwrap();
        let earlier = read_now().unwrap();
        assert_eq!(earlier.text.as_deref(), Some("first"));
        assert_eq!(earlier.revision, revision_now().unwrap());
        // Hold the checked file open and change its contents before finishing
        // the read. The pre-write revision can never be published with these bytes.
        let scope = FileScope::open(&fixture.db, &fixture.home, "project", &root).unwrap();
        let (file, meta) = open_file(&scope, &path).unwrap();
        let before = handle_revision(&file, &meta);
        fs::write(&target, "other").unwrap();
        assert!(read_stable_preview(&file, &meta, before).unwrap().is_none());
        drop(file);
        let updated = read_now().unwrap();
        assert_eq!(updated.text.as_deref(), Some("other"));
        assert_ne!(earlier.revision, updated.revision);
        assert_eq!(updated.revision, revision_now().unwrap());

        let replacement = fixture.base.join("notes.new");
        fs::write(&replacement, "third").unwrap();
        let unchanged_mtime = fs::metadata(&target).unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(unchanged_mtime)
            .unwrap();
        fs::rename(&replacement, &target).unwrap();
        let replaced = read_now().unwrap();
        assert_eq!(replaced.text.as_deref(), Some("third"));
        assert_ne!(updated.revision, replaced.revision);
        assert_eq!(revision_now().unwrap(), replaced.revision);
        fs::remove_file(&target).unwrap();
        assert_eq!(
            revision_now().unwrap_err().to_string(),
            read_now().unwrap_err().to_string()
        );
    }

    #[test]
    fn project_files_caps_utf8_and_utf16_previews_without_corrupting_partial_characters() {
        let fixture = Fixture::new();
        let root = fixture.register("project", &fixture.base);
        let mut long = vec![b'a'; PREVIEW_BYTES - 1];
        long.extend("中文".as_bytes());
        fs::write(fixture.base.join("long.txt"), &long).unwrap();
        fs::write(fixture.base.join("empty.txt"), []).unwrap();
        fs::write(fixture.base.join("binary.bin"), b"a\0b").unwrap();
        fs::write(
            fixture.base.join("win.txt"),
            [0xff, 0xfe, 0x2d, 0x4e, 0x87, 0x65],
        )
        .unwrap();
        let result = fixture.read(&root, &["long.txt"]).unwrap();
        assert_eq!(result.kind, PreviewKind::Text);
        assert_eq!(result.size, long.len() as u64);
        assert!(result.truncated);
        assert_eq!(result.text.unwrap().len(), PREVIEW_BYTES - 1);
        assert_eq!(
            fixture.read(&root, &["empty.txt"]).unwrap().text.as_deref(),
            Some("")
        );
        let binary = fixture.read(&root, &["binary.bin"]).unwrap();
        assert_eq!(binary.kind, PreviewKind::Binary);
        assert!(binary.text.is_none());
        let utf16 = fixture.read(&root, &["win.txt"]).unwrap();
        assert_eq!(utf16.text.as_deref(), Some("中文"));
        assert_eq!(
            text_preview(&[0xff, 0xfe, 0x3d, 0xd8], true).as_deref(),
            Some("")
        );
        assert_eq!(text_preview(&[0x1, 0x2], false), None);
    }

    #[test]
    fn project_files_checks_live_ownership_and_blocks_nested_project_home_and_links() {
        let fixture = Fixture::new();
        let other_path = fixture.base.join("foreign");
        fs::create_dir(&other_path).unwrap();
        let secret = other_path.join("private.txt");
        fs::write(&secret, "outside").unwrap();
        let outside_id = fixture.register("other", &other_path);
        let system_id = fixture.register("home", &fixture.home.root);
        let root = fixture.register("project", &fixture.base);
        let root_id = root.as_str();
        for path in [
            ["..", "foreign"],
            ["foreign", "private.txt"],
            ["noending-home", "data"],
            ["/", "private.txt"],
        ] {
            assert!(fixture.read(root_id, &path).is_err(), "{path:?}");
        }
        let denied_path = names(&["foreign", "private.txt"]);
        assert_eq!(
            revision(&fixture.db, &fixture.home, "project", root_id, &denied_path)
                .unwrap_err()
                .to_string(),
            read(&fixture.db, &fixture.home, "project", root_id, &denied_path)
                .unwrap_err()
                .to_string()
        );
        assert!(fixture
            .list(root_id, &["foreign/../foreign"], None)
            .is_err());
        assert!(fixture.list(&outside_id, &[], None).is_err());
        assert!(list(&fixture.db, &fixture.home, "home", &system_id, &[], None).is_ok());
        for dir in ["runtime", ".access", "terminal-state"] {
            let private = fixture.home.root.join(dir);
            fs::create_dir_all(&private).unwrap();
            fs::write(private.join("active"), "fixture").unwrap();
            assert!(read(
                &fixture.db,
                &fixture.home,
                "home",
                &system_id,
                &names(&[dir, "active"])
            )
            .is_err());
            let private_id = fixture.register("home", &private);
            assert!(list(&fixture.db, &fixture.home, "home", &private_id, &[], None).is_err());
            let ordinary = fixture.base.join(dir);
            fs::create_dir_all(&ordinary).unwrap();
            fs::write(ordinary.join("active"), "ordinary").unwrap();
            assert!(fixture.read(root_id, &[dir, "active"]).is_ok());
        }
        let nested = fixture.home.data_dir.join("backups");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("snapshot.txt"), "fixture").unwrap();
        assert!(list(
            &fixture.db,
            &fixture.home,
            "home",
            &system_id,
            &names(&["data"]),
            None
        )
        .is_err());
        assert!(read(
            &fixture.db,
            &fixture.home,
            "home",
            &system_id,
            &names(&["data", "backups", "snapshot.txt"])
        )
        .is_err());
        let nested_id = fixture.register("home", &nested);
        assert!(list(&fixture.db, &fixture.home, "home", &nested_id, &[], None).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&secret, fixture.base.join("linked-file")).unwrap();
            symlink(&other_path, fixture.base.join("linked-dir")).unwrap();
            assert!(fixture.read(root_id, &["linked-file"]).is_err());
            assert!(fixture.list(root_id, &["linked-dir"], None).is_err());
        }
        let page = fixture.list(root_id, &[], None).unwrap();
        for name in ["foreign", "noending-home"] {
            assert_eq!(
                page.entries
                    .iter()
                    .find(|entry| entry.name == name)
                    .unwrap()
                    .kind,
                EntryKind::Unavailable,
                "{name}"
            );
        }
        #[cfg(unix)]
        assert_eq!(
            page.entries
                .iter()
                .find(|entry| entry.name == "linked-dir")
                .unwrap()
                .kind,
            EntryKind::Unavailable
        );

        // The desktop user may explicitly browse the registered agent archive
        // itself. Its containing system storage stays outside ordinary roots.
        let archive = fixture.home.root.join("agents/profile");
        fs::create_dir_all(&archive).unwrap();
        fs::write(archive.join("INTRO.md"), "about").unwrap();
        let archive_id = fixture.register("other", &archive);
        #[cfg(target_os = "macos")]
        {
            fixture.home.ensure_dirs().unwrap();
            assert!(list(
                &fixture.db,
                &fixture.home,
                "home",
                &system_id,
                &names(&["vault"]),
                None
            )
            .is_err());
        }
        let row = fixture.db.get_workspace_path(&archive_id).unwrap().unwrap();
        crate::storage::agent_profiles::register(&fixture.db.write(), uuid::Uuid::new_v4(), &row)
            .unwrap();
        assert_eq!(
            read(
                &fixture.db,
                &fixture.home,
                "other",
                &archive_id,
                &names(&["INTRO.md"])
            )
            .unwrap()
            .text
            .as_deref(),
            Some("about")
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            locate(
                &fixture.db,
                &fixture.home,
                "other",
                archive
                    .join("INTRO.md")
                    .canonicalize()
                    .unwrap()
                    .to_str()
                    .unwrap(),
                None
            )
            .unwrap()
            .len(),
            1
        );
        assert!(fixture
            .read(root_id, &["noending-home", "agents", "profile", "INTRO.md"])
            .is_err());

        // Later registration changes are checked on new requests.
        store::reassign_workspace_path_project_conn(&fixture.db.write(), root_id, "other").unwrap();
        assert!(fixture
            .list(root_id, &[], None)
            .unwrap_err()
            .to_string()
            .contains("未关联"));
    }

    #[cfg(windows)]
    #[test]
    fn project_files_rejects_junctions_inside_registered_root() {
        let fixture = Fixture::new();
        let root = fixture.register("project", &fixture.base);
        let other = fixture.base.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("private.txt"), "outside").unwrap();
        junction::create(&other, fixture.base.join("linked-dir")).unwrap();
        assert!(fixture.list(&root, &["linked-dir"], None).is_err());
        assert!(fixture.read(&root, &["linked-dir", "private.txt"]).is_err());
        let page = fixture.list(&root, &[], None).unwrap();
        assert_eq!(
            page.entries
                .iter()
                .find(|entry| entry.name == "linked-dir")
                .unwrap()
                .kind,
            EntryKind::Unavailable
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn project_files_maps_the_system_tmp_alias_without_widening_project_scope() {
        let fixture = Fixture::new();
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let inside = temp.path().join("file.txt");
        fs::write(inside, "valid").unwrap();
        let other = temp.path().join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("private.txt"), "outside").unwrap();
        fixture.register("other", &other.canonicalize().unwrap());
        let root = fixture.register("project", temp.path());
        assert_eq!(
            fixture.read(&root, &["file.txt"]).unwrap().text.as_deref(),
            Some("valid")
        );
        let directory = fixture.list(&root, &[], None).unwrap();
        assert_eq!(
            directory
                .entries
                .iter()
                .find(|entry| entry.name == "other")
                .unwrap()
                .kind,
            EntryKind::Unavailable
        );
        assert!(fixture.read(&root, &["other", "private.txt"]).is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn project_files_refuses_a_registered_root_replaced_by_a_link() {
        let fixture = Fixture::new();
        let project = fixture.base.join("project");
        let other = fixture.base.join("other");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(other.join("private.txt"), "outside").unwrap();
        let root = fixture.register("project", &project);
        assert!(fixture.list(&root, &[], None).unwrap().entries.is_empty());

        fs::remove_dir(&project).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, &project).unwrap();
        #[cfg(windows)]
        junction::create(&other, &project).unwrap();
        assert!(fixture.list(&root, &[], None).is_err());
        assert!(fixture.read(&root, &["private.txt"]).is_err());
    }
}
