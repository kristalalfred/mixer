use mixer_bridge::{RetimeSpec, Retimer, Writer, bridge};
use std::f64::consts::TAU;
use std::time::Duration;

const ENGINE_RATE: u32 = 48_000;
const BLOCK: usize = 48;

struct Source {
    writer: Writer,
    rate: f64,
    nominal_rate: f64,
    hz: f64,
    phase: f64,
    now: f64,
    owed_frames: f64,
    packet_frames: usize,
    pending: Vec<f32>,
}

impl Source {
    fn new(writer: Writer, drift_ppm: f64, packet: Duration) -> Self {
        let rate = writer.rate() as f64;
        Self {
            writer,
            rate: rate * (1.0 + drift_ppm * 1e-6),
            nominal_rate: rate,
            hz: 1000.0,
            phase: 0.0,
            now: 0.0,
            owed_frames: 0.0,
            packet_frames: (packet.as_secs_f64() * rate) as usize,
            pending: Vec::new(),
        }
    }

    fn advance(&mut self, seconds: f64) {
        self.now += seconds;
        self.owed_frames += self.rate * seconds;
        while self.owed_frames >= 1.0 {
            self.owed_frames -= 1.0;
            self.pending.push((0.5 * self.phase.sin()) as f32);
            self.phase = (self.phase + TAU * self.hz / self.nominal_rate) % TAU;
        }
        let started = self.now - self.packet_frames as f64 / self.rate;
        while self.pending.len() >= self.packet_frames {
            let packet: Vec<f32> = self.pending.drain(..self.packet_frames).collect();
            self.writer.push(&packet, at(started));
        }
    }

    fn wait(&mut self, seconds: f64) {
        self.now += seconds;
    }
}

#[derive(Default)]
struct Clock {
    blocks: usize,
}

impl Clock {
    fn tick(&mut self) -> Duration {
        self.blocks += 1;
        at((self.blocks - 1) as f64 * block_seconds())
    }
}

fn at(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds.max(0.0))
}

fn mono_input(source_rate: u32, latency_ms: u64) -> (Writer, Retimer) {
    bridge(
        1,
        source_rate,
        &RetimeSpec {
            read_rate: ENGINE_RATE,
            block_size: BLOCK,
            latency: Duration::from_millis(latency_ms),
        },
    )
    .unwrap()
}

fn block_seconds() -> f64 {
    BLOCK as f64 / ENGINE_RATE as f64
}

#[test]
fn converts_a_44k1_source_to_the_engine_rate() {
    let (writer, mut stage) = mono_input(44_100, 20);
    let mut source = Source::new(writer, 0.0, Duration::from_millis(10));
    let mut clock = Clock::default();
    let mut out = vec![0.0; BLOCK];
    let mut output = Vec::new();
    for _ in 0..2_000 {
        source.advance(block_seconds());
        stage.read(&mut out, clock.tick());
        output.extend_from_slice(&out);
    }
    let last_second = &output[output.len() - ENGINE_RATE as usize..];
    let rising_crossings = last_second
        .windows(2)
        .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
        .count();
    assert!(
        (999..=1001).contains(&rising_crossings),
        "{rising_crossings}"
    );
    assert_eq!(stage.status().underruns, 0);
}

#[test]
fn holds_its_latency_against_a_fast_bursty_source() {
    let (writer, mut stage) = mono_input(ENGINE_RATE, 40);
    let mut source = Source::new(writer, 150.0, Duration::from_millis(20));
    let mut clock = Clock::default();
    let mut out = vec![0.0; BLOCK];
    let blocks = (150.0 / block_seconds()) as usize;
    let mut buffered = Vec::new();
    let mut corrections = Vec::new();
    for block in 0..blocks {
        source.advance(block_seconds());
        stage.read(&mut out, clock.tick());
        if block as f64 * block_seconds() > 90.0 {
            let status = stage.status();
            buffered.push(status.buffered_ms);
            corrections.push(status.correction_ppm);
        }
    }
    let status = stage.status();
    assert!(status.running);
    assert_eq!((status.underruns, status.resyncs), (0, 0));
    let correction = corrections.iter().sum::<f32>() / corrections.len() as f32;
    assert!(
        (correction - 150.0).abs() < 2.0,
        "average correction {correction} ppm"
    );
    let average = buffered.iter().sum::<f32>() / buffered.len() as f32;
    assert!(
        (average - 40.0).abs() < 12.0,
        "average buffered {average} ms"
    );
}

#[test]
fn fades_out_when_the_source_stops_and_restarts_when_it_returns() {
    let (writer, mut stage) = mono_input(ENGINE_RATE, 20);
    let mut source = Source::new(writer, 0.0, Duration::from_millis(1));
    let mut clock = Clock::default();
    let mut out = vec![0.0; BLOCK];
    for _ in 0..500 {
        source.advance(block_seconds());
        stage.read(&mut out, clock.tick());
    }
    assert!(stage.status().running);

    for _ in 0..100 {
        source.wait(block_seconds());
        stage.read(&mut out, clock.tick());
    }
    let status = stage.status();
    assert!(!status.running);
    assert_eq!(status.underruns, 1);
    assert!(out.iter().all(|sample| *sample == 0.0));

    for _ in 0..500 {
        source.advance(block_seconds());
        stage.read(&mut out, clock.tick());
    }
    assert!(stage.status().running);
    assert!(out.iter().any(|sample| *sample != 0.0));
}

