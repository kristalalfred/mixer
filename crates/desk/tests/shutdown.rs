use mixer_desk::Desk;
use mixer_engine::{ChannelSpec, EngineConfig, Layout};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

// Claude: run with --nocapture; the late release must print one warning naming the
// plugin and the early one none.
#[test]
#[ignore = "needs the installed Voice Modulator"]
fn dropping_the_desk_waits_for_an_engine_another_thread_still_holds() {
    let (desk_dropped, engine_dropped) = drop_desk_then_engine_after(Duration::from_millis(300));
    assert!(
        desk_dropped >= engine_dropped,
        "the desk let go of its plugin while the engine still held the processor"
    );
}

#[test]
#[ignore = "needs the installed Voice Modulator"]
fn a_desk_gives_up_on_an_engine_held_past_its_patience_and_keeps_the_plugin() {
    let (desk_dropped, engine_dropped) = drop_desk_then_engine_after(Duration::from_secs(3));
    assert!(desk_dropped < engine_dropped);
}

fn drop_desk_then_engine_after(hold: Duration) -> (Instant, Instant) {
    let (mut engine, control, _program) = mixer_engine::new(EngineConfig::default()).unwrap();
    let mut desk = Desk::new(control);
    let _writer = desk
        .add_channel("mic", ChannelSpec::new(Layout::Mono, 48_000))
        .unwrap();
    desk.add_insert("mic", "voice", "Voice Modulator").unwrap();

    let (idle, idled) = mpsc::channel::<()>();
    let (release, released) = mpsc::channel::<()>();
    let holder = thread::spawn(move || {
        for block in 0..200 {
            engine.process(Duration::from_millis(block));
        }
        idle.send(()).unwrap();
        released.recv().unwrap();
        drop(engine);
        Instant::now()
    });
    idled.recv().unwrap();
    let releaser = thread::spawn(move || {
        thread::sleep(hold);
        release.send(()).unwrap();
    });

    drop(desk);
    let desk_dropped = Instant::now();
    let engine_dropped = holder.join().unwrap();
    releaser.join().unwrap();
    (desk_dropped, engine_dropped)
}
