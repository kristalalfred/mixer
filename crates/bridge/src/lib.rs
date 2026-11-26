mod drift;
mod retimer;
mod ring;

use std::fmt;
use std::time::Duration;

pub use retimer::{Retimer, StatusHandle};
pub use ring::{Reader, Writer, ring};

#[derive(Clone, Debug)]
pub struct RetimeSpec {
    pub read_rate: u32,
    pub block_size: usize,
    pub latency: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetimeStatus {
    pub running: bool,
    pub buffered_ms: f32,
    pub correction_ppm: f32,
    pub underruns: u32,
    pub resyncs: u32,
}

#[derive(Debug)]
pub enum BridgeError {
    InvalidSpec(&'static str),
    Resampler(rubato::ResamplerConstructionError),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BridgeError::InvalidSpec(reason) => write!(f, "invalid bridge spec: {reason}"),
            BridgeError::Resampler(error) => write!(f, "cannot create resampler: {error}"),
        }
    }
}

impl std::error::Error for BridgeError {}

pub fn bridge(
    channels: usize,
    write_rate: u32,
    spec: &RetimeSpec,
) -> Result<(Writer, Retimer), BridgeError> {
    if channels == 0 {
        return Err(BridgeError::InvalidSpec(
            "a bridge needs at least one channel",
        ));
    }
    if write_rate == 0 {
        return Err(BridgeError::InvalidSpec("sample rates must be positive"));
    }
    let latency_frames = (spec.latency.as_secs_f64() * write_rate as f64) as usize;
    let capacity_frames = (4 * latency_frames).max(write_rate as usize);
    let (writer, reader) = ring(channels, write_rate, capacity_frames);
    let retimer = reader.retime(spec).map_err(|(_, error)| error)?;
    Ok((writer, retimer))
}
