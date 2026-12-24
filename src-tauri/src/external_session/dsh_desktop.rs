use super::trusted_launch::write_private_atomic;
use crate::cli::{CliError, CliResult};
use serde_yaml::Value;
use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const PATCH_NAME: &str = "cordis.patch.yml";
const BRIDGE: &str = "noending-session-bridge.mjs";
const BEGIN: &str = "# BEGIN NoEnding desktop session bridge";
const END: &str = "# END NoEnding desktop session bridge";
const SOURCE: &str = include_str!("../../../integrations/deepseek-harness/session-bridge.mjs");
const ENTRY: &str =
    "- insert:\n  - id: noending-session-bridge\n    name: ./noending-session-bridge.mjs\n";

pub(crate) fn prepare_config(
    home: &crate::workspace::home::NoEndingHome,
    executable: &Path,
) -> CliResult<()> {
    let profile = runtime_home()?.join("profiles/desktop");
    ensure_endpoint(&profile, executable, &home.root_str())
}

pub(super) fn ensure_endpoint(profile: &Path, executable: &Path, home: &str) -> CliResult<()> {
    let path = profile.join("noending-connector.json");
    let expected = serde_json::json!({"home":home,"executable":executable});
    let before = read_optional(&path)?;
    let current = serde_json::from_str::<serde_json::Value>(&before).ok();
    let changed = current.as_ref() != Some(&expected);
    let managed = current.as_ref().is_some_and(|entry| {
        // Upgrade only the exact connector for this Home, preserving all
        // unrelated or manually edited desktop registrations.
        #[cfg(windows)]
        if entry["executable"].as_str().is_some_and(|old| {
            super::trusted_launch::managed_connector_path(old)
                && *entry == serde_json::json!({"home":home,"executable":old})
        }) {
            return true;
        }
        #[cfg(target_os = "macos")]
        {
            let root = Path::new(home);
            let canonical = root.canonicalize().unwrap_or_else(|_| root.to_owned());
            use super::native_desktop::{current_path, managed_path};
            let base = canonical
                .join(crate::workspace::home::DATA_DIR_NAME)
                .join("desktop-connector");
            // Match old generated command strings only for a same-Home update.
            // Never open the former path or use it as an installation target.
            if current_path(&base, executable)
                && entry["executable"].as_str().is_some_and(|old| {
                    let path = Path::new(old);
                    (managed_path(&base, path)
                        || managed_path(&canonical.join("data/desktop-connector"), path)
                        || managed_path(&root.join("data/desktop-connector"), path))
                        && *entry == serde_json::json!({"home":home,"executable":old})
                })
            {
                return true;
            }
        }
        crate::workspace::home::relocation::connectors::origins(home)
            .iter()
            .any(|origin| {
                entry["executable"].as_str().is_some_and(|cmd| {
                    super::trusted_launch::relocated_command(origin, cmd, executable)
                        && *entry == serde_json::json!({"home":origin.root,"executable":cmd})
                })
            })
    });
    if path.is_symlink() || (!before.is_empty() && changed && !managed) {
        return Err(CliError::new(
            "dsh_bridge_conflict",
            "DeepSeek Harness 已连接其他 NoEnding 目录",
        ));
    }
    ensure_bridge(profile)?;
    if changed {
        if path.is_symlink() || read_optional(&path)? != before {
            return Err(CliError::new(
                "dsh_bridge_conflict",
                "DeepSeek Harness 配置已变化",
            ));
        }
        write_private_atomic(&path, &expected.to_string())?;
    }
    Ok(())
}

pub(crate) fn runtime_home() -> CliResult<PathBuf> {
    let path = env::var("DSH_HOME")
        .ok()
        .filter(|path| !path.trim().is_empty())
        .map(|path| crate::platform::paths::expand_tilde(&path))
        .or_else(|| dirs::home_dir().map(|home| home.join(".dsh")))
        .ok_or_else(|| CliError::new("dsh_home_missing", "找不到 DeepSeek Harness 的数据目录"))?;
    Ok(std::path::absolute(path)?)
}

