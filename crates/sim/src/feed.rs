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
    drift_ppm: f64,
    packet_frames: usize,
    owed_frames: f64,
    pending: Vec<f32>,
    pending_since: f64,
    next_frame: f64,
    now: f64,
    running: bool,
}

impl Feed {
    pub fn new(
        writer: Writer,
        signal: Signal,
        drift_ppm: f64,
        packet: Option<Duration>,
        now: f64,
    ) -> Self {
        let source_rate = writer.rate() as f64;
        Self {
            writer,
            signal,
            source_rate,
            drift_ppm,
            packet_frames: packet.map_or(0, |packet| {
                (packet.as_secs_f64() * source_rate).round() as usize
            }),
            owed_frames: 0.0,
            pending: Vec::new(),
            pending_since: now,
            next_frame: now,
            now,
            running: true,
        }
    }

    pub fn advance_to(&mut self, now: f64) {
        let since = std::mem::replace(&mut self.now, now);
        if !self.running {
            self.next_frame = now;
            return;
        }
        if now <= since {
            return;
        }
        if self.pending.is_empty() {
            self.pending_since = self.next_frame;
        }
        self.owed_frames += (now - since) * self.clock_rate();
        let frames = self.owed_frames.floor() as usize;
        self.owed_frames -= frames as f64;
        self.generate(frames);
        self.next_frame += frames as f64 / self.clock_rate();

        if self.packet_frames == 0 {
            self.flush();
            return;
        }
        let packet = self.packet_frames * self.writer.channels();
        while self.pending.len() >= packet {
            self.writer
                .push(&self.pending[..packet], at(self.pending_since));
            self.pending.drain(..packet);
            self.pending_since += self.packet_frames as f64 / self.clock_rate();
        }
    }

    pub fn burst(&mut self, length: Duration) {
        if self.pending.is_empty() {
            self.pending_since = self.now;
        }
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

    fn clock_rate(&self) -> f64 {
        self.source_rate * (1.0 + self.drift_ppm * 1e-6)
    }

    fn flush(&mut self) {
        if !self.pending.is_empty() {
            self.writer.push(&self.pending, at(self.pending_since));
            self.pending.clear();
        }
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

pub(crate) fn at(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds.max(0.0))
}
