use mixer_engine::{
    ChannelId, ChannelSpec, Control, ControlError, Engine, EngineConfig, Insert, InsertId, Layout,
    MAX_INSERTS,
};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::Duration;

const RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Process,
    Retire,
    Drop,
}

type Log = Arc<Mutex<Vec<(Event, ThreadId)>>>;

struct Tracked {
    log: Log,
}

impl Tracked {
    fn record(&self, event: Event) {
        self.log
            .lock()
            .unwrap()
            .push((event, thread::current().id()));
    }
}

impl Insert for Tracked {
    fn process(&mut self, _audio: &mut [f32]) {
        self.record(Event::Process);
    }

    fn retire(&mut self) {
        self.record(Event::Retire);
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.record(Event::Drop);
    }
}

fn add_tracked(control: &mut Control, channel: ChannelId) -> (InsertId, Log) {
    let log = Log::default();
    let insert = Tracked { log: log.clone() };
    let id = control
        .add_insert(channel, |_| Ok::<_, ControlError>(insert))
        .unwrap();
    (id, log)
}

fn events(log: &Log, event: Event) -> Vec<ThreadId> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|(logged, _)| *logged == event)
        .map(|(_, thread)| *thread)
        .collect()
}

enum Order {
    Process(usize),
    DropEngine,
}

struct Processor {
    orders: Sender<Order>,
    done: Receiver<()>,
    thread: JoinHandle<()>,
}

impl Processor {
    fn spawn(engine: Engine) -> Self {
        let (orders, inbox) = channel();
        let (finished, done) = channel();
        let thread = thread::spawn(move || {
            let mut engine = Some(engine);
            let mut blocks_done = 0;
            for order in inbox {
                match order {
                    Order::Process(blocks) => {
                        let engine = engine.as_mut().unwrap();
                        for _ in 0..blocks {
                            let frames = blocks_done * engine.block_size();
                            engine.process(Duration::from_secs_f64(frames as f64 / RATE as f64));
                            blocks_done += 1;
                        }
                    }
                    Order::DropEngine => drop(engine.take()),
                }
                finished.send(()).unwrap();
            }
        });
        Self {
            orders,
            done,
            thread,
        }
    }

    fn order(&self, order: Order) {
        self.orders.send(order).unwrap();
        self.done.recv().unwrap();
    }

    fn process(&self, blocks: usize) {
        self.order(Order::Process(blocks));
    }

    fn id(&self) -> ThreadId {
        self.thread.thread().id()
    }
}

fn start() -> (Processor, Control, ChannelId) {
    let (engine, mut control, _program) = mixer_engine::new(EngineConfig::default()).unwrap();
    let (channel, _writer) = control
        .add_channel(ChannelSpec::new(Layout::Mono, RATE))
        .unwrap();
    (Processor::spawn(engine), control, channel)
}

fn assert_retired_by(processor: &Processor, log: &Log, processed: bool) {
    assert_eq!(events(log, Event::Retire), [processor.id()]);
    assert!(events(log, Event::Drop).is_empty());
    assert!(
        events(log, Event::Process)
            .iter()
            .all(|thread| *thread == processor.id())
    );
    let order: Vec<Event> = log
        .lock()
        .unwrap()
        .iter()
        .map(|(event, _)| *event)
        .collect();
    let last_process = order.iter().rposition(|event| *event == Event::Process);
    assert_eq!(last_process.is_some(), processed);
    assert_eq!(order.last(), Some(&Event::Retire));
}

fn assert_dropped_here(log: &Log) {
    assert_eq!(events(log, Event::Drop), [thread::current().id()]);
    assert_eq!(events(log, Event::Retire).len(), 1);
}

fn assert_returned(control: &mut Control, id: InsertId, log: &Log, processor: &Processor) {
    assert_retired_by(processor, log, true);
    assert!(!control.has_insert(id));
    assert_dropped_here(log);
}

#[test]
fn a_removed_insert_is_retired_while_processing_and_dropped_by_control() {
    let (processor, mut control, channel) = start();
    let (id, log) = add_tracked(&mut control, channel);
    processor.process(20);

    control.remove_insert(id).unwrap();
    assert!(control.has_insert(id));
    processor.process(1);
    assert!(control.has_insert(id));
    processor.process(20);

    assert_returned(&mut control, id, &log, &processor);
}

#[test]
fn removing_a_channel_retires_its_inserts() {
    let (processor, mut control, channel) = start();
    let (id, log) = add_tracked(&mut control, channel);
    processor.process(20);

    control.remove_channel(channel).unwrap();
    assert!(control.has_insert(id));
    assert!(matches!(
        control.remove_insert(id),
        Err(ControlError::UnknownInsert(_))
    ));
    processor.process(20);

    assert_returned(&mut control, id, &log, &processor);
}

#[test]
fn an_insert_fading_out_leaves_once_with_its_removed_channel() {
    let (processor, mut control, channel) = start();
    let (id, log) = add_tracked(&mut control, channel);
    processor.process(20);

    control.remove_insert(id).unwrap();
    processor.process(1);
    control.remove_channel(channel).unwrap();
    processor.process(20);

    assert_returned(&mut control, id, &log, &processor);
}

