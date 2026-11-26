use mixer_desk::{
    BoxError, ChannelSpec, Desk, DeskError, Engine, EngineConfig, Insert, InsertControl, Layout,
    Scene, Tap,
};
use serde_json::json;

struct Silent;

impl Insert for Silent {
    fn process(&mut self, _audio: &mut [f32]) {}
}

struct Knob;

impl InsertControl for Knob {
    fn label(&self) -> &str {
        "knob"
    }

    fn set(&mut self, param: &str, _value: &str) -> Result<(), BoxError> {
        match param {
            "drive" | "tone" => Ok(()),
            _ => Err(format!("knob has no parameter {param}").into()),
        }
    }
}

fn desk() -> (Desk, Engine) {
    let (engine, control, _program) = mixer_engine::new(EngineConfig::default()).unwrap();
    let mut desk = Desk::new(control);
    desk.add_channel("host", ChannelSpec::new(Layout::Mono, 48_000))
        .unwrap();
    desk.add_channel("guest", ChannelSpec::new(Layout::Stereo, 48_000))
        .unwrap();
    desk.add_aux("monitor").unwrap();
    desk.add_aux("stream").unwrap();
    desk.add_mix_minus("guest", "minus-guest").unwrap();
    desk.add_insert("host", "fx", |_| Ok::<_, BoxError>((Knob, Silent)))
        .unwrap();
    (desk, engine)
}

fn shape(desk: &mut Desk) {
    desk.trim("host", 4.0).unwrap();
    desk.fader("host", f32::NEG_INFINITY).unwrap();
    desk.pan("guest", -0.25).unwrap();
    desk.program("guest", false).unwrap();
    desk.mute("guest", true).unwrap();
    desk.send("host", "monitor", -6.0, Tap::PreFader).unwrap();
    desk.fader("monitor", -3.0).unwrap();
    desk.mute("minus-guest", true).unwrap();
    desk.fader("program", -1.0).unwrap();
    desk.set_param("fx", "drive", "0.7").unwrap();
}

#[test]
fn a_saved_scene_brings_every_setting_back() {
    let (mut desk, _engine) = desk();
    shape(&mut desk);
    let saved = serde_json::to_string(&desk.scene()).unwrap();

    desk.trim("host", 0.0).unwrap();
    desk.fader("host", 0.0).unwrap();
    desk.pan("guest", 1.0).unwrap();
    desk.program("guest", true).unwrap();
    desk.mute("guest", false).unwrap();
    desk.send("host", "monitor", 0.0, Tap::PostFader).unwrap();
    desk.fader("monitor", 0.0).unwrap();
    desk.mute("minus-guest", false).unwrap();
    desk.fader("program", 0.0).unwrap();
    desk.set_param("fx", "drive", "0.1").unwrap();

    let scene: Scene = serde_json::from_str(&saved).unwrap();
    assert!(desk.recall(&scene).is_empty());
    assert_eq!(desk.scene(), scene);
    assert_eq!(
        desk.channel_settings("host").unwrap().fader_db,
        f32::NEG_INFINITY
    );
}

#[test]
fn a_recalled_channel_turns_off_sends_the_scene_does_not_list() {
    let (mut desk, _engine) = desk();
    let scene = desk.scene();
    desk.send("guest", "stream", -2.0, Tap::PreFader).unwrap();

    assert!(desk.recall(&scene).is_empty());
    let guest = &desk.scene().channels[1];
    assert_eq!(guest.sends.len(), 1);
    assert_eq!(guest.sends[0].db, f32::NEG_INFINITY);
    assert_eq!(guest.sends[0].tap, Tap::PreFader);
}

#[test]
fn what_the_desk_lacks_is_reported_once_and_the_rest_still_lands() {
    let (mut desk, _engine) = desk();
    let scene: Scene = serde_json::from_value(json!({
        "channels": [
            {"name": "host", "settings": {"faderDb": -8},
             "sends": [{"aux": "gone", "db": 0, "tap": "post"}],
             "inserts": [{"name": "fx", "params": [{"param": "colour", "value": "1"}]}]},
            {"name": "caller", "sends": [{"aux": "gone", "db": 0, "tap": "post"}]},
            {"name": "guest", "sends": [{"aux": "gone", "db": -1, "tap": "pre"}]}
        ],
        "outputs": [
            {"name": "gone", "kind": "aux"},
            {"name": "stream", "kind": "aux", "settings": {"faderDb": null}}
        ]
    }))
    .unwrap();

    let problems: Vec<String> = desk
        .recall(&scene)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        problems,
        [
            "no output named gone",
            "knob has no parameter colour",
            "no channel named caller",
        ]
    );
    let host = desk.channel_settings("host").unwrap();
    assert_eq!(
        (host.fader_db, host.trim_db, host.program),
        (-8.0, 0.0, true)
    );
    assert_eq!(
        desk.output_settings("stream").unwrap().fader_db,
        f32::NEG_INFINITY
    );
}

#[test]
fn a_scene_names_its_insert_and_the_parameters_set_through_the_desk() {
    let (mut desk, _engine) = desk();
    desk.set_param("fx", "drive", "0.2").unwrap();
    desk.set_param("fx", "tone", "dark").unwrap();
    desk.set_param("fx", "drive", "0.9").unwrap();
    assert!(matches!(
        desk.set_param("fx", "colour", "red"),
        Err(DeskError::Insert(_))
    ));

    let scene = serde_json::to_value(desk.scene()).unwrap();
    assert_eq!(
        scene["channels"][0]["inserts"],
        json!([{"name": "fx", "params": [
            {"param": "drive", "value": "0.9"},
            {"param": "tone", "value": "dark"}
        ]}])
    );
    assert_eq!(
        scene["outputs"][3],
        json!({"name": "minus-guest", "kind": "mixMinus", "channel": "guest",
               "settings": {"faderDb": 0.0, "muted": false}})
    );
}

#[test]
fn a_change_edits_a_scene_the_way_it_would_edit_the_desk() {
    let (mut desk, _engine) = desk();
    let mut scene = desk.scene();
    let changes: Vec<mixer_desk::Change> = serde_json::from_value(json!([
        {"op": "fader", "target": "host", "db": null},
        {"op": "fader", "target": "monitor", "db": -3},
        {"op": "mute", "target": "minus-guest", "muted": true},
        {"op": "pan", "channel": "guest", "pan": -4},
        {"op": "trim", "channel": "guest", "db": 2},
        {"op": "program", "channel": "guest", "assigned": false},
        {"op": "send", "channel": "host", "aux": "monitor", "db": -6, "tap": "pre"},
        {"op": "param", "insert": "fx", "param": "drive", "value": "0.5"}
    ]))
    .unwrap();
    for change in &changes {
        scene.apply(change).unwrap();
        desk.apply(change).unwrap();
    }
    assert_eq!(scene, desk.scene());

    let refused: Vec<String> = serde_json::from_value::<Vec<mixer_desk::Change>>(json!([
        {"op": "fader", "target": "ghost", "db": 0},
        {"op": "send", "channel": "host", "aux": "minus-guest", "db": 0, "tap": "post"},
        {"op": "param", "insert": "nothing", "param": "drive", "value": "1"}
    ]))
    .unwrap()
    .iter()
    .map(|change| scene.apply(change).unwrap_err().to_string())
    .collect();
    assert_eq!(
        refused,
        [
            "no output named ghost",
            "minus-guest is not an aux",
            "no insert named nothing"
        ]
    );
}