fn read_optional(path: &Path) -> CliResult<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

fn parse_patch(text: &str) -> CliResult<Vec<Value>> {
    serde_yaml::from_str::<Option<Vec<Value>>>(text)
        .map(Option::unwrap_or_default)
        .map_err(|error| {
            CliError::new(
                "invalid_dsh_profile",
                format!("DeepSeek Harness 桌面配置无效：{error}"),
            )
        })
}

fn ensure_bridge(profile: &Path) -> CliResult<()> {
    let patch = profile.join(PATCH_NAME);
    let bridge = profile.join(BRIDGE);
    let before = read_optional(&patch)?;
    let previous_bridge = read_optional(&bridge)?;
    let after = update_patch(&before)?;

    if !previous_bridge.is_empty()
        && previous_bridge != SOURCE
        && markers(&before, BEGIN).next().is_none()
    {
        return Err(CliError::new(
            "dsh_bridge_conflict",
            "DeepSeek Harness 已有同名 NoEnding 插件",
        ));
    }
    fs::create_dir_all(profile)?;
    if read_optional(&patch)? != before || read_optional(&bridge)? != previous_bridge {
        return Err(CliError::new(
            "dsh_profile_changed",
            "DeepSeek Harness 配置已变化，请重试",
        ));
    }
    if previous_bridge != SOURCE {
        write_private_atomic(&bridge, SOURCE)?;
    }
    if before != after {
        write_private_atomic(&patch, &after)?;
    }
    Ok(())
}

fn update_patch(text: &str) -> CliResult<String> {
    let original = parse_patch(text)?;
    let expected = parse_patch(ENTRY)?.remove(0);
    let block = format!("{BEGIN}\n{ENTRY}{END}\n");
    let mut starts = markers(text, BEGIN);
    let mut ends = markers(text, END);
    if let (Some((start, body)), Some((end, suffix))) = (starts.next(), ends.next()) {
        if body > end
            || starts.next().is_some()
            || ends.next().is_some()
            || parse_patch(&text[body..end])? != [expected.clone()]
        {
            return Err(invalid_block());
        }
        return Ok(format!("{}{block}{}", &text[..start], &text[suffix..]));
    }
    if text.lines().any(|line| line == BEGIN || line == END) {
        return Err(invalid_block());
    }

    let mut combined = original.clone();
    combined.push(expected);
    let mut appended = text.trim_end().to_owned();
    if !appended.is_empty() {
        appended.push('\n');
    }
    appended.push_str(&block);
    if parse_patch(&appended).is_ok_and(|items| items == combined) {
        return Ok(appended);
    }
    // Flow-form YAML or a document-end marker cannot accept an appended block.
    let existing = if original.is_empty() {
        String::new()
    } else {
        serde_yaml::to_string(&original)
            .map_err(|error| CliError::new("invalid_dsh_profile", error))?
    };
    Ok(format!("{existing}{block}"))
}

fn markers<'a>(text: &'a str, marker: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    let mut offset = 0;
    text.split_inclusive('\n').filter_map(move |line| {
        let start = offset;
        offset += line.len();
        (line.trim_end_matches(['\r', '\n']) == marker).then_some((start, offset))
    })
}

