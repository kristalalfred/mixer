use gst::prelude::*;
use serde_json::Value;
use std::collections::HashMap;
use std::f32::consts::FRAC_1_SQRT_2;
use std::sync::Once;

const STRIP: f32 = 0.5 * FRAC_1_SQRT_2;

fn init() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        gst::init().unwrap();
        gstmixer::plugin_register_static().unwrap();
    });
}

fn tone(hz: u32, volume: f64, pad: &str) -> String {
    format!(
        "audiotestsrc freq={hz} volume={volume} num-buffers=100 samplesperbuffer=480 \
         ! audio/x-raw,channels=1,rate=48000 ! m.{pad}"
    )
}

fn sink(pad: &str, name: &str) -> String {
    format!("m.{pad} ! queue ! audio/x-raw,rate=48000 ! appsink name={name} sync=false")
}

struct Run {
    pipeline: gst::Pipeline,
    samples: HashMap<String, Vec<f32>>,
}

impl Run {
    fn peak(&self, sink: &str) -> f32 {
        let samples = &self.samples[sink];
        samples[samples.len() / 2..]
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
    }

    fn mixer(&self) -> gst::Element {
        self.pipeline.by_name("m").unwrap()
    }

    fn snapshot(&self) -> Value {
        serde_json::from_str(&self.mixer().property::<String>("snapshot")).unwrap()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.pipeline.set_state(gst::State::Null).unwrap();
    }
}

fn run(description: &str, sinks: &[&str], before: impl FnOnce(&gst::Element)) -> Run {
    init();
    let pipeline = gst::parse::launch(description)
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
    before(&pipeline.by_name("m").unwrap());
    let receivers: Vec<_> = sinks
        .iter()
        .map(|name| {
            let sink = pipeline
                .by_name(name)
                .unwrap()
                .downcast::<gst_app::AppSink>()
                .unwrap();
            let (sender, receiver) = std::sync::mpsc::channel::<Vec<f32>>();
            sink.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        let map = sample.buffer().unwrap().map_readable().unwrap();
                        let floats = map
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|bytes| f32::from_ne_bytes(*bytes))
                            .collect();
                        let _ = sender.send(floats);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
            (name.to_string(), receiver)
        })
        .collect();
    pipeline.set_state(gst::State::Playing).unwrap();
    let bus = pipeline.bus().unwrap();
    for message in bus.iter_timed(gst::ClockTime::from_seconds(10)) {
        match message.view() {
            gst::MessageView::Eos(_) => break,
            gst::MessageView::Error(error) => panic!("{} ({:?})", error.error(), error.debug()),
            _ => {}
        }
    }
    let samples = receivers
        .into_iter()
        .map(|(name, receiver)| (name, receiver.try_iter().flatten().collect()))
        .collect();
    Run { pipeline, samples }
}

fn near(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 0.01
}

#[test]
fn a_tone_plays_through_its_strip_into_program() {
    let run = run(
        &format!(
            "mixerdesk name=m ! audio/x-raw,rate=48000 ! appsink name=program sync=false {}",
            tone(440, 0.5, "sink_0")
        ),
        &["program"],
        |_| {},
    );
    assert!(run.samples["program"].len() >= 2 * 48_000 / 2);
    assert!(near(run.peak("program"), STRIP), "{}", run.peak("program"));
}

#[test]
fn a_launch_line_sets_channel_and_program_properties() {
    let run = run(
        &format!(
            "mixerdesk name=m sink_0::fader=-inf sink_1::pan=-1 fader=-6.0206 \
             ! audio/x-raw,rate=48000 ! appsink name=program sync=false {} {}",
            tone(440, 0.5, "sink_0"),
            tone(660, 0.5, "sink_1")
        ),
        &["program"],
        |_| {},
    );
    let program = &run.samples["program"];
    let right = program[program.len() / 2..]
        .iter()
        .skip(1)
        .step_by(2)
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(near(run.peak("program"), 0.25), "{}", run.peak("program"));
    assert!(right < 1e-6, "{right}");
}

