//! Best-effort local JSONL logs. Callers supply a fixed directory and safe metadata.
use chrono::{Days, Utc};
use serde::Serialize;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

static LOG_WRITE_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn append_record(
    dir: &Path,
    date: chrono::NaiveDate,
    record: &impl Serialize,
) -> std::io::Result<()> {
    let _guard = LOG_WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    fs::create_dir_all(dir)?;
    prune_old_logs(dir, Utc::now().date_naive());
    let path = dir.join(format!("{date}.jsonl"));
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let mut line = serde_json::to_vec(record)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    line.push(b'\n');
    file.write_all(&line)
}

fn prune_old_logs(dir: &Path, today: chrono::NaiveDate) {
    let Some(cutoff) = today.checked_sub_days(Days::new(14)) else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(date) = name.strip_suffix(".jsonl") else {
            continue;
        };
        let Ok(date) = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
            continue;
        };
        if date < cutoff {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn daily_log_prunes_only_own_files_older_than_fourteen_days() {
        let base = std::env::temp_dir().join(format!("context-prune-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("2020-01-01.jsonl"), "old").unwrap();
        fs::write(base.join("2026-09-20.jsonl"), "recent").unwrap();
        fs::write(base.join("keep.txt"), "other").unwrap();
        let today = chrono::NaiveDate::from_ymd_opt(2026, 9, 26).unwrap();
        prune_old_logs(&base, today);
        assert!(!base.join("2020-01-01.jsonl").exists());
        assert!(
            base.join("2026-09-20.jsonl").exists(),
            "a log inside the fourteen-day window survives"
        );
        assert!(base.join("keep.txt").exists());
        let _ = fs::remove_dir_all(base);
    }
}
