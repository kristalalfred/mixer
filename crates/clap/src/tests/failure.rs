use super::fixture::{self, Behaviour, Callback, call, default_factor, mono_and_stereo};
use super::{BLOCK, assert_scaled, block, spec};
use crate::{ClapError, Failure};
use mixer_engine::{Insert, Layout};
use std::thread;

#[test]
fn a_refused_activation_is_an_error_and_the_plugin_is_still_destroyed() {
    let creator = thread::current().id();
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::RefuseActivation);
    match plugin.activate(&spec(Layout::Mono)) {
        Err(ClapError::Activation { reason, .. }) => {
            assert_eq!(reason, "it refused 48000 Hz with 32-frame blocks")
        }
        other => panic!("expected an activation error, got {:?}", other.err()),
    }
    assert_eq!(plugin.failure(), None);
    drop(plugin);

    assert_eq!(
        probe.calls(),
        [
            call(Callback::Activate, creator),
            call(Callback::Destroy, creator),
        ]
    );
}

#[test]
fn a_refused_start_silences_every_block_without_retrying() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::RefuseStart);
    let mut processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    assert_eq!(plugin.failure(), None);
    for first_frame in [0, BLOCK, 2 * BLOCK] {
        let mut audio = block(Layout::Mono, first_frame);
        processor.process(&mut audio);
        assert_scaled(&audio, Layout::Mono, first_frame, |_| 0.0);
        assert_eq!(plugin.failure(), Some(Failure::StartRefused));
    }
    assert_eq!(probe.count(Callback::StartRefused), 1);
    assert_eq!(probe.processed(), 0);

    processor.retire();
    drop(processor);
    drop(plugin);
    assert_eq!(probe.count(Callback::Stop), 0);
    assert_eq!(probe.count(Callback::Deactivate), 1);
    assert_eq!(probe.count(Callback::Destroy), 1);
}

#[test]
fn a_block_with_a_sample_that_is_not_a_number_silences_the_plugin_for_good() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::NanOnBlock(1));
    let mut processor = plugin.activate(&spec(Layout::Stereo)).unwrap();
    let mut audio = block(Layout::Stereo, 0);
    processor.process(&mut audio);
    assert_eq!(plugin.failure(), None);
    for index in 1..4 {
        let mut audio = block(Layout::Stereo, index * BLOCK);
        processor.process(&mut audio);
        assert_scaled(&audio, Layout::Stereo, index * BLOCK, |_| 0.0);
        assert_eq!(plugin.failure(), Some(Failure::InvalidOutput));
    }
    assert_eq!(probe.processed(), 2);
    processor.retire();
}

#[test]
fn a_process_error_silences_that_block_and_every_later_one() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::FailProcessOnBlock(2));
    let mut processor = plugin.activate(&spec(Layout::Stereo)).unwrap();
    for index in 0..2 {
        let mut audio = block(Layout::Stereo, index * BLOCK);
        processor.process(&mut audio);
        assert_scaled(&audio, Layout::Stereo, index * BLOCK, |channel| {
            default_factor() * fixture::channel_sign(channel)
        });
        assert_eq!(plugin.failure(), None);
    }
    for index in 2..5 {
        let mut audio = block(Layout::Stereo, index * BLOCK);
        processor.process(&mut audio);
        assert_scaled(&audio, Layout::Stereo, index * BLOCK, |_| 0.0);
        assert_eq!(plugin.failure(), Some(Failure::ProcessFailed));
    }
    assert_eq!(probe.processed(), 3);

    processor.retire();
    drop(processor);
    drop(plugin);
    for callback in [
        Callback::Activate,
        Callback::Start,
        Callback::Stop,
        Callback::Deactivate,
        Callback::Destroy,
    ] {
        assert_eq!(probe.count(callback), 1, "{callback:?}");
    }
    assert_eq!(probe.overlaps(), 0);
}
