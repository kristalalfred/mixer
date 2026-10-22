use mixer_engine::{
    ChannelId, ChannelSpec, Control, ControlError, Engine, EngineConfig, Insert, InsertId,
    InsertSpec, Layout, Reader, Tap, Writer,
};
use std::f32::consts::FRAC_1_SQRT_2;
use std::f64::consts::TAU;
use std::sync::{Arc, Mutex};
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

    fn insert<I: Insert + 'static>(
        &mut self,
        channel: ChannelId,
        build: impl FnOnce(&InsertSpec) -> I,
    ) -> InsertId {
        self.control
            .add_insert(channel, |spec| Ok::<_, ControlError>(build(spec)))
            .unwrap()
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

struct Affine {
    scale: f32,
    offset: f32,
}

impl Affine {
    fn scale(scale: f32) -> Self {
        Self { scale, offset: 0.0 }
    }

    fn offset(offset: f32) -> Self {
        Self { scale: 1.0, offset }
    }
}

impl Insert for Affine {
    fn process(&mut self, audio: &mut [f32]) {
        for sample in audio {
            *sample = *sample * self.scale + self.offset;
        }
    }
}

struct Delay {
    line: Vec<f32>,
    position: usize,
    frames: u32,
}

impl Delay {
    fn new(frames: u32, spec: &InsertSpec) -> Self {
        Self {
            line: vec![0.0; frames as usize * spec.layout.channels()],
            position: 0,
            frames,
        }
    }
}

impl Insert for Delay {
    fn process(&mut self, audio: &mut [f32]) {
        for sample in audio {
            std::mem::swap(sample, &mut self.line[self.position]);
            self.position = (self.position + 1) % self.line.len();
        }
    }

    fn latency(&self) -> u32 {
        self.frames
    }
}

struct Probe {
    seen: Arc<Mutex<Vec<f32>>>,
}

impl Insert for Probe {
    fn process(&mut self, audio: &mut [f32]) {
        let mut seen = self.seen.lock().unwrap();
        seen.clear();
        seen.extend_from_slice(audio);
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

const CENTRED: f32 = FRAC_1_SQRT_2;

fn assert_near(actual: &[f32], expected: f32) {
    for sample in actual {
        assert!((sample - expected).abs() < 1e-3, "{sample} != {expected}");
    }
}

#[test]
fn an_insert_processes_the_channel_on_its_way_to_program() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.insert(channel, |_| Affine::scale(-1.0));
    rig.settle();
    assert_near(&rig.run_program(100), -0.5 * CENTRED);
}

#[test]
fn inserts_run_in_the_order_they_were_added() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.insert(channel, |_| Affine::scale(2.0));
    rig.insert(channel, |_| Affine::offset(0.1));
    rig.settle();
    assert_near(&rig.run_program(100), (0.5 * 2.0 + 0.1) * CENTRED);
}

#[test]
fn inserts_see_trim_but_not_the_fader() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let probe = Probe { seen: seen.clone() };
    rig.insert(channel, |_| probe);
    rig.control
        .set_trim(channel, 20.0 * 0.5f32.log10())
        .unwrap();
    rig.control.set_fader(channel, -20.0).unwrap();
    rig.settle();

    let program = rig.run_program(10);
    assert_near(&seen.lock().unwrap(), 0.25);
    assert_near(&program, 0.25 * CENTRED * 0.1);
}

#[test]
fn adding_and_removing_an_insert_is_ramped() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.settle();

    let flip = rig.insert(channel, |_| Affine::scale(-1.0));
    let adding = left(&rig.run_program(50));
    rig.control.remove_insert(flip).unwrap();
    let removing = left(&rig.run_program(50));

    let level = 0.5 * CENTRED;
    let ramp_step = 2.0 * level / 480.0;
    assert!(largest_step(&adding) < ramp_step * 1.1);
    assert!(largest_step(&removing) < ramp_step * 1.1);
    assert_near(&adding[adding.len() - 480..], -level);
    assert_near(&removing[removing.len() - 480..], level);
}

