use super::*;
use crate::workspace::archive_git;
use cap_fs_ext::MetadataExt;
use cap_std::fs::Dir;

const INVALID: &str = "无法核实 Git 工作目录与项目的归属";
const PATH_ERROR: &str = "只能操作当前工作目录内的普通文件";

fn meta(path: &Path) -> Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(info) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if info.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    != 0
                {
                    return Err(other(INVALID));
                }
            }
            if !info.is_file() && !info.is_dir() {
                return Err(other(INVALID));
            }
            Ok(Some(info))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Repo {
    pub(super) fn open(
        db: &Db,
        home: &NoEndingHome,
        project: &str,
        id: &str,
    ) -> Result<Option<Self>> {
        let root = git_root(db, home, project, id)?;
        let marker = root.join(".git");
        let Some(info) = meta(&marker)? else {
            return Ok(None);
        };
        let (git_dir, common) = if info.is_dir() {
            if meta(&marker.join("commondir"))?.is_some() {
                return Err(other(INVALID));
            }
            (marker.clone(), marker)
        } else {
            if info.len() > 65536 {
                return Err(other(INVALID));
            }
            let pointer = fs::read_to_string(&marker)?;
            let admin = root.join(
                pointer
                    .strip_prefix("gitdir: ")
                    .ok_or_else(|| other(INVALID))?
                    .trim_end_matches(['\r', '\n']),
            );
            let admin = admin.canonicalize()?;
            let main = admin.ancestors().nth(3).ok_or_else(|| other(INVALID))?;
            // Do not accept an arbitrary .git file, even if Git would follow it.
            let registered = db
                .list_workspace_paths_for_project(project)?
                .into_iter()
                .find(|p| {
                    Path::new(&p.canonical_path)
                        .canonicalize()
                        .is_ok_and(|dir| dir == main)
                })
                .ok_or_else(|| other(INVALID))?;
            let source = git_root(db, home, project, &registered.id)?;
            let common = source.join(".git");
            if !meta(&common)?.is_some_and(|m| m.is_dir())
                || !archive_git::linked(&source, &root.canonicalize()?)
            {
                return Err(other(INVALID));
            }
            (admin, common)
        };
        for path in [
            common.join("config"),
            common.join("objects"),
            common.join("refs"),
            common.join("packed-refs"),
            common.join("logs"),
            common.join("info"),
            git_dir.join("config.worktree"),
            git_dir.join("index"),
            git_dir.join("HEAD"),
            git_dir.join("logs"),
            git_dir.join("refs"),
        ] {
            meta(&path)?;
        }
        if meta(&common.join("objects/info/alternates"))?.is_some() {
            return Err(other("不支持使用外部对象库的仓库"));
        }
        let program = GitAccess::auto()
            .program
            .filter(|p| p.is_absolute() && !p.starts_with(&root))
            .ok_or_else(|| other("找不到本机 Git"))?;
        let repo = Self {
            root,
            program,
            git_dir,
        };
        repo.validate_config(&common.join("config"))?;
        repo.validate_config(&repo.git_dir.join("config.worktree"))?;
        // Confirm the actual checkout, not a parent repository discovered by Git.
        let raw = repo
            .run(
                &[
                    "rev-parse",
                    "--show-toplevel",
                    "--absolute-git-dir",
                    "--path-format=absolute",
                    "--git-common-dir",
                ],
                65536,
            )?
            .complete()?;
        let mut lines = utf8(&raw)?.lines();
        for expected in [&repo.root, &repo.git_dir, &common] {
            let value = lines.next().ok_or_else(|| other(INVALID))?;
            if Path::new(value).canonicalize()? != expected.canonicalize()? {
                return Err(other(INVALID));
            }
        }
        if lines.next().is_some() {
            return Err(other(INVALID));
        }
        Ok(Some(repo))
    }

    fn validate_config(&self, path: &Path) -> Result<()> {
        if meta(path)?.is_none() {
            return Ok(());
        }
        let normalized = crate::platform::paths::normalize_external_path(path);
        let file = normalized.to_str().ok_or_else(|| other(INVALID))?;
        let raw = self
            .run(
                &[
                    "config",
                    "--no-includes",
                    "--file",
                    file,
                    "--null",
                    "--name-only",
                    "--list",
                ],
                256 * 1024,
            )?
            .complete()?;
        // User-installed helpers are configured outside repositories. The project
        // must not supply executable commands, redirections or nested configs.
        for key in raw.split(|&b| b == 0) {
            let key = utf8(key)?.to_ascii_lowercase();
            if [
                "include.",
                "includeif.",
                "filter.",
                "credential.",
                "gpg.",
                "protocol.",
                "url.",
                "http.",
                "tar.",
                "trailer.",
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
                || matches!(
                    key.as_str(),
                    "core.worktree"
                        | "core.sshcommand"
                        | "core.gitproxy"
                        | "core.attributesfile"
                        | "core.excludesfile"
                        | "core.alternaterefscommand"
                        | "extensions.partialclone"
                        | "commit.template"
                        | "core.editor"
                        | "core.askpass"
                        | "core.pager"
                )
                || [
                    ".command",
                    ".textconv",
                    ".driver",
                    ".vcs",
                    ".uploadpack",
                    ".receivepack",
                    ".mirror",
                    ".proxy",
                    ".promisor",
                    ".mergeoptions",
                    ".program",
                    ".update",
                ]
                .iter()
                .any(|suffix| key.ends_with(suffix))
            {
                return Err(other("仓库包含外部程序或重定向配置，请在可信终端中操作"));
            }
        }
        Ok(())
    }

    pub(super) fn check_path(&self, path: &str) -> Result<()> {
        if path.len() > 32768
            || path.contains(['\0', '\\'])
            || path.as_bytes().get(1) == Some(&b':')
        {
            return Err(other(PATH_ERROR));
        }
        let mut file = self.root.clone();
        let mut missing = false;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            if matches!(part, "" | "." | "..")
                || part.eq_ignore_ascii_case(".git")
                || cfg!(windows)
                    && (part.contains(':')
                        || part.ends_with([' ', '.'])
                        || part.eq_ignore_ascii_case("git~1"))
            {
                return Err(other(PATH_ERROR));
            }
            file.push(part);
            if missing {
                continue;
            }
            let Some(m) = meta(&file)? else {
                missing = true;
                continue;
            };
            if parts.peek().is_some() {
                if !m.is_dir() || meta(&file.join(".git"))?.is_some() {
                    return Err(other(PATH_ERROR));
                }
            } else {
                if !m.is_file() {
                    return Err(other(PATH_ERROR));
                }
                let dir =
                    Dir::open_ambient_dir(file.parent().unwrap(), cap_std::ambient_authority())?;
                if dir.symlink_metadata(part)?.nlink() != 1 {
                    return Err(other(PATH_ERROR));
                }
            }
        }
        Ok(())
    }
}
