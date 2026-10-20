use mixer_engine::OutputReader;
use mixer_script::Side;
use std::f64::consts::TAU;
use std::path::PathBuf;

const WINDOW_SECONDS: usize = 10;

pub(crate) struct Recording {
    pub path: PathBuf,
    pub samples: Vec<f32>,
}

pub(crate) struct Capture {
    reader: OutputReader,
    window: Vec<f32>,
    recording: Option<Recording>,
}

impl Capture {
    pub fn new(reader: OutputReader) -> Self {
        Self {
            reader,
            window: Vec::new(),
            recording: None,
        }
    }

    pub fn record(&mut self, path: PathBuf) -> Option<Recording> {
        self.recording.replace(Recording {
            path,
            samples: Vec::new(),
        })
    }

    pub fn take_recording(&mut self) -> Option<Recording> {
        self.recording.take()
    }

    pub fn start_window(&mut self) {
        self.window.clear();
    }

    pub fn end_window(&mut self, rate: u32) {
        let keep = WINDOW_SECONDS * rate as usize * 2;
        if self.window.len() > keep {
            self.window.drain(..self.window.len() - keep);
        }
    }

    pub fn drain(&mut self, block: &mut [f32]) {
        loop {
            let frames = self.reader.read(block);
            if frames == 0 {
                return;
            }
            let samples = &block[..frames * 2];
            self.window.extend_from_slice(samples);
            if let Some(recording) = &mut self.recording {
                recording.samples.extend_from_slice(samples);
            }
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
    pub fn tone_dbfs(&self, side: Side, hz: f64, rate: u32) -> f64 {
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

    pub fn window_seconds(&self, rate: u32) -> f64 {
        self.window.len() as f64 / 2.0 / rate as f64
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
