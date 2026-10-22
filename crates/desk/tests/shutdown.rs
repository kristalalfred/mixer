use mixer_desk::Desk;
use mixer_engine::{ChannelSpec, EngineConfig, Layout};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const CHILD: &str = "MIXER_DESK_SHUTDOWN_CHILD";
const KEPT: &str = "warning: Voice Modulator is still processing in an engine that was not stopped, so it stays loaded";

#[test]
#[ignore = "needs the installed Voice Modulator"]
fn dropping_the_desk_waits_for_an_engine_another_thread_still_holds() {
    let Some(stderr) = alone(
        "dropping_the_desk_waits_for_an_engine_another_thread_still_holds",
        || {
            let (desk_dropped, engine_dropped) =
                drop_desk_then_engine_after(Duration::from_millis(300));
            assert!(
                desk_dropped >= engine_dropped,
                "the desk let go of its plugin while the engine still held the processor"
            );
        },
    ) else {
        return;
    };
    assert_eq!(warnings(&stderr), Vec::<&str>::new());
}

#[test]
#[ignore = "needs the installed Voice Modulator"]
fn a_desk_gives_up_on_an_engine_held_past_its_patience_and_keeps_the_plugin() {
    let Some(stderr) = alone(
        "a_desk_gives_up_on_an_engine_held_past_its_patience_and_keeps_the_plugin",
        || {
            let (desk_dropped, engine_dropped) =
                drop_desk_then_engine_after(Duration::from_secs(3));
            assert!(desk_dropped < engine_dropped);
        },
    ) else {
        return;
    };
    assert_eq!(warnings(&stderr), [KEPT]);
}

// Claude: a plugin the desk had to keep stays loaded until the process exits, and
// only a separate process shows what was written to stderr, so each case runs alone.
fn alone(test: &str, case: impl FnOnce()) -> Option<String> {
    if std::env::var_os(CHILD).is_some() {
        case();
        return None;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{test} failed alone:\n{stderr}");
    Some(stderr)
}

fn warnings(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.starts_with("warning:") || line.starts_with("mixer-clap:"))
        .collect()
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