#[test]
fn an_insert_removed_before_any_block_is_retired_unprocessed() {
    let (processor, mut control, channel) = start();
    let (id, log) = add_tracked(&mut control, channel);
    control.remove_insert(id).unwrap();
    processor.process(1);

    assert_retired_by(&processor, &log, false);
    assert!(!control.has_insert(id));
    assert_dropped_here(&log);
}

#[test]
fn dropping_the_engine_hands_back_every_insert() {
    let (processor, mut control, channel) = start();
    let (live, live_log) = add_tracked(&mut control, channel);
    processor.process(20);
    let (pending, pending_log) = add_tracked(&mut control, channel);

    processor.order(Order::DropEngine);

    assert_retired_by(&processor, &live_log, true);
    assert_retired_by(&processor, &pending_log, false);
    assert!(!control.has_insert(live));
    assert!(!control.has_insert(pending));
    assert_dropped_here(&live_log);
    assert_dropped_here(&pending_log);
}

struct Counted {
    drops: Arc<AtomicUsize>,
}

impl Insert for Counted {
    fn process(&mut self, _audio: &mut [f32]) {}

    fn latency(&self) -> u32 {
        RATE
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Debug)]
enum BuildError {
    Control(ControlError),
    Refused,
}

impl From<ControlError> for BuildError {
    fn from(error: ControlError) -> Self {
        BuildError::Control(error)
    }
}

#[test]
fn add_insert_checks_room_before_building() {
    let (mut engine, mut control, _program) = mixer_engine::new(EngineConfig::default()).unwrap();
    let (channel, _writer) = control
        .add_channel(ChannelSpec::new(Layout::Stereo, RATE))
        .unwrap();
    let drops = Arc::new(AtomicUsize::new(0));
    let builds = Cell::new(0);
    let try_add = |control: &mut Control, channel: ChannelId| {
        control.add_insert(channel, |_| {
            builds.set(builds.get() + 1);
            Ok::<_, BuildError>(Counted {
                drops: drops.clone(),
            })
        })
    };

    let refused = control.add_insert(channel, |_| Err::<Counted, _>(BuildError::Refused));
    assert!(matches!(refused, Err(BuildError::Refused)));
    for _ in 0..MAX_INSERTS {
        try_add(&mut control, channel).unwrap();
    }
    assert!(matches!(
        try_add(&mut control, channel),
        Err(BuildError::Control(ControlError::NoFreeInsertSlot(full))) if full == channel
    ));

    let (gone, _writer) = control
        .add_channel(ChannelSpec::new(Layout::Mono, RATE))
        .unwrap();
    control.remove_channel(gone).unwrap();
    assert!(matches!(
        try_add(&mut control, gone),
        Err(BuildError::Control(ControlError::UnknownChannel(_)))
    ));

    let (open, _writer) = control
        .add_channel(ChannelSpec::new(Layout::Mono, RATE))
        .unwrap();
    while control.set_fader(open, 0.0).is_ok() {}
    assert!(matches!(
        try_add(&mut control, open),
        Err(BuildError::Control(ControlError::QueueFull))
    ));

    assert_eq!(builds.get(), MAX_INSERTS);
    engine.process(Duration::ZERO);
    try_add(&mut control, open).unwrap();
    assert_eq!(builds.get(), MAX_INSERTS + 1);
}

#[test]
fn every_slot_is_returned_and_reusable_after_removing_everything() {
    let config = EngineConfig {
        max_channels: 3,
        max_buses: 2,
        ..EngineConfig::default()
    };
    let (mut engine, mut control, _program) = mixer_engine::new(config.clone()).unwrap();
    let drops = Arc::new(AtomicUsize::new(0));
    let saturate = |control: &mut Control| {
        let mut channels = Vec::new();
        let mut inserts = Vec::new();
        for _ in 0..config.max_channels {
            let (channel, _writer) = control
                .add_channel(ChannelSpec::new(Layout::Stereo, RATE))
                .unwrap();
            for _ in 0..MAX_INSERTS {
                let insert = Counted {
                    drops: drops.clone(),
                };
                inserts.push(
                    control
                        .add_insert(channel, |_| Ok::<_, ControlError>(insert))
                        .unwrap(),
                );
            }
            channels.push(channel);
        }
        let buses: Vec<_> = (0..config.max_buses)
            .map(|_| control.add_aux().unwrap().0)
            .collect();
        assert!(matches!(
            control.add_channel(ChannelSpec::new(Layout::Mono, RATE)),
            Err(ControlError::NoFreeSlot)
        ));
        assert!(matches!(control.add_aux(), Err(ControlError::NoFreeSlot)));
        (channels, inserts, buses)
    };
    let run = |engine: &mut Engine, blocks: usize| {
        for _ in 0..blocks {
            engine.process(Duration::ZERO);
        }
    };

    let (channels, inserts, buses) = saturate(&mut control);
    run(&mut engine, 5);
    for insert in &inserts {
        control.remove_insert(*insert).unwrap();
    }
    for channel in channels {
        control.remove_channel(channel).unwrap();
    }
    for bus in buses {
        control.remove_bus(bus).unwrap();
    }
    run(&mut engine, 50);

    assert_eq!(drops.load(Ordering::SeqCst), 0);
    for insert in &inserts {
        assert!(!control.has_insert(*insert));
    }
    assert_eq!(drops.load(Ordering::SeqCst), inserts.len());
    saturate(&mut control);
}
