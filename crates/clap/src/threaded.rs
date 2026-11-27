use crate::{ClapError, Failure, Plugin, Processor};
use mixer_engine::InsertSpec;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

const POLL_INTERVAL: Duration = Duration::from_millis(10);

type Job = Box<dyn FnOnce(&mut Held) + Send>;

static JOBS: LazyLock<Sender<Job>> = LazyLock::new(|| {
    let (jobs, received) = mpsc::channel();
    thread::Builder::new()
        .name("clap plugins".to_string())
        .spawn(move || serve(received))
        .expect("the plugin thread starts");
    jobs
});

#[derive(Default)]
struct Held {
    plugins: HashMap<u64, Entry>,
    next: u64,
}

struct Entry {
    plugin: Plugin,
    failure: Arc<Mutex<Option<Failure>>>,
}

impl Held {
    fn plugin(&mut self, id: u64) -> &mut Plugin {
        &mut self
            .plugins
            .get_mut(&id)
            .expect("a handle keeps its plugin until it drops")
            .plugin
    }
}

// Claude: CLAP lets a plugin's main-thread side be used only from the thread that
// created it, so one thread owns every plugin and serves the handles. It also runs
// the callbacks plugins ask for and mirrors their failures for the handles to read.
fn serve(jobs: Receiver<Job>) {
    let mut held = Held::default();
    loop {
        match jobs.recv_timeout(POLL_INTERVAL) {
            Ok(job) => job(&mut held),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        for entry in held.plugins.values_mut() {
            entry.plugin.poll();
            let failure = entry.plugin.failure();
            *entry.failure.lock().unwrap() = failure;
        }
    }
}

fn call<T: Send + 'static>(job: impl FnOnce(&mut Held) -> T + Send + 'static) -> T {
    let (reply, answer) = mpsc::sync_channel(1);
    JOBS.send(Box::new(move |held| {
        let _ = reply.send(job(held));
    }))
    .expect("the plugin thread runs for as long as the process");
    answer.recv().expect("the plugin thread answers every call")
}

pub struct ThreadedPlugin {
    id: u64,
    name: String,
    failure: Arc<Mutex<Option<Failure>>>,
}

impl ThreadedPlugin {
    pub fn open(query: &str) -> Result<ThreadedPlugin, ClapError> {
        let query = query.to_string();
        ThreadedPlugin::start(move || Plugin::open(&query))
    }

    pub(crate) fn start(
        make: impl FnOnce() -> Result<Plugin, ClapError> + Send + 'static,
    ) -> Result<ThreadedPlugin, ClapError> {
        call(move |held| {
            let plugin = make()?;
            let name = plugin.name().to_string();
            let failure = Arc::new(Mutex::new(None));
            let id = held.next;
            held.next += 1;
            held.plugins.insert(
                id,
                Entry {
                    plugin,
                    failure: failure.clone(),
                },
            );
            Ok(ThreadedPlugin { id, name, failure })
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn activate(&mut self, spec: &InsertSpec) -> Result<Processor, ClapError> {
        let (id, spec) = (self.id, *spec);
        call(move |held| held.plugin(id).activate(&spec))
    }

    pub fn set(&mut self, param: &str, value: &str) -> Result<(), ClapError> {
        let (id, param, value) = (self.id, param.to_string(), value.to_string());
        call(move |held| held.plugin(id).set(&param, &value))
    }

    pub fn failure(&self) -> Option<Failure> {
        *self.failure.lock().unwrap()
    }
}

impl Drop for ThreadedPlugin {
    fn drop(&mut self) {
        let id = self.id;
        call(move |held| {
            held.plugins.remove(&id);
        });
    }
}
