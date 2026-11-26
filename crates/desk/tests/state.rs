use mixer_desk::{
    Change, ChannelSpec, Desk, Engine, EngineConfig, Layout, OutputKind, SendState, Tap,
};
use serde_json::json;
use std::time::Duration;

fn desk() -> (Desk, Engine) {
    let (engine, control, _program) = mixer_engine::new(EngineConfig::default()).unwrap();
    let mut desk = Desk::new(control);
    desk.add_channel("host", ChannelSpec::new(Layout::Mono, 48_000))
        .unwrap();
    desk.add_channel("guest", ChannelSpec::new(Layout::Stereo, 48_000))
        .unwrap();
    desk.add_aux("monitor").unwrap();
    desk.add_mix_minus("guest", "minus-guest").unwrap();
    (desk, engine)
}

fn change(value: serde_json::Value) -> Change {
    serde_json::from_value(value).unwrap()
}

#[test]
fn applies_changes_read_from_json() {
    let (mut desk, _engine) = desk();
    for value in [
        json!({"op": "fader", "target": "host", "db": null}),
        json!({"op": "mute", "target": "monitor", "muted": true}),
        json!({"op": "pan", "channel": "guest", "pan": -0.5}),
        json!({"op": "trim", "channel": "guest", "db": 6}),
        json!({"op": "program", "channel": "guest", "assigned": false}),
        json!({"op": "send", "channel": "host", "aux": "monitor", "db": -6, "tap": "pre"}),
    ] {
        desk.apply(&change(value)).unwrap();
    }
    let host = desk.channel_settings("host").unwrap();
    assert_eq!(host.fader_db, f32::NEG_INFINITY);
    let guest = desk.channel_settings("guest").unwrap();
    assert_eq!(
        (guest.pan, guest.trim_db, guest.program),
        (-0.5, 6.0, false)
    );
    assert!(desk.output_settings("monitor").unwrap().muted);
    assert!(
        desk.apply(&change(
            json!({"op": "send", "channel": "host", "aux": "minus-guest", "db": 0, "tap": "post"})
        ))
        .is_err()
    );
}

#[test]
fn a_snapshot_carries_settings_sends_and_what_each_output_is() {
    let (mut desk, mut engine) = desk();
    desk.send("host", "monitor", -6.0, Tap::PreFader).unwrap();
    desk.send("host", "monitor", -3.0, Tap::PostFader).unwrap();
    desk.fader("guest", -10.0).unwrap();
    engine.process(Duration::ZERO);

    let snapshot = desk.snapshot();
    let names: Vec<&str> = snapshot.channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["host", "guest"]);
    assert_eq!(
        snapshot.channels[0].sends,
        [SendState {
            aux: "monitor".into(),
            db: -3.0,
            tap: Tap::PostFader
        }]
    );
    assert_eq!(snapshot.channels[1].settings.fader_db, -10.0);
    let kinds: Vec<(&str, &OutputKind)> = snapshot
        .outputs
        .iter()
        .map(|output| (output.name.as_str(), &output.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("program", &OutputKind::Program),
            ("monitor", &OutputKind::Aux),
            (
                "minus-guest",
                &OutputKind::MixMinus {
                    channel: "guest".into()
                }
            ),
        ]
    );
}

#[test]
fn removing_an_aux_forgets_the_sends_to_it() {
    let (mut desk, _engine) = desk();
    desk.send("host", "monitor", -6.0, Tap::PreFader).unwrap();
    desk.remove("monitor").unwrap();
    assert!(desk.snapshot().channels[0].sends.is_empty());
}

#[test]
fn a_snapshot_reads_as_camel_case_json_with_silence_as_null() {
    let (mut desk, _engine) = desk();
    desk.fader("host", f32::NEG_INFINITY).unwrap();
    let json = serde_json::to_value(desk.snapshot()).unwrap();
    let host = &json["channels"][0];
    assert_eq!(host["settings"]["faderDb"], json!(null));
    assert_eq!(host["settings"]["program"], json!(true));
    assert!(host["peakDbfs"].is_array());
    assert!(host["input"]["bufferedMs"].is_number());
    assert_eq!(
        json["outputs"][2],
        json!({
            "name": "minus-guest",
            "kind": "mixMinus",
            "channel": "guest",
            "settings": {"faderDb": 0.0, "muted": false},
            "peakDbfs": [null, null],
            "droppedFrames": 0,
        })
    );
    assert!(json["loudness"]["integratedLufs"].is_null());
}
