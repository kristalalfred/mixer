use mixer_engine::{
    ChannelId, ChannelSpec, Control, ControlError, Engine, EngineConfig, Layout, Reader, Tap,
    Writer,
};
use std::f64::consts::TAU;
use std::time::Duration;

const RATE: u32 = 48_000;
const BLOCK: usize = 48;

struct Source {
    writer: Writer,
    hz: f64,
    amplitude: f32,
    phase: f64,
    written: usize,
}

impl Source {
    fn push(&mut self, frames: usize) {
        let channels = self.writer.channels();
        let mut samples = Vec::with_capacity(frames * channels);
        for _ in 0..frames {
            let value = if self.hz == 0.0 {
                self.amplitude
            } else {
                self.amplitude * self.phase.sin() as f32
            };
            self.phase = (self.phase + TAU * self.hz / RATE as f64) % TAU;
            samples.extend(std::iter::repeat_n(value, channels));
        }
        self.writer.push(&samples, frames_to_time(self.written));
        self.written += frames;
    }
}

fn frames_to_time(frames: usize) -> Duration {
    Duration::from_secs_f64(frames as f64 / RATE as f64)
}

struct Captured {
    reader: Reader,
    samples: Vec<f32>,
}

struct Rig {
    engine: Engine,
    control: Control,
    sources: Vec<Source>,
    outputs: Vec<Captured>,
    elapsed: usize,
}

const PROGRAM: usize = 0;

impl Rig {
    fn new(config: EngineConfig) -> Self {
        let (engine, control, program) = mixer_engine::new(config).unwrap();
        let mut rig = Self {
            engine,
            control,
            sources: Vec::new(),
            outputs: Vec::new(),
            elapsed: 0,
        };
        rig.listen(program);
        rig
    }

    fn add(&mut self, layout: Layout, hz: f64, amplitude: f32) -> ChannelId {
        let (id, writer) = self
            .control
            .add_channel(ChannelSpec::new(layout, RATE))
            .unwrap();
        let mut source = Source {
            writer,
            hz,
            amplitude,
            phase: 0.0,
            written: self.elapsed,
        };
        source.push(RATE as usize / 50);
        self.sources.push(source);
        id
    }

    fn listen(&mut self, reader: Reader) -> usize {
        self.outputs.push(Captured {
            reader,
            samples: Vec::new(),
        });
        self.outputs.len() - 1
    }

    fn run(&mut self, blocks: usize) {
        let mut block = [0.0; BLOCK * 2];
        for _ in 0..blocks {
            for source in &mut self.sources {
                source.push(BLOCK);
            }
            self.engine.process(frames_to_time(self.elapsed));
            self.elapsed += BLOCK;
            for output in &mut self.outputs {
                let frames = output.reader.read(&mut block);
                output.samples.extend_from_slice(&block[..frames * 2]);
            }
        }
    }

    fn take(&mut self, output: usize) -> Vec<f32> {
        std::mem::take(&mut self.outputs[output].samples)
    }

    fn run_program(&mut self, blocks: usize) -> Vec<f32> {
        self.run(blocks);
        self.take(PROGRAM)
    }

    fn settle(&mut self) {
        self.run(200);
        for output in &mut self.outputs {
            output.samples.clear();
        }
    }
}

fn left(interleaved: &[f32]) -> Vec<f32> {
    interleaved.iter().step_by(2).copied().collect()
}

