mod bus;
mod chain;
mod channel;
mod control;
mod engine;
mod ids;
mod input;
mod insert;
mod message;
mod meters;

pub use channel::Tap;
pub use control::{ChannelSpec, Control, ControlError, Feed, INPUT_LATENCY};
pub use engine::Engine;
pub use ids::{BusId, ChannelId, InsertId};
pub use insert::{Insert, InsertSpec};
pub use meters::{BusMeter, ChannelMeter, ProgramMeter};
pub use mixer_bridge::{
    BridgeError, Reader, RetimeSpec, RetimeStatus, Retimer, StatusHandle, Writer,
};
pub use mixer_meter::Loudness;
pub use mixer_strip::Layout;

use meters::MeterFrame;

pub const MAX_INSERTS: usize = 8;

const RAMP_MS: u32 = 10;
const COMMAND_CAPACITY: usize = 1024;
const OUTPUT_BUFFER_MS: u32 = 1000;

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub sample_rate: u32,
    pub block_size: usize,
    pub max_channels: usize,
    pub max_buses: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            block_size: 48,
            max_channels: 64,
            max_buses: 32,
        }
    }
}

impl EngineConfig {
    fn ramp_samples(&self) -> u32 {
        self.sample_rate * RAMP_MS / 1000
    }

    fn output_capacity_frames(&self) -> usize {
        (self.sample_rate * OUTPUT_BUFFER_MS / 1000) as usize
    }
}

pub fn new(config: EngineConfig) -> Result<(Engine, Control, Reader), ControlError> {
    if config.sample_rate == 0 || config.block_size == 0 {
        return Err(ControlError::InvalidConfig(
            "sample rate and block size must be positive",
        ));
    }
    if config.max_channels == 0 || config.max_buses == 0 {
        return Err(ControlError::InvalidConfig(
            "the engine needs room for at least one channel and one bus",
        ));
    }

    let (command_sender, command_receiver) = rtrb::RingBuffer::new(COMMAND_CAPACITY);
    // Claude: Control keeps every channel, bus and insert in exactly one slot until it
    // frees the object, with MAX_INSERTS insert slots per channel slot, so the queue
    // that returns them for freeing can never be fuller than the slot count.
    let (retired_sender, retired_receiver) =
        rtrb::RingBuffer::new(config.max_channels * (MAX_INSERTS + 1) + config.max_buses);
    let (meter_input, meter_output) = triple_buffer::triple_buffer(&MeterFrame::new(&config));
    let (program_writer, program_reader) =
        mixer_bridge::ring(2, config.sample_rate, config.output_capacity_frames());

    let engine = Engine::new(
        &config,
        command_receiver,
        retired_sender,
        meter_input,
        program_writer,
    );
    let control = Control::new(config, command_sender, retired_receiver, meter_output);
    Ok((engine, control, program_reader))
}