#[test]
fn removing_an_insert_while_it_fades_in_turns_back_smoothly() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.settle();

    let flip = rig.insert(channel, |_| Affine::scale(-1.0));
    rig.run(4);
    rig.control.remove_insert(flip).unwrap();
    let program = left(&rig.run_program(50));

    let level = 0.5 * CENTRED;
    assert!(largest_step(&program) < 2.0 * level / 480.0 * 1.1);
    assert_near(&program[program.len() - 480..], level);
}

#[test]
fn channel_latency_sums_the_live_inserts() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Stereo, 0.0, 0.5);
    rig.insert(channel, |spec| Delay::new(960, spec));
    let short = rig.insert(channel, |spec| Delay::new(100, spec));
    rig.insert(channel, |_| Affine::scale(1.0));
    assert_eq!(rig.control.channel_latency(channel).unwrap(), 1060);

    rig.control.remove_insert(short).unwrap();
    assert_eq!(rig.control.channel_latency(channel).unwrap(), 960);
    assert!(matches!(
        rig.control.remove_insert(short),
        Err(ControlError::UnknownInsert(id)) if id == short
    ));

    rig.control.remove_channel(channel).unwrap();
    assert!(matches!(
        rig.control.channel_latency(channel),
        Err(ControlError::UnknownChannel(_))
    ));
}

struct ClaimsLatency(u32);

impl Insert for ClaimsLatency {
    fn process(&mut self, _audio: &mut [f32]) {}

    fn latency(&self) -> u32 {
        self.0
    }
}

#[test]
fn channel_latency_saturates_instead_of_overflowing() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.insert(channel, |_| ClaimsLatency(u32::MAX - 10));
    rig.insert(channel, |_| ClaimsLatency(100));
    assert_eq!(rig.control.channel_latency(channel).unwrap(), u32::MAX);
}

#[test]
fn mix_minus_cancels_a_guest_with_an_insert() {
    let mut rig = Rig::new(EngineConfig::default());
    rig.add(Layout::Mono, 440.0, 0.5);
    let guest = rig.add(Layout::Mono, 1000.0, 0.5);
    rig.insert(guest, |_| Affine::scale(0.5));
    let (_, reader) = rig.control.add_mix_minus(guest).unwrap();
    let minus = rig.listen(reader);
    rig.settle();

    rig.run(1000);
    let program = left(&rig.take(PROGRAM));
    let guest_return = left(&rig.take(minus));

    assert!((tone_amplitude(&program, 1000.0) - 0.25 * CENTRED as f64).abs() < 0.01);
    assert!(tone_amplitude(&guest_return, 1000.0) < 1e-5);
    let host_in_program = tone_amplitude(&program, 440.0);
    assert!((tone_amplitude(&guest_return, 440.0) - host_in_program).abs() < 1e-5);
}

#[test]
fn aux_sends_carry_the_insert_output() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Stereo, 0.0, 0.5);
    rig.insert(channel, |_| Affine::scale(-1.0));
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
    rig.control
        .set_fader(channel, 20.0 * 0.5f32.log10())
        .unwrap();
    rig.settle();

    rig.run(100);
    assert_near(&rig.take(pre), -0.5);
    assert_near(&rig.take(post), -0.25);
}

#[test]
fn the_channel_meter_reads_after_the_inserts() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Stereo, 0.0, 0.25);
    rig.insert(channel, |_| Affine::scale(2.0));
    rig.settle();

    let meter = rig.control.channel_meter(channel).unwrap();
    let expected = 20.0 * 0.5f32.log10();
    assert!((meter.peak_dbfs[0] - expected).abs() < 0.01, "{meter:?}");
    assert!((meter.peak_dbfs[1] - expected).abs() < 0.01, "{meter:?}");
}

