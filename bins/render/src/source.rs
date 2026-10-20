use crate::scenario::{ChannelDef, SourceDef};
use mixer_engine::InputWriter;
use std::f64::consts::TAU;

enum Signal {
    Tone {
        step: f64,
        amplitude: f32,
        phase: f64,
    },
    Recording {
        samples: Vec<f32>,
        position: usize,
    },
}

pub struct Source {
    writer: InputWriter,
    signal: Signal,
    frames_per_engine_frame: f64,
    owed_frames: f64,
    scratch: Vec<f32>,
}

impl Source {
    pub fn source_rate(def: &ChannelDef, engine_rate: u32) -> Result<u32, String> {
        match &def.source {
            SourceDef::Tone { .. } => Ok(engine_rate),
            SourceDef::Wav(path) => hound::WavReader::open(path)
                .map(|reader| reader.spec().sample_rate)
                .map_err(|error| format!("{}: {error}", path.display())),
        }
    }

    pub fn new(
        def: &ChannelDef,
        writer: InputWriter,
        source_rate: u32,
        engine_rate: u32,
    ) -> Result<Self, String> {
        let signal = match &def.source {
            SourceDef::Tone { hz, dbfs } => Signal::Tone {
                step: TAU * hz / source_rate as f64,
                amplitude: 10f32.powf(dbfs / 20.0),
                phase: 0.0,
            },
            SourceDef::Wav(path) => Signal::Recording {
                samples: read_wav(path, writer.channels())?,
                position: 0,
            },
        };
        Ok(Self {
            writer,
            signal,
            frames_per_engine_frame: source_rate as f64 * (1.0 + def.drift_ppm * 1e-6)
                / engine_rate as f64,
            owed_frames: 0.0,
            scratch: Vec::new(),
        })
    }

    pub fn feed(&mut self, engine_frames: usize) {
        self.owed_frames += engine_frames as f64 * self.frames_per_engine_frame;
        let frames = self.owed_frames.floor() as usize;
        self.owed_frames -= frames as f64;
        let channels = self.writer.channels();

        self.scratch.clear();
        match &mut self.signal {
            Signal::Tone {
                step,
                amplitude,
                phase,
            } => {
                for _ in 0..frames {
                    let sample = *amplitude * phase.sin() as f32;
                    *phase = (*phase + *step) % TAU;
                    self.scratch.extend(std::iter::repeat_n(sample, channels));
                }
            }
            Signal::Recording { samples, position } => {
                let end = (*position + frames * channels).min(samples.len());
                self.scratch.extend_from_slice(&samples[*position..end]);
                *position = end;
            }
        }
        self.writer.push(&self.scratch);
    }
}

fn read_wav(path: &std::path::Path, channels: usize) -> Result<Vec<f32>, String> {
    let describe = |error: hound::Error| format!("{}: {error}", path.display());
    let mut reader = hound::WavReader::open(path).map_err(describe)?;
    let spec = reader.spec();
    if spec.channels as usize != channels {
        return Err(format!(
            "{} has {} channels but the channel is declared with {channels}",
            path.display(),
            spec.channels
        ));
    }
    match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(describe),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 * scale))
                .collect::<Result<_, _>>()
                .map_err(describe)
        }
    }
}
