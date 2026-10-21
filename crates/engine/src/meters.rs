use crate::EngineConfig;
use mixer_bridge::RetimeStatus;
use mixer_meter::Loudness;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChannelMeter {
    pub peak_dbfs: [f32; 2],
    pub input: RetimeStatus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BusMeter {
    pub peak_dbfs: [f32; 2],
    pub dropped_frames: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProgramMeter {
    pub peak_dbfs: [f32; 2],
    pub loudness: Loudness,
    pub dropped_frames: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ChannelReading {
    pub peak: [f32; 2],
    pub input: RetimeStatus,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BusReading {
    pub peak: [f32; 2],
    pub dropped_frames: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct MeterFrame {
    pub channels: Vec<ChannelReading>,
    pub buses: Vec<BusReading>,
    pub program: BusReading,
    pub loudness: Loudness,
}

impl MeterFrame {
    pub fn new(config: &EngineConfig) -> Self {
        Self {
            channels: vec![ChannelReading::default(); config.max_channels],
            buses: vec![BusReading::default(); config.max_buses],
            program: BusReading::default(),
            loudness: Loudness::default(),
        }
    }
}