fn tone_amplitude(samples: &[f32], hz: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (n, sample) in samples.iter().enumerate() {
        let angle = TAU * hz * n as f64 / RATE as f64;
        re += *sample as f64 * angle.cos();
        im += *sample as f64 * angle.sin();
    }
    2.0 * (re * re + im * im).sqrt() / samples.len() as f64
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn centred_mono_channel_reaches_program_at_minus_3_db() {
    let mut rig = Rig::new(EngineConfig::default());
    rig.add(Layout::Mono, 0.0, 0.5);
    rig.settle();
    let program = rig.run_program(100);
    for sample in program {
        assert!((sample - 0.353_553).abs() < 1e-3, "{sample}");
    }
}

#[test]
fn mix_minus_removes_the_guest_and_keeps_everyone_else() {
    let mut rig = Rig::new(EngineConfig::default());
    rig.add(Layout::Mono, 440.0, 0.5);
    let guest = rig.add(Layout::Mono, 1000.0, 0.5);
    let (_, reader) = rig.control.add_mix_minus(guest).unwrap();
    let minus = rig.listen(reader);
    rig.settle();

    rig.run(1000);
    let program = left(&rig.take(PROGRAM));
    let guest_return = left(&rig.take(minus));

    assert!((tone_amplitude(&program, 1000.0) - 0.3536).abs() < 0.01);
    assert!(tone_amplitude(&guest_return, 1000.0) < 1e-5);
    let host_in_program = tone_amplitude(&program, 440.0);
    assert!((tone_amplitude(&guest_return, 440.0) - host_in_program).abs() < 1e-5);
}

#[test]
fn aux_sends_tap_before_or_after_the_fader() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Stereo, 0.0, 0.5);
    let (pre_bus, reader) = rig.control.add_aux().unwrap();
    let pre = rig.listen(reader);
    let (post_bus, reader) = rig.control.add_aux().unwrap();
    let post = rig.listen(reader);
    rig.control
        .set_send(channel, pre_bus, 0.0, Tap::PreFader)
        .unwrap();
    rig.control
        .set_send(channel, post_bus, 0.0, Tap::PostFader)
        .unwrap();
    rig.control.set_fader(channel, f32::NEG_INFINITY).unwrap();
    rig.settle();

    rig.run(100);
    assert!(
        rig.take(pre)
            .iter()
            .all(|sample| (sample - 0.5).abs() < 1e-3)
    );
    assert!(rig.take(post).iter().all(|sample| *sample == 0.0));
}

#[test]
fn fader_and_mute_changes_are_ramped() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.settle();

    rig.control.set_fader(channel, f32::NEG_INFINITY).unwrap();
    let faded = left(&rig.run_program(50));
    rig.control.set_fader(channel, 0.0).unwrap();
    rig.control.set_mute(channel, true).unwrap();
    let muted = left(&rig.run_program(50));

    let ramp_step = 0.3536 / 480.0;
    assert!(largest_step(&faded) < ramp_step * 1.1);
    assert!(largest_step(&muted) < ramp_step * 1.1);
    assert_eq!(*faded.last().unwrap(), 0.0);
    assert_eq!(*muted.last().unwrap(), 0.0);
}

#[test]
fn removed_channels_fade_out_before_their_slot_is_reused() {
    let mut rig = Rig::new(EngineConfig {
        max_channels: 1,
        ..EngineConfig::default()
    });
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.settle();

    rig.control.remove_channel(channel).unwrap();
    assert!(matches!(
        rig.control
            .add_channel(ChannelSpec::new(Layout::Mono, RATE)),
        Err(ControlError::NoFreeSlot)
    ));
    let fading = left(&rig.run_program(20));
    assert!(largest_step(&fading) < 0.3536 / 480.0 * 1.1);
    assert_eq!(*fading.last().unwrap(), 0.0);

    assert!(matches!(
        rig.control.channel_meter(channel),
        Err(ControlError::UnknownChannel(_))
    ));
    rig.sources.clear();
    rig.add(Layout::Stereo, 0.0, 0.5);
}

#[test]
fn meters_report_peak_and_loudness() {
    let mut rig = Rig::new(EngineConfig::default());
    let amplitude = 10f32.powf(-23.0 / 20.0);
    let channel = rig.add(Layout::Stereo, 1000.0, amplitude);
    rig.run_program(1500);

    let meter = rig.control.channel_meter(channel).unwrap();
    assert!(meter.input.running);
    assert_eq!(meter.input.underruns, 0);
    assert!((meter.peak_dbfs[0] + 23.0).abs() < 0.1, "{meter:?}");

    let program = rig.control.program_meter();
    assert!((program.peak_dbfs[1] + 23.0).abs() < 0.1, "{program:?}");
    assert!(
        (program.loudness.momentary_lufs + 23.0).abs() < 0.2,
        "{program:?}"
    );
    assert!(
        (program.loudness.true_peak_dbtp + 23.0).abs() < 0.2,
        "{program:?}"
    );
}

#[test]
fn sends_only_reach_aux_buses() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    let (minus, _reader) = rig.control.add_mix_minus(channel).unwrap();
    assert!(matches!(
        rig.control.set_send(channel, minus, 0.0, Tap::PreFader),
        Err(ControlError::NotAnAux(_))
    ));
}
