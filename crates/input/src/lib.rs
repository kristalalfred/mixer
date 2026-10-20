mod drift;
mod stage;
mod writer;

use std::fmt;
use std::time::Duration;

pub use stage::InputStage;
pub use writer::InputWriter;

#[derive(Clone, Debug)]
pub struct InputSpec {
    pub channels: usize,
    pub source_rate: u32,
    pub engine_rate: u32,
    pub block_size: usize,
    pub latency: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputStatus {
    pub running: bool,
    pub buffered_ms: f32,
    pub correction_ppm: f32,
    pub underruns: u32,
    pub resyncs: u32,
}

#[derive(Debug)]
pub enum InputError {
    InvalidSpec(&'static str),
    Resampler(rubato::ResamplerConstructionError),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InputError::InvalidSpec(reason) => write!(f, "invalid input spec: {reason}"),
            InputError::Resampler(error) => write!(f, "cannot create resampler: {error}"),
        }
    }
}

impl std::error::Error for InputError {}

pub fn input(spec: &InputSpec) -> Result<(InputWriter, InputStage), InputError> {
    if !(1..=2).contains(&spec.channels) {
        return Err(InputError::InvalidSpec("channels must be 1 or 2"));
    }
    if spec.source_rate == 0 || spec.engine_rate == 0 {
        return Err(InputError::InvalidSpec("sample rates must be positive"));
    }
    if spec.block_size == 0 {
        return Err(InputError::InvalidSpec("block size must be positive"));
    }
    let (producer, stage) = stage::build(spec)?;
    Ok((InputWriter::new(producer, spec.channels), stage))
}