#[test]
fn build_receives_the_channel_layout_rate_and_block_size() {
    let config = EngineConfig {
        sample_rate: 44_100,
        block_size: 64,
        ..EngineConfig::default()
    };
    let (mut engine, mut control, _program) = mixer_engine::new(config.clone()).unwrap();
    for layout in [Layout::Mono, Layout::Stereo] {
        let (channel, _writer) = control
            .add_channel(ChannelSpec::new(layout, 48_000))
            .unwrap();
        let mut built = None;
        let seen = Arc::new(Mutex::new(Vec::new()));
        control
            .add_insert(channel, |spec| {
                built = Some(*spec);
                Ok::<_, ControlError>(Probe { seen: seen.clone() })
            })
            .unwrap();
        engine.process(Duration::ZERO);

        assert_eq!(
            built,
            Some(InsertSpec {
                sample_rate: config.sample_rate,
                block_size: config.block_size,
                layout,
            })
        );
        assert_eq!(
            seen.lock().unwrap().len(),
            config.block_size * layout.channels()
        );
    }
}

#[test]
fn a_latent_insert_never_dips_a_constant_signal() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.settle();
    let floor = rig.run_program(20).into_iter().fold(f32::MAX, f32::min);

    let delay = rig.insert(channel, |spec| Delay::new(960, spec));
    let adding = rig.run_program(60);
    rig.control.remove_insert(delay).unwrap();
    let removing = rig.run_program(30);

    for sample in adding.iter().chain(&removing) {
        assert!(*sample >= floor - 1e-6, "{sample} dipped below {floor}");
    }
}

struct Silent {
    latency: u32,
}

impl Insert for Silent {
    fn process(&mut self, audio: &mut [f32]) {
        audio.fill(0.0);
    }

    fn latency(&self) -> u32 {
        self.latency
    }
}

#[test]
fn a_silent_insert_keeps_the_dry_signal_while_it_warms_up_and_then_fades_it_out() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.settle();
    let dry = 0.5 * CENTRED;

    rig.insert(channel, |_| Silent { latency: 960 });
    let program = left(&rig.run_program(60));
    let (warming, rest) = program.split_at(960);
    let (fading, settled) = rest.split_at(480);

    assert!(warming.iter().all(|sample| (sample - dry).abs() < 1e-6));
    assert!(fading[0] > 0.99 * dry);
    assert!(fading.windows(2).all(|pair| pair[1] <= pair[0] + 1e-7));
    assert!(fading[479].abs() < 1e-6);
    assert!(settled.iter().all(|sample| sample.abs() < 1e-7));
}

#[test]
fn a_latent_insert_crossfades_a_tone_without_steps() {
    let mut rig = Rig::new(EngineConfig::default());
    let hz = 25.0;
    let channel = rig.add(Layout::Mono, hz, 0.5);
    rig.settle();
    let period = (RATE as f64 / hz) as usize;
    let dry = left(&rig.run_program(period / BLOCK));

    let delay = rig.insert(channel, |spec| Delay::new(period as u32 / 2, spec));
    let adding = left(&rig.run_program(2 * period / BLOCK));
    rig.control.remove_insert(delay).unwrap();
    let removing = left(&rig.run_program(period / BLOCK));

    for (wet, dry) in adding[period..].iter().zip(&dry) {
        assert!((wet + dry).abs() < 1e-3, "half a period late is inverted");
    }
    let amplitude = 0.5 * CENTRED;
    let tone_step = amplitude * (TAU * hz / RATE as f64) as f32;
    let crossfade_step = 2.0 * amplitude / 480.0;
    let everything: Vec<f32> = [dry, adding, removing].concat();
    assert!(largest_step(&everything) < (tone_step + crossfade_step) * 1.05);
}

#[test]
fn removing_a_middle_insert_keeps_the_others_in_order() {
    let mut rig = Rig::new(EngineConfig::default());
    let channel = rig.add(Layout::Mono, 0.0, 0.5);
    rig.insert(channel, |_| Affine::scale(2.0));
    let middle = rig.insert(channel, |_| Affine::scale(-1.0));
    rig.insert(channel, |_| Affine::offset(0.3));
    rig.insert(channel, |_| Affine::scale(0.5));
    rig.settle();
    assert_near(&rig.run_program(10), (-0.5 * 2.0 + 0.3) * 0.5 * CENTRED);

    rig.control.remove_insert(middle).unwrap();
    rig.settle();
    assert_near(&rig.run_program(10), (0.5 * 2.0 + 0.3) * 0.5 * CENTRED);
}
