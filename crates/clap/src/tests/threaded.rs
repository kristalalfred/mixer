use super::fixture::{
    self, Behaviour, Callback, Probe, Role, channel_sign, db_factor, mono_and_stereo,
};
use super::{BLOCK, assert_scaled, block, spec};
use crate::{Failure, ThreadedPlugin};
use mixer_engine::{Insert, Layout};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

fn open(behaviour: Behaviour) -> (ThreadedPlugin, Arc<Probe>) {
    let (probes, probe) = mpsc::channel();
    let plugin = ThreadedPlugin::start(move || {
        let (plugin, probe) = fixture::open(mono_and_stereo(), behaviour);
        probes.send(probe).unwrap();
        Ok(plugin)
    })
    .unwrap();
    (plugin, probe.recv().unwrap())
}

fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_handle_moves_between_threads_while_its_plugin_stays_on_one() {
    let (plugin, probe) = open(Behaviour::Gain);
    let (mut plugin, mut processor) = thread::spawn(move || {
        let mut plugin = plugin;
        let processor = plugin.activate(&spec(Layout::Stereo)).unwrap();
        (plugin, processor)
    })
    .join()
    .unwrap();
    let mut audio = block(Layout::Stereo, 0);
    processor.process(&mut audio);

    let mut plugin = thread::spawn(move || {
        plugin.set("Gain", "-6").unwrap();
        plugin
    })
    .join()
    .unwrap();
    let mut audio = block(Layout::Stereo, BLOCK);
    processor.process(&mut audio);
    assert_scaled(&audio, Layout::Stereo, BLOCK, |channel| {
        db_factor(-6.0) * channel_sign(channel)
    });
    assert!(plugin.set("Volume", "-6").is_err());
    assert_eq!(plugin.name(), fixture::NAME);

    processor.retire();
    drop(processor);
    drop(plugin);
    let main: Vec<_> = probe
        .calls()
        .into_iter()
        .filter(|call| call.role == Role::Main)
        .collect();
    assert_eq!(
        main.iter().map(|call| call.callback).collect::<Vec<_>>(),
        [Callback::Activate, Callback::Deactivate, Callback::Destroy]
    );
    assert!(main.iter().all(|call| call.thread == main[0].thread));
    assert_ne!(main[0].thread, thread::current().id());
}

#[test]
fn the_plugin_thread_runs_requested_callbacks_and_reports_failures() {
    let (mut callbacks, probe) = open(Behaviour::RequestCallbacks);
    let mut processor = callbacks.activate(&spec(Layout::Mono)).unwrap();
    processor.process(&mut block(Layout::Mono, 0));
    eventually("a requested callback", || {
        probe.main_thread_callbacks() >= 2
    });
    processor.retire();
    drop(processor);

    let (mut refusing, _) = open(Behaviour::RefuseStart);
    let mut processor = refusing.activate(&spec(Layout::Mono)).unwrap();
    assert_eq!(refusing.failure(), None);
    processor.process(&mut block(Layout::Mono, 0));
    eventually("the refused start", || {
        refusing.failure() == Some(Failure::StartRefused)
    });
    processor.retire();
}
