use mixer_engine::{Control, InsertId};
use std::time::{Duration, Instant};

// Claude: a plugin has to outlive its processor, so each insert's main-thread
// companion is held until the engine has handed the insert back and Control has
// dropped it. Nothing else decides when a companion may go.
pub(crate) struct Companions<T> {
    held: Vec<(InsertId, T)>,
}

impl<T> Companions<T> {
    pub fn new() -> Self {
        Self { held: Vec::new() }
    }

    pub fn hold(&mut self, id: InsertId, companion: T) {
        self.held.push((id, companion));
    }

    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (InsertId, &T)> {
        self.held.iter().map(|(id, companion)| (*id, companion))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (InsertId, &mut T)> {
        self.held.iter_mut().map(|(id, companion)| (*id, companion))
    }

    pub fn reclaim(&mut self, control: &mut Control) {
        self.held.retain(|(id, _)| control.has_insert(*id));
    }

    // Claude: waiting without a bound would hang a caller that still owns an idle
    // engine, so whatever the engine has not handed back by then goes to leak. In
    // WebAssembly nothing else can hand an insert back while this waits, and the
    // clock panics, so it leaks at once.
    pub fn settle(&mut self, control: &mut Control, patience: Duration, mut leak: impl FnMut(T)) {
        self.reclaim(control);
        if !self.held.is_empty() && cfg!(not(target_family = "wasm")) {
            let deadline = Instant::now() + patience;
            while !self.held.is_empty() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
                self.reclaim(control);
            }
        }
        for (_, companion) in self.held.drain(..) {
            leak(companion);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixer_engine::{ChannelSpec, ControlError, Engine, EngineConfig, Insert, Layout};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, ThreadId};

    #[derive(Debug, PartialEq)]
    enum Event {
        Retired(ThreadId),
        InsertDropped(ThreadId),
        CompanionDropped(ThreadId),
    }

    type Log = Arc<Mutex<Vec<Event>>>;

    fn record(log: &Log, event: Event) {
        log.lock().unwrap().push(event);
    }

    struct Recorded(Log);

    impl Insert for Recorded {
        fn process(&mut self, _audio: &mut [f32]) {}

        fn retire(&mut self) {
            record(&self.0, Event::Retired(thread::current().id()));
        }
    }

    impl Drop for Recorded {
        fn drop(&mut self) {
            record(&self.0, Event::InsertDropped(thread::current().id()));
        }
    }

    struct Companion(Log);

    impl Drop for Companion {
        fn drop(&mut self) {
            record(&self.0, Event::CompanionDropped(thread::current().id()));
        }
    }

    struct Rig {
        control: Control,
        companions: Companions<Companion>,
        id: InsertId,
        log: Log,
    }

    fn rig() -> (Engine, Rig) {
        let (engine, mut control, _program) = mixer_engine::new(EngineConfig::default()).unwrap();
        let (channel, _writer) = control
            .add_channel(ChannelSpec::new(Layout::Mono, 48_000))
            .unwrap();
        let log = Log::default();
        let id = control
            .add_insert(channel, |_| Ok::<_, ControlError>(Recorded(log.clone())))
            .unwrap();
        let mut companions = Companions::new();
        companions.hold(id, Companion(log.clone()));
        (
            engine,
            Rig {
                control,
                companions,
                id,
                log,
            },
        )
    }

    fn process(engine: &mut Engine, blocks: u64) {
        for block in 0..blocks {
            engine.process(Duration::from_millis(block));
        }
    }

    fn events(log: &Log) -> Vec<Event> {
        std::mem::take(&mut *log.lock().unwrap())
    }

    fn settle(rig: &mut Rig, patience: Duration) -> usize {
        let mut leaked = 0;
        rig.companions
            .settle(&mut rig.control, patience, |companion| {
                leaked += 1;
                std::mem::forget(companion);
            });
        leaked
    }

    #[test]
    fn a_companion_goes_only_after_the_insert_another_thread_held() {
        let (mut engine, mut rig) = rig();
        let holder = thread::spawn(move || {
            process(&mut engine, 20);
            thread::sleep(Duration::from_millis(100));
            drop(engine);
            thread::current().id()
        });
        assert_eq!(settle(&mut rig, Duration::from_secs(5)), 0);
        let holder = holder.join().unwrap();
        let main = thread::current().id();
        assert_eq!(
            events(&rig.log),
            [
                Event::Retired(holder),
                Event::InsertDropped(main),
                Event::CompanionDropped(main)
            ]
        );
        assert!(!rig.control.has_insert(rig.id));
    }

    #[test]
    fn a_companion_the_engine_still_holds_past_the_patience_is_leaked_not_dropped() {
        let (mut engine, mut rig) = rig();
        let (release, released) = mpsc::channel::<()>();
        let holder = thread::spawn(move || {
            process(&mut engine, 20);
            released.recv().unwrap();
            drop(engine);
            thread::current().id()
        });
        assert_eq!(settle(&mut rig, Duration::from_millis(100)), 1);
        assert!(events(&rig.log).is_empty());
        release.send(()).unwrap();
        let holder = holder.join().unwrap();
        assert!(!rig.control.has_insert(rig.id));
        assert_eq!(
            events(&rig.log),
            [
                Event::Retired(holder),
                Event::InsertDropped(thread::current().id())
            ]
        );
    }

    #[test]
    fn an_insert_whose_add_never_ran_still_comes_back_first() {
        let (engine, mut rig) = rig();
        let holder = thread::spawn(move || {
            drop(engine);
            thread::current().id()
        });
        let holder = holder.join().unwrap();
        assert_eq!(settle(&mut rig, Duration::from_secs(5)), 0);
        let main = thread::current().id();
        assert_eq!(
            events(&rig.log),
            [
                Event::Retired(holder),
                Event::InsertDropped(main),
                Event::CompanionDropped(main)
            ]
        );
    }

    #[test]
    fn a_removed_insert_already_handed_back_is_reclaimed_before_its_companion_goes() {
        let (mut engine, mut rig) = rig();
        process(&mut engine, 20);
        rig.control.remove_insert(rig.id).unwrap();
        process(&mut engine, 40);
        assert_eq!(settle(&mut rig, Duration::from_secs(5)), 0);
        let main = thread::current().id();
        assert_eq!(
            events(&rig.log),
            [
                Event::Retired(main),
                Event::InsertDropped(main),
                Event::CompanionDropped(main)
            ]
        );
    }

    #[test]
    fn a_removal_the_full_queue_refused_does_not_release_the_companion() {
        let (mut engine, mut rig) = rig();
        process(&mut engine, 20);
        let (channel, _writer) = rig
            .control
            .add_channel(ChannelSpec::new(Layout::Mono, 48_000))
            .unwrap();
        while rig.control.set_fader(channel, -6.0).is_ok() {}
        assert!(rig.control.remove_insert(rig.id).is_err());
        rig.companions.reclaim(&mut rig.control);
        assert_eq!(rig.companions.len(), 1);
        assert!(events(&rig.log).is_empty());

        let holder = thread::spawn(move || {
            drop(engine);
            thread::current().id()
        });
        let holder = holder.join().unwrap();
        assert_eq!(settle(&mut rig, Duration::from_secs(5)), 0);
        let main = thread::current().id();
        assert_eq!(
            events(&rig.log),
            [
                Event::Retired(holder),
                Event::InsertDropped(main),
                Event::CompanionDropped(main)
            ]
        );
    }
}
