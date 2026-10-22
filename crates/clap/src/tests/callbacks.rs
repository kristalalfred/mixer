use super::fixture::{self, Behaviour, mono_and_stereo};
use super::{block, spec};
use mixer_engine::{Insert, Layout};
use std::thread;

#[test]
fn poll_runs_callbacks_requested_while_processing_and_from_inside_the_callback() {
    let (mut plugin, probe) = fixture::open(mono_and_stereo(), Behaviour::RequestCallbacks);
    let mut processor = plugin.activate(&spec(Layout::Mono)).unwrap();
    plugin.poll();
    assert_eq!(probe.main_thread_callbacks(), 0);

    let mut processor = thread::spawn(move || {
        processor.process(&mut block(Layout::Mono, 0));
        processor
    })
    .join()
    .unwrap();

    plugin.poll();
    assert_eq!(probe.main_thread_callbacks(), 1);
    plugin.poll();
    assert_eq!(probe.main_thread_callbacks(), 2);
    plugin.poll();
    assert_eq!(probe.main_thread_callbacks(), 2);
    processor.retire();
}
