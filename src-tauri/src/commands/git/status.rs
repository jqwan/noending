use super::*;

const STATUS_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHANGES: usize = 5000;
const DIFF_BYTES: usize = 1024 * 1024;

impl Repo {
    pub(super) fn status(&self) -> Result<Status> {
        let out = self
            .run(
                &[
                    "status",
                    "--porcelain=v2",
                    "--branch",
                    "-z",
                    "--untracked-files=all",
                    "--renames",
                    "--ignore-submodules=dirty",
                ],
                STATUS_BYTES,
            )?
            .checked()?;
        let mut status = parse(&out.bytes, out.truncated)?;
        let refs = self
            .run(
                &[
                    "for-each-ref",
                    "--format=%(refname:lstrip=2)",
                    "refs/heads/",
                ],
                STATUS_BYTES,
            )?
            .checked()?;
        status.truncated |= refs.truncated;
        for line in refs.bytes.split_inclusive(|&b| b == b'\n') {
            if let Some(name) = line.strip_suffix(b"\n") {
                status.branches.push(utf8(name)?.to_string());
            }
        }
        Ok(status)
    }

    pub(super) fn diff(&self, path: &str, staged: bool) -> Result<Diff> {
        self.check_path(path)?;
        let status = self.status()?;
        let changed = status.changes.iter().find(|c| {
            c.path == path
                && if staged {
                    !matches!(c.index, ' ' | '?')
                } else {
                    c.worktree != ' '
                }
        });
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
        ];
        let untracked = changed.is_some_and(|c| c.worktree == '?');
        let relative;
        if untracked {
            // In no-index mode a bare "-" means standard input.
            relative = format!("./{path}");
            args.extend(["--no-index", "--", "/dev/null", &relative]);
        } else {
            if staged {
                args.extend(["--cached", "--find-renames"]);
            }
            args.extend(["--", path]);
            if let Some(old) = changed
                .filter(|_| staged)
                .and_then(|c| c.old_path.as_deref())
            {
                self.check_path(old)?;
                args.push(old);
            }
        }
        let out = self.run(&args, DIFF_BYTES)?;
        // --no-index implies --exit-code, where 1 is a successful comparison.
        let out = if untracked && out.code == Some(1) {
            out
        } else {
            out.checked()?
        };
        let text = String::from_utf8_lossy(&out.bytes).into_owned();
        let binary = text
            .lines()
            .any(|line| line.starts_with("Binary files ") && line.ends_with(" differ"));
        Ok(Diff {
            text,
            binary,
            truncated: out.truncated,
        })
    }
}

fn parse(raw: &[u8], mut truncated: bool) -> Result<Status> {
    let malformed = || other("无法识别 Git 状态，请刷新后重试");
    let mut head = None;
    let mut branch = None;
    let mut upstream = None;
    let (mut ahead, mut behind) = (0, 0);
    let mut changes = Vec::new();
    // NUL framing preserves spaces, tabs, line breaks and rename direction.
    let mut records = raw
        .split_inclusive(|&b| b == 0)
        .map_while(|r| r.strip_suffix(&[0]));
    while let Some(record) = records.next() {
        let row = utf8(record)?;
        if let Some(oid) = row.strip_prefix("# branch.oid ") {
            head = Some(if oid == "(initial)" {
                String::new()
            } else {
                oid.to_owned()
            });
        } else if let Some(name) = row.strip_prefix("# branch.head ") {
            branch = Some(if name == "(detached)" {
                String::new()
            } else {
                name.to_owned()
            });
        } else if let Some(name) = row.strip_prefix("# branch.upstream ") {
            upstream = Some(name.to_owned());
        } else if let Some(ab) = row.strip_prefix("# branch.ab +") {
            let (a, b) = ab.split_once(" -").ok_or_else(malformed)?;
            ahead = a.parse().map_err(|_| malformed())?;
            behind = b.parse().map_err(|_| malformed())?;
        } else if row.starts_with('#') {
            continue;
        } else if changes.len() >= MAX_CHANGES {
            truncated = true;
            break;
        } else if let Some(path) = row.strip_prefix("? ") {
            changes.push(Change {
                path: path.to_owned(),
                old_path: None,
                index: '?',
                worktree: '?',
            });
        } else {
            let (count, old_path) = match row.as_bytes().first() {
                Some(b'1') => (9, None),
                Some(b'2') => match records.next() {
                    Some(old) => (10, Some(utf8(old)?.to_owned())),
                    None if truncated => break,
                    None => return Err(malformed()),
                },
                Some(b'u') => (11, None),
                _ => return Err(malformed()),
            };
            let path = row
                .splitn(count, ' ')
                .nth(count - 1)
                .ok_or_else(malformed)?;
            let xy = |byte| if byte == b'.' { ' ' } else { byte as char };
            changes.push(Change {
                path: path.to_owned(),
                old_path,
                index: xy(record[2]),
                worktree: xy(record[3]),
            });
        }
    }
    Ok(Status {
        branch: branch.ok_or_else(malformed)?,
        head: head.ok_or_else(malformed)?,
        upstream,
        ahead,
        behind,
        branches: vec![],
        changes,
        truncated,
    })
}
