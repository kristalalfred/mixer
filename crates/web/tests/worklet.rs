use mixer_web::{QUANTUM, Worklet};
use serde_json::{Value, json};
use std::f32::consts::{FRAC_1_SQRT_2, TAU};

const RATE: u32 = 48_000;

struct Rig {
    worklet: Worklet,
    phase: Vec<f32>,
}

impl Rig {
    fn new() -> Self {
        Self {
            worklet: Worklet::new(RATE, 4, 4).unwrap(),
            phase: vec![0.0; 4],
        }
    }

    fn ask(&mut self, request: Value) -> Value {
        serde_json::from_str(&self.worklet.answer(request.to_string().as_bytes())).unwrap()
    }

    fn ok(&mut self, request: Value) -> Value {
        let answer = self.ask(request);
        assert!(answer.get("error").is_none(), "{answer}");
        answer["ok"].clone()
    }

    fn tone(&mut self, input: usize, hz: f32, amplitude: f32) {
        let step = TAU * hz / RATE as f32;
        let mut phase = self.phase[input];
        let audio = self.worklet.input(input).unwrap();
        for frame in 0..QUANTUM {
            let sample = amplitude * phase.sin();
            audio[frame] = sample;
            audio[QUANTUM + frame] = sample;
            phase = (phase + step) % TAU;
        }
        self.phase[input] = phase;
    }

    fn run(&mut self, seconds: f32, tones: &[(usize, f32, f32)]) -> Vec<f32> {
        let blocks = (seconds * RATE as f32 / QUANTUM as f32) as usize;
        let mut peaks = vec![0.0f32; 4];
        for block in 0..blocks {
            for &(input, hz, amplitude) in tones {
                self.tone(input, hz, amplitude);
            }
            self.worklet.process();
            if block >= blocks / 2 {
                for (index, peak) in peaks.iter_mut().enumerate() {
                    let audio = self.worklet.output(index).unwrap();
                    *peak = audio
                        .iter()
                        .fold(*peak, |peak, sample| peak.max(sample.abs()));
                }
            }
        }
        peaks
    }
}

fn near(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 0.01
}

#[test]
fn a_tone_on_an_input_reaches_program_through_its_strip() {
    let mut rig = Rig::new();
    assert_eq!(
        rig.ok(json!({"op": "addChannel", "name": "host", "layout": "mono"})),
        json!({"input": 0})
    );
    let peaks = rig.run(0.5, &[(0, 440.0, 0.5)]);
    assert!(near(peaks[0], 0.5 * FRAC_1_SQRT_2), "{peaks:?}");

    rig.ok(json!({"op": "fader", "target": "host", "db": null}));
    let peaks = rig.run(0.2, &[(0, 440.0, 0.5)]);
    assert_eq!(peaks[0], 0.0);
}

#[test]
fn aux_and_mix_minus_play_on_their_own_outputs() {
    let mut rig = Rig::new();
    rig.ok(json!({"op": "addChannel", "name": "host", "layout": "stereo"}));
    rig.ok(json!({"op": "addChannel", "name": "guest", "layout": "stereo"}));
    assert_eq!(
        rig.ok(json!({"op": "addAux", "name": "monitor"})),
        json!({"output": 1})
    );
    assert_eq!(
        rig.ok(json!({"op": "addMixMinus", "channel": "guest", "name": "return"})),
        json!({"output": 2})
    );
    rig.ok(json!({"op": "send", "channel": "guest", "aux": "monitor", "db": 0, "tap": "pre"}));
    rig.ok(json!({"op": "fader", "target": "host", "db": -6.0206}));

    let peaks = rig.run(0.5, &[(0, 440.0, 0.5), (1, 660.0, 0.5)]);
    assert!(
        near(peaks[1], 0.5),
        "monitor hears only the guest: {peaks:?}"
    );
    assert!(
        near(peaks[2], 0.25),
        "the guest's return leaves the guest out: {peaks:?}"
    );
    assert_eq!(peaks[3], 0.0);
}

#[test]
fn removing_a_channel_frees_its_input_and_its_return() {
    let mut rig = Rig::new();
    rig.ok(json!({"op": "addChannel", "name": "guest", "layout": "mono"}));
    rig.ok(json!({"op": "addMixMinus", "channel": "guest", "name": "return"}));
    assert_eq!(
        rig.ok(json!({"op": "remove", "name": "guest"})),
        json!({"removed": ["return"]})
    );
    rig.run(0.1, &[]);
    assert_eq!(
        rig.ok(json!({"op": "addChannel", "name": "next", "layout": "mono"})),
        json!({"input": 0})
    );
    assert_eq!(
        rig.ok(json!({"op": "addAux", "name": "monitor"})),
        json!({"output": 1})
    );
}

#[test]
fn refusals_come_back_as_errors() {
    let mut rig = Rig::new();
    assert_eq!(
        rig.ask(json!({"op": "fader", "target": "ghost", "db": 0})),
        json!({"error": "no output named ghost"})
    );
    assert!(rig.ask(json!({"op": "dance"}))["error"].is_string());
    for name in ["a", "b", "c", "d"] {
        rig.ok(json!({"op": "addChannel", "name": name, "layout": "mono"}));
    }
    assert_eq!(
        rig.ask(json!({"op": "addChannel", "name": "e", "layout": "mono"})),
        json!({"error": "every input of the mixer node is in use"})
    );
}

#[test]
fn a_snapshot_describes_the_desk() {
    let mut rig = Rig::new();
    rig.ok(json!({"op": "addChannel", "name": "host", "layout": "mono"}));
    rig.ok(json!({"op": "mute", "target": "host", "muted": true}));
    let snapshot = rig.ok(json!({"op": "snapshot"}))["snapshot"].clone();
    assert_eq!(snapshot["channels"][0]["name"], "host");
    assert_eq!(snapshot["channels"][0]["settings"]["muted"], true);
    assert_eq!(snapshot["outputs"][0]["kind"], "program");
}

#[test]
fn a_scene_travels_out_and_back_in_as_json() {
    let mut rig = Rig::new();
    rig.ok(json!({"op": "addChannel", "name": "tone", "layout": "mono"}));
    rig.ok(json!({"op": "addAux", "name": "monitor"}));
    rig.ok(json!({"op": "fader", "target": "tone", "db": null}));
    rig.ok(json!({"op": "send", "channel": "tone", "aux": "monitor", "db": -6, "tap": "pre"}));
    let scene = rig.ok(json!({"op": "scene"}))["scene"].clone();

    rig.ok(json!({"op": "fader", "target": "tone", "db": 0}));
    rig.ok(json!({"op": "remove", "name": "monitor"}));
    let skipped = rig.ok(json!({"op": "recall", "scene": scene}));
    assert_eq!(skipped, json!({"skipped": ["no output named monitor"]}));
    let restored = rig.ok(json!({"op": "scene"}));
    assert_eq!(
        restored["scene"]["channels"][0]["settings"]["faderDb"],
        Value::Null
    );
}
