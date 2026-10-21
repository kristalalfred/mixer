use crate::clock;
use mixer_signal::Feed;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

const TICK: Duration = Duration::from_millis(2);

type Feeds = Arc<Mutex<BTreeMap<String, Feed>>>;

pub(crate) struct Generator {
    feeds: Feeds,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Generator {
    pub fn start() -> Self {
        let feeds = Feeds::default();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("mixer-generator".into())
            .spawn({
                let feeds = Arc::clone(&feeds);
                let stop = Arc::clone(&stop);
                move || {
                    while !stop.load(Ordering::Relaxed) {
                        let now = clock::now().as_secs_f64();
                        for feed in lock(&feeds).values_mut() {
                            feed.advance_to(now);
                        }
                        std::thread::sleep(TICK);
                    }
                }
            })
            .expect("the generator thread starts");
        Self {
            feeds,
            stop,
            thread: Some(thread),
        }
    }

    pub fn add(&self, name: &str, feed: Feed) {
        lock(&self.feeds).insert(name.to_string(), feed);
    }

    pub fn remove(&self, name: &str) {
        lock(&self.feeds).remove(name);
    }

    pub fn with<T>(&self, name: &str, change: impl FnOnce(&mut Feed) -> T) -> Option<T> {
        lock(&self.feeds).get_mut(name).map(change)
    }
}

impl Drop for Generator {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(feeds: &Feeds) -> std::sync::MutexGuard<'_, BTreeMap<String, Feed>> {
    feeds.lock().unwrap_or_else(PoisonError::into_inner)
}
