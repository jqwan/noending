//! Desktop refresh after a database commit or a public agent card change.
use crate::{storage::Db, workspace::home::NoEndingHome};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

pub struct ChangeWatcher {
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}
impl ChangeWatcher {
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.lock().unwrap().take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
impl Drop for ChangeWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}
pub fn watch_changes(
    db: Arc<Db>,
    home: &NoEndingHome,
    changed: impl Fn() + Send + 'static,
) -> ChangeWatcher {
    watch_with_tick(db, home, changed, || {})
}

pub(crate) fn watch_with_tick(
    db: Arc<Db>,
    home: &NoEndingHome,
    changed: impl Fn() + Send + 'static,
    mut tick: impl FnMut() + Send + 'static,
) -> ChangeWatcher {
    let marker = home.runtime_dir.join("agent-card-changed");
    let card_stamp = move || std::fs::read_to_string(&marker).ok();
    let mut previous_card = card_stamp();
    // Compare on the writer connection, so this process's own commits don't
    // cause duplicate UI notifications. No scan or connection file is needed.
    let version = || {
        db.write()
            .pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
    };
    let mut previous = version().ok();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = std::thread::spawn(move || {
        while !worker_stop.load(Ordering::Acquire) {
            std::thread::park_timeout(std::time::Duration::from_millis(500));
            if worker_stop.load(Ordering::Acquire) {
                break;
            }
            tick();
            let current = db
                .write()
                .pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0));
            let card = card_stamp();
            let mut refresh = card != previous_card;
            previous_card = card;
            if let Ok(current) = current {
                refresh |= previous.is_some_and(|previous| previous != current);
                previous = Some(current);
            }
            if refresh {
                changed();
            }
        }
    });
    ChangeWatcher {
        stop,
        worker: Mutex::new(Some(worker)),
    }
}
