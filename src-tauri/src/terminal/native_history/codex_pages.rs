//! Stage the selected Codex lineage in a fresh, private tool home before launch.
use super::*;

// Open each ancestor again under the pinned root. Catalog metadata is useful for
// resolving references, never sufficient to authorize the bytes we expose.
pub(super) fn seed_prefixes(
    root: &Path,
    head: &Path,
    id: &str,
    base: &HistoryBase,
    to: &Path,
) -> Result<()> {
    let scratch = tempfile::tempdir_in(to)?;
    let staging = File::open(scratch.path())?;
    let mut staged = Vec::new();
    let mut chain = codex::handoff_prefixes(root, head, id, base)?;
    // Reverting twice can put the cutoff before an intermediate page. A byte
    // offset is only meaningful for the ordinal it was recorded against.
    let mut cutoff = base.end_ordinal_exclusive;
    for prefix in &mut chain {
        if prefix.limit.end_ordinal_exclusive > cutoff {
            prefix.limit.end_ordinal_exclusive = cutoff;
            prefix.limit.end_byte_offset = None;
        }
        cutoff = prefix.limit.end_ordinal_exclusive;
    }
    let mut inherited_bytes = 0;
    for prefix in chain.into_iter().rev() {
        let relative = prefix.path.strip_prefix(root).map_err(other)?;
        let compressed = relative.extension().is_some_and(|ext| ext == "zst");
        let dest = if compressed {
            relative.with_extension("")
        } else {
            relative.to_owned()
        };
        if !is_layout(&dest, AgentTool::Codex, id) {
            return Err(other("Codex 历史版本不在该会话的原生目录。"));
        }
        let (dir, source_name) = parent_at(root, relative, false)?;
        let file = open_at(&dir, &source_name, libc::O_RDONLY)?;
        if !file.metadata()?.is_file() {
            return Err(other("Codex 历史版本不是普通文件。"));
        }
        let slot = staged.len().to_string();
        let staged_name = name(OsStr::new(&slot))?;
        // APFS can snapshot a pinned source without allocating another copy of
        // a long conversation on every wake. Truncate only the private clone.
        let header_only = prefix.limit.end_ordinal_exclusive <= start_ordinal(&prefix);
        let cloned = !compressed
            && !header_only
            && unsafe {
                libc::fclonefileat(
                    file.as_raw_fd(),
                    staging.as_raw_fd(),
                    staged_name.as_ptr(),
                    0,
                )
            } == 0;
        if cloned {
            let snapshot = open_at(&staging, &staged_name, libc::O_RDWR)?;
            inherited_bytes = copy_prefix(&snapshot, io::sink(), id, &prefix, inherited_bytes)?;
            snapshot.set_len(inherited_bytes)?;
        } else {
            let input: Box<dyn Read> = if compressed {
                Box::new(zstd::stream::read::Decoder::new(file)?)
            } else {
                Box::new(file)
            };
            let temp = fs::File::create_new(scratch.path().join(slot))?;
            inherited_bytes = copy_prefix(input, temp, id, &prefix, inherited_bytes)?;
        }
        staged.push((staged_name, dest));
    }
    // No rollout names appear until the entire chain has passed verification.
    for (staged_name, dest) in staged {
        let (dir, filename) = parent_at(to, &dest, true)?;
        link(&staging, &staged_name, &dir, &filename)?;
    }
    Ok(())
}

fn start_ordinal(prefix: &codex::HandoffPrefix) -> u64 {
    prefix.base.as_ref().map_or(0, |b| b.end_ordinal_exclusive)
}

fn copy_prefix(
    input: impl Read,
    output: impl io::Write,
    id: &str,
    prefix: &codex::HandoffPrefix,
    inherited_bytes: u64,
) -> Result<u64> {
    use io::Write;
    #[derive(serde::Deserialize)]
    struct Frame {
        ordinal: Option<u64>,
    }

    let invalid = || other("Codex 历史版本的序号或字节边界不一致，无法安全接续。");
    let limit = &prefix.limit;
    let start = start_ordinal(prefix);
    let header_only = limit.end_ordinal_exclusive <= start;
    let max_bytes = if header_only {
        4 * 1024 * 1024
    } else {
        limit.end_byte_offset.unwrap_or(u64::MAX)
    };
    let mut input = BufReader::new(input.take(max_bytes));
    let mut output = io::BufWriter::new(output);
    let mut line = Vec::new();
    let mut bytes = 0u64;
    let frames = limit.end_ordinal_exclusive.saturating_sub(start).max(1);
    for index in 0..frames {
        let expected = start + index;
        line.clear();
        let len = input
            .by_ref()
            .take(128 * 1024 * 1024)
            .read_until(b'\n', &mut line)?;
        if !line.ends_with(b"\n") {
            return Err(invalid());
        }
        let frame: Frame = serde_json::from_slice(&line)?;
        if frame.ordinal.unwrap_or(expected) != expected {
            return Err(invalid());
        }
        if expected == start {
            let mut row: serde_json::Value = serde_json::from_slice(&line)?;
            let meta = &row["payload"];
            if row["type"] != "session_meta"
                || meta["id"].as_str() != Some(id)
                || serde_json::from_value::<Option<HistoryBase>>(meta["history_base"].clone())?
                    != prefix.base
            {
                return Err(other("Codex 历史版本的会话或引用已变化。"));
            }
            if header_only {
                // Keep the link to earlier pages without any of this page's
                // messages. Only a private header may need a shorter reference.
                if limit
                    .end_byte_offset
                    .is_some_and(|n| n != 0 && n != len as u64)
                {
                    return Err(invalid());
                }
                if limit.end_ordinal_exclusive < start {
                    row["ordinal"] = limit.end_ordinal_exclusive.into();
                    let base = &mut row["payload"]["history_base"];
                    base["end_ordinal_exclusive"] = limit.end_ordinal_exclusive.into();
                    base["end_byte_offset"] = inherited_bytes.into();
                    line = serde_json::to_vec(&row)?;
                    line.push(b'\n');
                }
                output.write_all(&line)?;
                output.flush()?;
                return Ok(0);
            }
        }
        bytes += len as u64;
        output.write_all(&line)?;
    }
    if limit.end_byte_offset.is_some_and(|end| end != bytes) {
        return Err(invalid());
    }
    output.flush()?;
    Ok(bytes)
}
