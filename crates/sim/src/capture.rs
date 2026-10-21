use mixer_engine::{BridgeError, Reader, RetimeSpec, RetimeStatus, Retimer};
use mixer_script::Side;
use mixer_signal::at;
use std::f64::consts::TAU;
use std::path::PathBuf;

const WINDOW_SECONDS: usize = 10;

pub(crate) struct Recording {
    pub path: PathBuf,
    pub rate: u32,
    pub samples: Vec<f32>,
}

pub(crate) struct Device {
    pub rate: u32,
    pub drift_ppm: f64,
    pub period_frames: usize,
    pub latency: std::time::Duration,
    pub start: f64,
}

enum Source {
    Direct(Reader),
    Played {
        retimer: Box<Retimer>,
        device: Device,
        ticks: u64,
    },
}

pub(crate) struct Capture {
    source: Source,
    rate: u32,
    block: Vec<f32>,
    window: Vec<f32>,
    recording: Option<Recording>,
}

impl Capture {
    pub fn new(reader: Reader) -> Self {
        Self {
            rate: reader.rate(),
            source: Source::Direct(reader),
            block: vec![0.0; 1024],
            window: Vec::new(),
            recording: None,
        }
    }

    pub fn play(self, device: Device, block_size: usize) -> Result<Self, Box<(Self, BridgeError)>> {
        let Source::Direct(reader) = self.source else {
            return Ok(self);
        };
        let spec = RetimeSpec {
            read_rate: device.rate,
            block_size,
            latency: device.latency,
        };
        let period_samples = device.period_frames * 2;
        match reader.retime(&spec) {
            Ok(retimer) => Ok(Self {
                source: Source::Played {
                    retimer: Box::new(retimer),
                    device,
                    ticks: 0,
                },
                rate: spec.read_rate,
                block: vec![0.0; period_samples],
                ..self
            }),
            Err((reader, error)) => Err(Box::new((
                Self {
                    source: Source::Direct(reader),
                    ..self
                },
                error,
            ))),
        }
    }

    pub fn stop(self) -> (Self, Option<Recording>) {
        let Source::Played { retimer, .. } = self.source else {
            return (self, None);
        };
        let reader = retimer.into_reader();
        let capture = Self {
            rate: reader.rate(),
            source: Source::Direct(reader),
            block: vec![0.0; 1024],
            window: Vec::new(),
            recording: None,
        };
        (capture, self.recording)
    }

    pub fn is_played(&self) -> bool {
        matches!(self.source, Source::Played { .. })
    }

    pub fn retime_status(&self) -> Option<RetimeStatus> {
        match &self.source {
            Source::Direct(_) => None,
            Source::Played { retimer, .. } => Some(retimer.status()),
        }
    }

    pub fn record(&mut self, path: PathBuf) -> Option<Recording> {
        self.recording.replace(Recording {
            path,
            rate: self.rate,
            samples: Vec::new(),
        })
    }

    pub fn take_recording(&mut self) -> Option<Recording> {
        self.recording.take()
    }

    pub fn start_window(&mut self) {
        self.window.clear();
    }

    pub fn end_window(&mut self) {
        let keep = WINDOW_SECONDS * self.rate as usize * 2;
        if self.window.len() > keep {
            self.window.drain(..self.window.len() - keep);
        }
    }

    pub fn drain(&mut self) {
        let Source::Direct(reader) = &mut self.source else {
            return;
        };
        loop {
            let frames = reader.read(&mut self.block);
            if frames == 0 {
                return;
            }
            let samples = frames * 2;
            self.window.extend_from_slice(&self.block[..samples]);
            if let Some(recording) = &mut self.recording {
                recording.samples.extend_from_slice(&self.block[..samples]);
            }
        }
    }

    pub fn next_tick(&self) -> Option<f64> {
        match &self.source {
            Source::Direct(_) => None,
            Source::Played { device, ticks, .. } => Some(device_tick(device, *ticks)),
        }
    }

    pub fn tick(&mut self) {
        let Source::Played {
            retimer,
            device,
            ticks,
        } = &mut self.source
        else {
            return;
        };
        let time = device_tick(device, *ticks);
        *ticks += 1;
        retimer.read(&mut self.block, at(time));
        self.window.extend_from_slice(&self.block);
        if let Some(recording) = &mut self.recording {
            recording.samples.extend_from_slice(&self.block);
        }
    }

    pub fn peak_dbfs(&self, side: Side) -> f64 {
        measure(side, |channel| {
            self.side(channel)
                .map(|sample| sample.abs() as f64)
                .fold(0.0, f64::max)
        })
    }

    pub fn rms_dbfs(&self, side: Side) -> f64 {
        measure(side, |channel| {
            let (sum, count) = self
                .side(channel)
                .fold((0.0, 0usize), |(sum, count), sample| {
                    (sum + (*sample as f64).powi(2), count + 1)
                });
            if count == 0 {
                0.0
            } else {
                (sum / count as f64).sqrt()
            }
        })
    }

    // Claude: averages Hann-windowed one-second blocks. A drifted source's tone is
    // slightly off frequency in engine time, and one long block would read it low;
    // the window also keeps neighbouring tones from leaking into the measurement.
    pub fn tone_dbfs(&self, side: Side, hz: f64) -> f64 {
        let rate = self.rate;
        measure(side, |channel| {
            let samples: Vec<f32> = self.side(channel).copied().collect();
            let blocks: Vec<f64> = samples
                .chunks(rate as usize)
                .map(|block| hann_tone_amplitude(block, hz, rate))
                .collect();
            if blocks.is_empty() {
                0.0
            } else {
                blocks.iter().sum::<f64>() / blocks.len() as f64
            }
        })
    }

    pub fn window_seconds(&self) -> f64 {
        self.window.len() as f64 / 2.0 / self.rate as f64
    }

    fn side(&self, channel: usize) -> impl Iterator<Item = &f32> {
        self.window.iter().skip(channel).step_by(2)
    }
}

fn hann_tone_amplitude(block: &[f32], hz: f64, rate: u32) -> f64 {
    let length = block.len() as f64;
    let (mut re, mut im, mut weight) = (0.0, 0.0, 0.0);
    for (index, sample) in block.iter().enumerate() {
        let window = 0.5 - 0.5 * (TAU * index as f64 / length).cos();
        let angle = TAU * hz * index as f64 / rate as f64;
        re += *sample as f64 * window * angle.cos();
        im += *sample as f64 * window * angle.sin();
        weight += window;
    }
    if weight == 0.0 {
        0.0
    } else {
        2.0 * (re * re + im * im).sqrt() / weight
    }
}

fn measure(side: Side, amplitude: impl Fn(usize) -> f64) -> f64 {
    let channels: &[usize] = match side {
        Side::Both => &[0, 1],
        Side::Left => &[0],
        Side::Right => &[1],
    };
    let amplitude = channels
        .iter()
        .map(|channel| amplitude(*channel))
        .fold(0.0, f64::max);
    if amplitude <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * amplitude.log10()
    }
}

fn device_tick(device: &Device, tick: u64) -> f64 {
    let rate = device.rate as f64 * (1.0 + device.drift_ppm * 1e-6);
    device.start + (tick * device.period_frames as u64) as f64 / rate
}
