//! Exercise the real cross-process failure boundary without changing the
//! published version or ever starting a desktop on the user's Home.
use super::*;
use crate::storage::Db;

struct Fixture {
    _temp: tempfile::TempDir,
    home: NoEndingHome,
    root: PathBuf,
    stage: PathBuf,
    release: Release,
    point: RestorePoint,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = NoEndingHome::new(tmp.path().join("home").to_str().unwrap(), None).unwrap();
        home.ensure_dirs().unwrap();
        let root = tmp.path().join("installed");
        let stage = root.join(".noending-upgrade-test");
        fs::create_dir_all(stage.join("old")).unwrap();
        fs::create_dir(stage.join("new")).unwrap();
        for item in FILES {
            fs::write(root.join(item), "old").unwrap();
            fs::write(stage.join("new").join(item), "new").unwrap();
        }
        let release = Release {
            package: stage.join("new"),
            digest: package_digest(&stage.join("new"), None).unwrap(),
            build: "candidate".into(),
            previous: "old".into(),
        };
        let db = Db::open(&home.db_path).unwrap();
        // Keep the original connection open and idle through backup, so the
        // committed sentinel is still in the WAL when the helper copies it.
        db.write()
            .execute_batch("PRAGMA wal_autocheckpoint=0; PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        db.set_setting("keep", "original").unwrap();
        assert!(
            home.db_path
                .with_extension("db-wal")
                .metadata()
                .unwrap()
                .len()
                > 32
        );
        let lock = Exclusive::acquire(&home).unwrap();
        let point = RestorePoint::create(
            &home,
            &release.build,
            package_digest(&root, None).unwrap(),
            &lock,
        )
        .unwrap();
        drop(db);
        swap(&root, &stage, FILES).unwrap();
        drop(lock);
        Self {
            _temp: tmp,
            home,
            root,
            stage,
            release,
            point,
        }
    }

    fn rollback(&self) -> Result<()> {
        super::super::rollback(
            &self.home,
            &self.root,
            &self.stage,
            &self.release,
            &self.point,
        )
    }

    fn installed(&self, expected: &str) {
        for item in FILES {
            assert_eq!(fs::read_to_string(self.root.join(item)).unwrap(), expected);
        }
    }
}

