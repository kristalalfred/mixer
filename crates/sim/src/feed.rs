use mixer_engine::Writer;
use std::f64::consts::TAU;
use std::time::Duration;

pub(crate) enum Signal {
    Tone {
        step: f64,
        amplitude: f32,
        phase: f64,
    },
    Recording {
        samples: Vec<f32>,
        position: usize,
    },
    Silence,
}

pub(crate) struct Feed {
    writer: Writer,
    signal: Signal,
    source_rate: f64,
    engine_rate: f64,
    drift_ppm: f64,
    packet_frames: usize,
    owed_frames: f64,
    pending: Vec<f32>,
    now: Duration,
    running: bool,
}

impl Feed {
    pub fn new(
        writer: Writer,
        signal: Signal,
        source_rate: u32,
        engine_rate: u32,
        drift_ppm: f64,
        packet: Option<Duration>,
    ) -> Self {
        Self {
            writer,
            signal,
            source_rate: source_rate as f64,
            engine_rate: engine_rate as f64,
            drift_ppm,
            packet_frames: packet.map_or(0, |packet| {
                (packet.as_secs_f64() * source_rate as f64).round() as usize
            }),
            owed_frames: 0.0,
            pending: Vec::new(),
            now: Duration::ZERO,
            running: true,
        }
    }

    pub fn advance(&mut self, engine_frames: usize, now: Duration) {
        self.now = now;
        if !self.running {
            return;
        }
        self.owed_frames += engine_frames as f64 * self.source_rate * (1.0 + self.drift_ppm * 1e-6)
            / self.engine_rate;
        let frames = self.owed_frames.floor() as usize;
        self.owed_frames -= frames as f64;
        self.generate(frames);

        let channels = self.writer.channels();
        if self.packet_frames == 0 {
            self.flush();
        } else {
            let packet = self.packet_frames * channels;
            let started = self.started(self.packet_frames);
            while self.pending.len() >= packet {
                self.writer.push(&self.pending[..packet], started);
                self.pending.drain(..packet);
            }
        }
    }

    pub fn burst(&mut self, length: Duration) {
        self.generate((length.as_secs_f64() * self.source_rate).round() as usize);
        self.flush();
    }

    pub fn stop(&mut self) {
        self.running = false;
        self.pending.clear();
        self.owed_frames = 0.0;
    }

    pub fn start(&mut self) {
        self.running = true;
    }

    pub fn set_drift(&mut self, ppm: f64) {
        self.drift_ppm = ppm;
    }

    fn flush(&mut self) {
        let started = self.started(self.pending.len() / self.writer.channels());
        self.writer.push(&self.pending, started);
        self.pending.clear();
    }

    fn started(&self, frames: usize) -> Duration {
        self.now
            .saturating_sub(Duration::from_secs_f64(frames as f64 / self.source_rate))
    }

    fn generate(&mut self, frames: usize) {
        let channels = self.writer.channels();
        match &mut self.signal {
            Signal::Tone {
                step,
                amplitude,
                phase,
            } => {
                for _ in 0..frames {
                    let sample = *amplitude * phase.sin() as f32;
                    *phase = (*phase + *step) % TAU;
                    self.pending.extend(std::iter::repeat_n(sample, channels));
                }
            }
            Signal::Recording { samples, position } => {
                let end = (*position + frames * channels).min(samples.len());
                self.pending.extend_from_slice(&samples[*position..end]);
                *position = end;
            }
            Signal::Silence => self
                .pending
                .resize(self.pending.len() + frames * channels, 0.0),
        }
    }
}