fn invalid_block() -> CliError {
    CliError::new(
        "invalid_dsh_bridge",
        "DeepSeek Harness 的 NoEnding 插件配置块不完整",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_and_updates_the_bridge_in_a_desktop_profile_without_duplicating_it() {
        let fixture = tempfile_home();
        let profile = fixture.join("dsh/profiles/desktop");
        fs::create_dir_all(&profile).unwrap();
        let user = "# keep this comment\n- id: permission\n  config: { default: ask }\n";
        fs::write(profile.join(PATCH_NAME), user).unwrap();
        ensure_bridge(&profile).unwrap();
        let once = fs::read_to_string(profile.join(PATCH_NAME)).unwrap();
        assert!(once.starts_with(user));
        assert_eq!(parse_patch(&once).unwrap().len(), 2);
        assert_eq!(fs::read_to_string(profile.join(BRIDGE)).unwrap(), SOURCE);
        ensure_bridge(&profile).unwrap();
        assert_eq!(fs::read_to_string(profile.join(PATCH_NAME)).unwrap(), once);

        let changed = once.replace("./noending-session-bridge.mjs", "./custom-bridge.mjs");
        fs::write(profile.join(PATCH_NAME), &changed).unwrap();
        assert_eq!(
            ensure_bridge(&profile).unwrap_err().code,
            "invalid_dsh_bridge"
        );
        assert_eq!(
            fs::read_to_string(profile.join(PATCH_NAME)).unwrap(),
            changed
        );
        fs::remove_dir_all(fixture).unwrap();
    }

    #[test]
    fn bridge_binds_one_home_and_cannot_be_retargeted_by_a_second_workspace() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        let initial = if cfg!(windows) {
            path.join("ne.exe")
        } else {
            PathBuf::from("/qa/vault/data/desktop-connector/ne")
        };
        let executable = initial.as_path();
        ensure_endpoint(path, executable, "/qa").unwrap();
        let original = fs::read(path.join("noending-connector.json")).unwrap();
        ensure_endpoint(path, executable, "/qa").unwrap();
        assert_eq!(
            ensure_endpoint(path, Path::new("/other/ne"), "/other")
                .unwrap_err()
                .code,
            "dsh_bridge_conflict"
        );
        assert_eq!(
            fs::read(path.join("noending-connector.json")).unwrap(),
            original
        );
        let path_name = format!(
            "/qa/vault/data/desktop-connector/api-v{}/ne",
            crate::external_session::CONNECTOR_PROTOCOL
        );
        let next = if cfg!(windows) {
            path.join("upgrade/ne.exe")
        } else {
            PathBuf::from(path_name)
        };
        let current = next.as_path();
        ensure_endpoint(path, current, "/qa").unwrap();
        let installed: serde_json::Value =
            serde_json::from_slice(&fs::read(path.join("noending-connector.json")).unwrap())
                .unwrap();
        assert_eq!(installed["executable"], serde_json::json!(current));
        #[cfg(target_os = "macos")]
        assert!(ensure_endpoint(path, executable, "/qa").is_err());
        assert!(!SOURCE.contains("LAUNCH_KEY"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn upgrades_only_the_previous_managed_endpoint_in_the_same_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = root.to_str().unwrap();
        let data = root.join("vault/data");
        fs::create_dir_all(&data).unwrap();
        let rev = crate::external_session::CONNECTOR_PROTOCOL;
        let new = data.join(format!("desktop-connector/api-v{rev}/ne"));
        let future = data.join(format!("desktop-connector/api-v{}/ne", rev + 1));
        for base in [root.join("data"), data.clone()] {
            let profile = tempfile::tempdir().unwrap();
            let old = base.join("desktop-connector/v17/ne");
            ensure_endpoint(profile.path(), &old, home).unwrap();
            assert!(ensure_endpoint(profile.path(), &future, home).is_err());
            let stale = root.join(format!("data/desktop-connector/api-v{rev}/ne"));
            assert!(ensure_endpoint(profile.path(), &stale, home).is_err());
            ensure_endpoint(profile.path(), &new, home).unwrap();
            let config = fs::read(profile.path().join("noending-connector.json")).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&config).unwrap(),
                serde_json::json!({"home":home,"executable":new})
            );
            let stamped = data.join(format!(
                "desktop-connector/api-v{rev}-{}/ne",
                "a".repeat(64)
            ));
            ensure_endpoint(profile.path(), &stamped, home).unwrap();
            let invalid = data.join(format!("desktop-connector/api-v{rev}-bad/ne"));
            assert!(ensure_endpoint(profile.path(), &invalid, home).is_err());
            assert!(ensure_endpoint(profile.path(), &old, home).is_err());
        }
    }

    fn tempfile_home() -> PathBuf {
        env::temp_dir().join(format!("noending-dsh-config-{}", uuid::Uuid::new_v4()))
    }
}