#[test]
fn committed_migration_and_crashed_process_restore_the_previous_pair() {
    const CHILD: &str = "NOENDING_TEST_UPGRADE_CRASH";
    if let Some(dir) = std::env::var_os(CHILD) {
        let home = NoEndingHome::new(dir.to_str().unwrap(), None).unwrap();
        // Only a disposable fixture with our sentinel is eligible.
        assert!(home.root.join("test-candidate").is_file());
        let c = open(&home.db_path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        assert_eq!(identity(&c).unwrap().1, schema::DATABASE_FORMAT_VERSION);
        c.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        c.execute_batch(
            "BEGIN IMMEDIATE; CREATE TABLE migration_test (id INTEGER PRIMARY KEY);
            UPDATE settings SET value='converted' WHERE key='keep';",
        )
        .unwrap();
        if fs::read_to_string(home.root.join("test-candidate")).unwrap() == "development" {
            c.execute(
                "UPDATE settings SET value='new-draft' WHERE key='database.definition'",
                [],
            )
            .unwrap();
        } else {
            c.pragma_update(None, "user_version", schema::DATABASE_FORMAT_VERSION + 1)
                .unwrap();
        }
        c.execute_batch("COMMIT").unwrap();
        // No destructors, no clean checkpoint, no background readiness.
        std::process::exit(42);
    }
    for (kind, version) in [
        ("development", schema::DATABASE_FORMAT_VERSION),
        ("release", schema::DATABASE_FORMAT_VERSION + 1),
    ] {
        check_crash_rollback(CHILD, kind, version);
    }
}

fn check_crash_rollback(child: &str, kind: &str, version: i64) {
    let f = Fixture::new();
    fs::write(f.home.root.join("test-candidate"), kind).unwrap();
    assert!(Db::open(&f.home.db_path).is_err());
    let exit = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env(child, &f.home.root)
        .status()
        .unwrap();
    assert_eq!(exit.code(), Some(42));
    assert!(
        f.home
            .db_path
            .with_extension("db-wal")
            .metadata()
            .unwrap()
            .len()
            > 32
    );
    {
        let c = open(&f.home.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(identity(&c).unwrap().1, version);
    }
    f.rollback().unwrap();
    f.installed("old");
    assert!(!marker(&f.home.db_path).exists());
    let db = Db::open(&f.home.db_path).unwrap();
    assert_eq!(db.get_setting("keep").unwrap().as_deref(), Some("original"));
    assert!(!db
        .read()
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='migration_test'")
        .unwrap()
        .exists([])
        .unwrap());
    validate(&db.read()).unwrap();
    let failed = fs::read_dir(&f.home.runtime_dir)
        .unwrap()
        .flatten()
        .find(|x| {
            x.file_name()
                .to_string_lossy()
                .starts_with("failed-upgrade-")
        })
        .unwrap()
        .path();
    let c = open(&failed, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(identity(&c).unwrap().1, version);
    assert!(c
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='migration_test'")
        .unwrap()
        .exists([])
        .unwrap());
    assert!(f.rollback().is_err());
}

#[test]
fn late_failure_never_overwrites_an_accepted_database() {
    let f = Fixture::new();
    let owner = crate::platform::file_lock::exclusive(&f.home.root.join(".access/background.lock"))
        .unwrap();
    assert!(f.rollback().is_err());
    drop(owner);
    assert!(confirm(&f.home, |_| false).is_err());
    assert!(f.point.pending(&f.home).unwrap());
    confirm(&f.home, |a| a == &f.point.attempt).unwrap();
    assert!(!f.point.pending(&f.home).unwrap());
    let db = Db::open(&f.home.db_path).unwrap();
    db.set_setting("keep", "new work").unwrap();
    drop(db);
    assert!(f.rollback().is_err());
    f.installed("new");
    assert_eq!(
        Db::open(&f.home.db_path)
            .unwrap()
            .get_setting("keep")
            .unwrap()
            .as_deref(),
        Some("new work")
    );
}

#[test]
fn corrupt_backup_and_changed_program_do_not_publish_an_old_build() {
    let f = Fixture::new();
    let path = f.stage.join("old").join(FILES[0]);
    fs::write(&path, "changed").unwrap();
    assert!(f.rollback().is_err());
    f.installed("new");
    fs::write(path, "old").unwrap();
    fs::write(&f.point.path, b"damaged").unwrap();
    assert!(f.rollback().is_err());
    f.installed("new");
    assert!(f.point.pending(&f.home).unwrap());
}

#[test]
fn live_writer_blocks_rollback_and_a_retry_keeps_unchanged_format_data() {
    let f = Fixture::new();
    let writer = open(&f.home.db_path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE; UPDATE settings SET value='later' WHERE key='keep';")
        .unwrap();
    assert!(f.rollback().is_err());
    f.installed("new");
    assert!(f.point.pending(&f.home).unwrap());
    writer.execute_batch("COMMIT").unwrap();
    drop(writer);
    f.rollback().unwrap();
    f.installed("old");
    assert_eq!(
        Db::open(&f.home.db_path)
            .unwrap()
            .get_setting("keep")
            .unwrap()
            .as_deref(),
        Some("later")
    );
}

#[test]
fn same_format_definition_change_is_recovered_before_service_commit() {
    let f = Fixture::new();
    let c = open(&f.home.db_path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    c.execute_batch(
        "PRAGMA wal_autocheckpoint=0;
        BEGIN IMMEDIATE;
        ALTER TABLE settings ADD COLUMN candidate;
        UPDATE settings SET value='another draft' WHERE key='database.definition';
        UPDATE settings SET value='trial' WHERE key='keep';
        COMMIT;",
    )
    .unwrap();
    drop(c);
    f.rollback().unwrap();
    f.installed("old");
    let restored = Db::open(&f.home.db_path).unwrap();
    assert_eq!(
        restored.get_setting("keep").unwrap().as_deref(),
        Some("original")
    );
    assert!(restored
        .read()
        .prepare("SELECT candidate FROM settings")
        .is_err());
}
