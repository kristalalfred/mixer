use super::fixture::{self, Behaviour, Callback, Probe, call, mono_and_stereo};
use super::{block, spec};
use crate::{Failure, Processor};
use mixer_engine::{Insert, Layout};
use std::process::Command;
use std::thread::{self, ThreadId};

const LEAKING_CHILD: &str = "MIXER_CLAP_LEAKING_CHILD";

fn on_worker(mut processor: Processor, blocks: usize, retire: bool) -> (Processor, ThreadId) {
    thread::spawn(move || {
        for _ in 0..blocks {
            processor.process(&mut block(Layout::Mono, 0));
        }
        if retire {
            processor.retire();
        }
        (processor, thread::current().id())
    })
    .join()
    .unwrap()
}

fn assert_exclusive(probe: &Probe) {
    assert_eq!(probe.overlaps(), 0, "audio-role calls overlapped");
}

#[test]
fn normal_removal_stops_on_the_audio_thread_and_tears_down_on_the_creator() {
    let creator = thread::current().id();
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let (processor, worker) = on_worker(processor, 3, true);
    drop(processor);
    drop(plugin);

    assert_eq!(
        probe.calls(),
        [
            call(Callback::Activate, creator),
            call(Callback::Start, worker),
            call(Callback::Stop, worker),
            call(Callback::Deactivate, creator),
            call(Callback::Destroy, creator),
        ]
    );
    assert_eq!(probe.processed(), 3);
    assert_exclusive(&probe);
}

#[test]
fn shutdown_without_retire_stops_once_during_deactivation() {
    let creator = thread::current().id();
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let (processor, worker) = on_worker(processor, 3, false);
    drop(processor);
    drop(plugin);

    assert_eq!(
        probe.calls(),
        [
            call(Callback::Activate, creator),
            call(Callback::Start, worker),
            call(Callback::Stop, creator),
            call(Callback::Deactivate, creator),
            call(Callback::Destroy, creator),
        ]
    );
    assert_exclusive(&probe);
}

#[test]
fn a_processor_that_never_processed_only_deactivates_and_destroys() {
    let creator = thread::current().id();
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let (processor, _) = on_worker(processor, 0, true);
    drop(processor);
    drop(plugin);

    assert_eq!(
        probe.calls(),
        [
            call(Callback::Activate, creator),
            call(Callback::Deactivate, creator),
            call(Callback::Destroy, creator),
        ]
    );
    assert_exclusive(&probe);
}

#[test]
fn a_refused_start_is_attempted_once_and_never_stopped() {
    let creator = thread::current().id();
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::RefuseStart);
    let processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let (processor, worker) = on_worker(processor, 3, true);
    assert_eq!(plugin.failure(), Some(Failure::StartRefused));
    drop(processor);
    drop(plugin);

    assert_eq!(
        probe.calls(),
        [
            call(Callback::Activate, creator),
            call(Callback::StartRefused, worker),
            call(Callback::Deactivate, creator),
            call(Callback::Destroy, creator),
        ]
    );
    assert_eq!(probe.processed(), 0);
    assert_exclusive(&probe);
}

#[test]
fn dropping_the_plugin_before_its_processor_warns_once_and_leaks() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::lifecycle::leaking_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(LEAKING_CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the child failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("1 passed"),
        "the child did not run:\n{stdout}"
    );
    let warnings: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("mixer-clap:"))
        .collect();
    assert_eq!(
        warnings,
        [
            "mixer-clap: Test Gain was dropped while its processor was alive, \
             so clack leaks the plugin instance instead of destroying it"
        ]
    );
}

#[test]
fn leaking_child() {
    if std::env::var_os(LEAKING_CHILD).is_none() {
        return;
    }
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::Gain);
    let processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let (processor, _) = on_worker(processor, 3, true);
    drop(plugin);
    drop(processor);

    let teardown: Vec<Callback> = probe
        .calls()
        .iter()
        .map(|call| call.callback)
        .filter(|callback| matches!(callback, Callback::Deactivate | Callback::Destroy))
        .collect();
    assert_eq!(teardown, []);
}