#[test]
fn an_aux_carries_a_pre_fader_send_set_before_playing() {
    let run = run(
        &format!(
            "mixerdesk name=m sink_0::fader=-inf ! queue ! audio/x-raw,rate=48000 \
             ! appsink name=program sync=false {} {}",
            sink("aux_0", "monitor"),
            tone(440, 0.5, "sink_0")
        ),
        &["program", "monitor"],
        |mixer| {
            let refusal = mixer.emit_by_name::<String>(
                "change",
                &[&r#"{"op": "send", "channel": "sink_0", "aux": "aux_0", "db": 0, "tap": "pre"}"#],
            );
            assert_eq!(refusal, "");
        },
    );
    assert!(near(run.peak("monitor"), STRIP), "{}", run.peak("monitor"));
    assert_eq!(run.peak("program"), 0.0);
    assert_eq!(run.samples["monitor"].len(), run.samples["program"].len());
}

#[test]
fn a_mix_minus_leaves_its_own_channel_out() {
    let run = run(
        &format!(
            "mixerdesk name=m ! queue ! audio/x-raw,rate=48000 ! appsink name=program sync=false {} {} {}",
            sink("minus_sink_1", "return"),
            tone(440, 0.5, "sink_0"),
            tone(660, 0.5, "sink_1")
        ),
        &["program", "return"],
        |_| {},
    );
    assert!(near(run.peak("return"), STRIP), "{}", run.peak("return"));
    assert!(run.peak("program") > STRIP + 0.1, "{}", run.peak("program"));
}

#[test]
fn snapshots_and_pad_properties_follow_changes() {
    let run = run(
        &format!(
            "mixerdesk name=m ! audio/x-raw,rate=48000 ! appsink name=program sync=false {}",
            tone(440, 0.5, "sink_0")
        ),
        &["program"],
        |_| {},
    );
    let mixer = run.mixer();
    let refusal = mixer.emit_by_name::<String>(
        "change",
        &[&r#"{"op": "fader", "target": "sink_0", "db": -6}"#],
    );
    assert_eq!(refusal, "");
    let pad = mixer.static_pad("sink_0").unwrap();
    assert_eq!(pad.property::<f64>("fader"), -6.0);
    assert_eq!(
        mixer.emit_by_name::<String>(
            "change",
            &[&r#"{"op": "mute", "target": "ghost", "muted": true}"#]
        ),
        "no output named ghost"
    );
    let snapshot = run.snapshot();
    assert_eq!(snapshot["channels"][0]["name"], "sink_0");
    assert_eq!(snapshot["channels"][0]["settings"]["faderDb"], -6.0);
    assert_eq!(snapshot["outputs"][0]["kind"], "program");
}

#[test]
fn a_scene_on_the_launch_line_waits_for_its_pads_and_pad_properties_win() {
    let scene = serde_json::json!({
        "channels": [
            {"name": "sink_0", "settings": {"faderDb": null},
             "sends": [{"aux": "aux_0", "db": 0, "tap": "pre"}]},
            {"name": "sink_1", "settings": {"faderDb": 0}}
        ],
        "outputs": [{"name": "aux_0", "kind": "aux", "settings": {"faderDb": 0}}]
    })
    .to_string()
    .replace('"', "\\\"");
    let run = run(
        &format!(
            "mixerdesk name=m scene=\"{scene}\" sink_1::fader=-6.0206 ! queue \
             ! audio/x-raw,rate=48000 ! appsink name=program sync=false {} {} {}",
            sink("aux_0", "monitor"),
            tone(440, 0.5, "sink_0"),
            tone(660, 0.5, "sink_1")
        ),
        &["program", "monitor"],
        |_| {},
    );
    assert!(near(run.peak("monitor"), STRIP), "{}", run.peak("monitor"));
    assert!(
        near(run.peak("program"), STRIP / 2.0),
        "{}",
        run.peak("program")
    );
}

#[test]
fn the_scene_reads_back_and_outlives_a_restart() {
    let run = run(
        &format!(
            "mixerdesk name=m ! queue ! audio/x-raw,rate=48000 ! appsink name=program sync=false {} {}",
            sink("aux_0", "monitor"),
            tone(440, 0.5, "sink_0")
        ),
        &["program", "monitor"],
        |mixer| {
            let refusal = mixer.emit_by_name::<String>(
                "change",
                &[&r#"{"op": "send", "channel": "sink_0", "aux": "aux_0", "db": -3, "tap": "post"}"#],
            );
            assert_eq!(refusal, "");
        },
    );
    let mixer = run.mixer();
    let refusal = mixer.emit_by_name::<String>(
        "change",
        &[&r#"{"op": "mute", "target": "aux_0", "muted": true}"#],
    );
    assert_eq!(refusal, "");
    let read = |mixer: &gst::Element| -> Value {
        serde_json::from_str(&mixer.property::<String>("scene")).unwrap()
    };
    let playing = read(&mixer);
    run.pipeline.set_state(gst::State::Null).unwrap();
    let stopped = read(&mixer);
    assert_eq!(playing, stopped);
    assert_eq!(
        stopped["channels"][0]["sends"],
        serde_json::json!([{"aux": "aux_0", "db": -3.0, "tap": "post"}])
    );
    assert_eq!(stopped["outputs"][1]["settings"]["muted"], true);
    let aux = mixer.static_pad("aux_0").unwrap();
    assert!(aux.property::<bool>("mute"));
}