#[test]
fn drops_back_to_its_latency_after_a_burst() {
    let (writer, mut stage) = mono_input(ENGINE_RATE, 20);
    let mut source = Source::new(writer, 0.0, Duration::from_millis(1));
    let mut clock = Clock::default();
    let mut out = vec![0.0; BLOCK];
    for _ in 0..500 {
        source.advance(block_seconds());
        stage.read(&mut out, clock.tick());
    }
    source.advance(0.3);
    for _ in 0..10 {
        source.advance(block_seconds());
        stage.read(&mut out, clock.tick());
    }
    let status = stage.status();
    assert_eq!(status.resyncs, 1);
    assert!(status.buffered_ms < 25.0, "{status:?}");
}

// Claude: two device callbacks of 512 frames whose clocks differ by 300 ppm slip a whole
// callback past each other every 36 s. Judged by fill alone, each slip reads as a step
// of 512 frames and kicks the correction to its 2000 ppm limit for seconds.
#[test]
fn holds_a_steady_correction_between_two_bursty_clocks() {
    const PERIOD: usize = 512;
    let (mut writer, mut stage) = mono_input(ENGINE_RATE, 30);
    let drift_ppm = 300.0;
    let write_period = PERIOD as f64 / (ENGINE_RATE as f64 * (1.0 + drift_ppm * 1e-6));
    let read_period = PERIOD as f64 / ENGINE_RATE as f64;
    let packet = vec![0.1; PERIOD];
    let mut out = vec![0.0; BLOCK];
    let (mut next_write, mut next_read) = (0.0, 0.37 * read_period);
    let (mut produced, mut due) = (0, 0);
    let mut worst = 0.0f32;
    while next_read < 150.0 {
        if next_write <= next_read {
            writer.push(&packet, at(next_write));
            next_write += write_period;
            continue;
        }
        let burst_start = due;
        due += PERIOD;
        while produced < due {
            let offset = (produced - burst_start) as f64 / ENGINE_RATE as f64;
            stage.read(&mut out, at(next_read + offset));
            produced += BLOCK;
        }
        if next_read > 40.0 {
            worst = worst.max((stage.status().correction_ppm - drift_ppm as f32).abs());
        }
        next_read += read_period;
    }
    let status = stage.status();
    assert_eq!((status.underruns, status.resyncs), (0, 0));
    assert!(worst < 5.0, "correction strayed {worst} ppm from the drift");
}

#[test]
fn feeds_a_device_with_its_own_rate_period_and_clock() {
    const WRITE_PERIOD: usize = 512;
    const DEVICE_RATE: u32 = 44_100;
    const CALLBACK: usize = 441;
    let (mut writer, reader) = mixer_bridge::ring(2, ENGINE_RATE, ENGINE_RATE as usize);
    let mut device = reader
        .retime(&RetimeSpec {
            read_rate: DEVICE_RATE,
            block_size: BLOCK,
            latency: Duration::from_millis(30),
        })
        .unwrap();
    let status = device.status_handle();
    let device_ppm = -80.0;
    let write_period = WRITE_PERIOD as f64 / ENGINE_RATE as f64;
    let read_period = CALLBACK as f64 / (DEVICE_RATE as f64 * (1.0 + device_ppm * 1e-6));
    let mut phase = 0.0f64;
    let mut burst = vec![0.0f32; WRITE_PERIOD * 2];
    let mut callback = vec![0.0f32; CALLBACK * 2];
    let mut heard: Vec<f32> = Vec::new();
    let (mut next_write, mut next_read) = (0.0, 0.0042);
    while next_read < 60.0 {
        if next_write <= next_read {
            for frame in burst.as_chunks_mut::<2>().0 {
                frame.fill((0.5 * phase.sin()) as f32);
                phase = (phase + TAU * 1000.0 / ENGINE_RATE as f64) % TAU;
            }
            writer.push(&burst, at(next_write));
            next_write += write_period;
            continue;
        }
        device.read(&mut callback, at(next_read + 0.01));
        if next_read > 59.0 {
            heard.extend(callback.iter().step_by(2));
        }
        next_read += read_period;
    }
    let status = status.status();
    assert!(status.running);
    assert_eq!((status.underruns, status.resyncs), (0, 0));
    assert!(
        (status.correction_ppm + device_ppm as f32).abs() < 2.0,
        "{status:?}"
    );
    let rising_crossings = heard
        .windows(2)
        .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
        .count();
    assert!(
        (999..=1001).contains(&rising_crossings),
        "{rising_crossings}"
    );
}
