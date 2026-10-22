use super::fixture::{self, Behaviour, channel_sign, db_factor, default_factor, mono_and_stereo};
use super::{BLOCK, assert_scaled, block, raw, spec};
use crate::{Failure, Processor};
use assert_no_alloc::{assert_no_alloc, violation_count};
use mixer_engine::{Insert, Layout};
use std::sync::atomic::Ordering;
use std::thread;

struct Run {
    _processor: Processor,
    audio: Vec<Vec<f32>>,
    violations: u32,
}

fn run_without_allocating(mut processor: Processor, layout: Layout, blocks: usize) -> Run {
    let mut audio: Vec<Vec<f32>> = (0..blocks)
        .map(|index| block(layout, index * BLOCK))
        .collect();
    thread::spawn(move || {
        for block in &mut audio {
            assert_no_alloc(|| processor.process(block));
        }
        assert_no_alloc(|| processor.retire());
        Run {
            _processor: processor,
            audio,
            violations: violation_count(),
        }
    })
    .join()
    .unwrap()
}

#[test]
fn starting_processing_and_delivering_parameters_do_not_allocate() {
    for layout in [Layout::Mono, Layout::Stereo] {
        let (mut plugin, _) = fixture::open(mono_and_stereo(), Behaviour::Gain);
        let processor = plugin.activate(&spec(layout)).unwrap();
        for _ in 0..100 {
            plugin.set("Gain", "+6").unwrap();
        }
        let run = run_without_allocating(processor, layout, 4);
        assert_eq!(run.violations, 0);
        for (index, block) in run.audio.iter().enumerate() {
            assert_scaled(block, layout, index * BLOCK, |channel| {
                db_factor(6.0) * channel_sign(channel)
            });
        }
    }
}

#[test]
fn an_output_event_flood_cannot_grow_anything() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::FloodOutputEvents);
    let processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let run = run_without_allocating(processor, Layout::Mono, 4);
    assert_eq!(run.violations, 0);
    for (index, block) in run.audio.iter().enumerate() {
        assert_scaled(block, Layout::Mono, index * BLOCK, |_| default_factor());
    }
    assert_eq!(probe.processed(), 4);
}

#[test]
fn the_failure_transition_does_not_allocate() {
    let (mut plugin, process_calls) = raw::open();
    let processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    let run = run_without_allocating(processor, Layout::Mono, 3);
    assert_eq!(run.violations, 0);
    for (index, block) in run.audio.iter().enumerate() {
        assert_scaled(block, Layout::Mono, index * BLOCK, |_| 0.0);
    }
    assert_eq!(process_calls.load(Ordering::SeqCst), 1);
    assert_eq!(plugin.failure(), Some(Failure::ProcessFailed));
}
