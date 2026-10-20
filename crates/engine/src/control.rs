use crate::bus::{Bus, BusKind};
use crate::channel::{Channel, Tap};
use crate::ids::{BusId, ChannelId};
use crate::message::{BusChange, ChannelChange, Command, Retired};
use crate::meters::{BusMeter, ChannelMeter, MeterFrame, ProgramMeter};
use crate::output::{self, OutputReader};
use crate::{EngineConfig, Layout};
use mixer_dsp::{db_to_gain, gain_to_db};
use mixer_input::{InputError, InputSpec, InputWriter};
use rtrb::{Consumer, Producer};
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ChannelSpec {
    pub layout: Layout,
    pub source_rate: u32,
    pub latency: Duration,
}

impl ChannelSpec {
    pub fn new(layout: Layout, source_rate: u32) -> Self {
        Self {
            layout,
            source_rate,
            latency: Duration::from_millis(20),
        }
    }
}

#[derive(Debug)]
pub enum ControlError {
    InvalidConfig(&'static str),
    Input(InputError),
    NoFreeSlot,
    UnknownChannel(ChannelId),
    UnknownBus(BusId),
    NotAnAux(BusId),
    QueueFull,
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlError::InvalidConfig(reason) => write!(f, "invalid engine config: {reason}"),
            ControlError::Input(error) => write!(f, "{error}"),
            ControlError::NoFreeSlot => write!(f, "the engine has no free slot"),
            ControlError::UnknownChannel(id) => write!(f, "unknown channel {id:?}"),
            ControlError::UnknownBus(id) => write!(f, "unknown bus {id:?}"),
            ControlError::NotAnAux(id) => write!(f, "bus {id:?} does not take sends"),
            ControlError::QueueFull => write!(f, "the engine is not draining its commands"),
        }
    }
}

impl std::error::Error for ControlError {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Free,
    Used,
    Retiring,
}

struct BusEntry {
    slot: usize,
    kind: BusKind,
}

pub struct Control {
    config: EngineConfig,
    commands: Producer<Command>,
    retired: Consumer<Retired>,
    meters: triple_buffer::Output<MeterFrame>,
    next_id: u64,
    channels: BTreeMap<ChannelId, usize>,
    buses: BTreeMap<BusId, BusEntry>,
    channel_slots: Vec<Slot>,
    bus_slots: Vec<Slot>,
}

impl Control {
    pub(crate) fn new(
        config: EngineConfig,
        commands: Producer<Command>,
        retired: Consumer<Retired>,
        meters: triple_buffer::Output<MeterFrame>,
    ) -> Self {
        Self {
            channel_slots: vec![Slot::Free; config.max_channels],
            bus_slots: vec![Slot::Free; config.max_buses],
            config,
            commands,
            retired,
            meters,
            next_id: 0,
            channels: BTreeMap::new(),
            buses: BTreeMap::new(),
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn add_channel(
        &mut self,
        spec: ChannelSpec,
    ) -> Result<(ChannelId, InputWriter), ControlError> {
        self.reclaim();
        let slot = free_slot(&self.channel_slots)?;
        let (writer, stage) = mixer_input::input(&InputSpec {
            channels: spec.layout.channels(),
            source_rate: spec.source_rate,
            engine_rate: self.config.sample_rate,
            block_size: self.config.block_size,
            latency: spec.latency,
        })
        .map_err(ControlError::Input)?;
        let channel = Box::new(Channel::new(stage, spec.layout, &self.config));
        self.send(Command::InsertChannel { slot, channel })?;

        self.channel_slots[slot] = Slot::Used;
        let id = ChannelId(self.next_id());
        self.channels.insert(id, slot);
        Ok((id, writer))
    }

    pub fn remove_channel(&mut self, id: ChannelId) -> Result<(), ControlError> {
        self.reclaim();
        let slot = self.channel_slot(id)?;
        let returns: Vec<BusId> = self
            .buses
            .iter()
            .filter(|(_, bus)| bus.kind == BusKind::MixMinus { channel_slot: slot })
            .map(|(id, _)| *id)
            .collect();
        if self.commands.slots() < returns.len() + 1 {
            return Err(ControlError::QueueFull);
        }
        for bus in returns {
            self.remove_bus(bus)?;
        }
        self.send(Command::RemoveChannel { slot })?;
        self.channel_slots[slot] = Slot::Retiring;
        self.channels.remove(&id);
        Ok(())
    }

    pub fn add_aux(&mut self) -> Result<(BusId, OutputReader), ControlError> {
        self.reclaim();
        self.add_bus(BusKind::Aux)
    }

    pub fn add_mix_minus(
        &mut self,
        channel: ChannelId,
    ) -> Result<(BusId, OutputReader), ControlError> {
        self.reclaim();
        let channel_slot = self.channel_slot(channel)?;
        self.add_bus(BusKind::MixMinus { channel_slot })
    }

    pub fn remove_bus(&mut self, id: BusId) -> Result<(), ControlError> {
        self.reclaim();
        let slot = self.bus(id)?.slot;
        self.send(Command::RemoveBus { slot })?;
        self.bus_slots[slot] = Slot::Retiring;
        self.buses.remove(&id);
        Ok(())
    }

    pub fn set_trim(&mut self, id: ChannelId, db: f32) -> Result<(), ControlError> {
        self.change_channel(id, ChannelChange::Trim(db_to_gain(db)))
    }

    pub fn set_fader(&mut self, id: ChannelId, db: f32) -> Result<(), ControlError> {
        self.change_channel(id, ChannelChange::Fader(db_to_gain(db)))
    }

    pub fn set_mute(&mut self, id: ChannelId, muted: bool) -> Result<(), ControlError> {
        self.change_channel(id, ChannelChange::Mute(muted))
    }

    pub fn set_pan(&mut self, id: ChannelId, pan: f32) -> Result<(), ControlError> {
        self.change_channel(id, ChannelChange::Pan(pan.clamp(-1.0, 1.0)))
    }

    pub fn set_program(&mut self, id: ChannelId, assigned: bool) -> Result<(), ControlError> {
        self.change_channel(id, ChannelChange::Program(assigned))
    }

    pub fn set_send(
        &mut self,
        channel: ChannelId,
        bus: BusId,
        db: f32,
        tap: Tap,
    ) -> Result<(), ControlError> {
        self.reclaim();
        let channel = self.channel_slot(channel)?;
        let entry = self.bus(bus)?;
        if entry.kind != BusKind::Aux {
            return Err(ControlError::NotAnAux(bus));
        }
        let bus = entry.slot;
        self.send(Command::Send {
            channel,
            bus,
            gain: db_to_gain(db),
            tap,
        })
    }

    pub fn set_bus_fader(&mut self, id: BusId, db: f32) -> Result<(), ControlError> {
        self.change_bus(id, BusChange::Fader(db_to_gain(db)))
    }

    pub fn set_bus_mute(&mut self, id: BusId, muted: bool) -> Result<(), ControlError> {
        self.change_bus(id, BusChange::Mute(muted))
    }

    pub fn set_program_fader(&mut self, db: f32) -> Result<(), ControlError> {
        self.reclaim();
        self.send(Command::Program(BusChange::Fader(db_to_gain(db))))
    }

    pub fn set_program_mute(&mut self, muted: bool) -> Result<(), ControlError> {
        self.reclaim();
        self.send(Command::Program(BusChange::Mute(muted)))
    }

    pub fn channel_meter(&mut self, id: ChannelId) -> Result<ChannelMeter, ControlError> {
        self.reclaim();
        let slot = self.channel_slot(id)?;
        let reading = self.meters.read().channels[slot];
        Ok(ChannelMeter {
            peak_dbfs: peak_dbfs(reading.peak),
            input: reading.input,
        })
    }

    pub fn bus_meter(&mut self, id: BusId) -> Result<BusMeter, ControlError> {
        self.reclaim();
        let slot = self.bus(id)?.slot;
        let reading = self.meters.read().buses[slot];
        Ok(BusMeter {
            peak_dbfs: peak_dbfs(reading.peak),
            dropped_frames: reading.dropped_frames,
        })
    }

    pub fn program_meter(&mut self) -> ProgramMeter {
        self.reclaim();
        let frame = self.meters.read();
        ProgramMeter {
            peak_dbfs: peak_dbfs(frame.program.peak),
            loudness: frame.loudness,
            dropped_frames: frame.program.dropped_frames,
        }
    }

    fn add_bus(&mut self, kind: BusKind) -> Result<(BusId, OutputReader), ControlError> {
        let slot = free_slot(&self.bus_slots)?;
        let (writer, reader) = output::output(self.config.output_capacity_frames());
        let bus = Box::new(Bus::new(kind, writer, &self.config));
        self.send(Command::InsertBus { slot, bus })?;

        self.bus_slots[slot] = Slot::Used;
        let id = BusId(self.next_id());
        self.buses.insert(id, BusEntry { slot, kind });
        Ok((id, reader))
    }

    fn change_channel(&mut self, id: ChannelId, change: ChannelChange) -> Result<(), ControlError> {
        self.reclaim();
        let slot = self.channel_slot(id)?;
        self.send(Command::Channel { slot, change })
    }

    fn change_bus(&mut self, id: BusId, change: BusChange) -> Result<(), ControlError> {
        self.reclaim();
        let slot = self.bus(id)?.slot;
        self.send(Command::Bus { slot, change })
    }

    fn channel_slot(&self, id: ChannelId) -> Result<usize, ControlError> {
        self.channels
            .get(&id)
            .copied()
            .ok_or(ControlError::UnknownChannel(id))
    }

    fn bus(&self, id: BusId) -> Result<&BusEntry, ControlError> {
        self.buses.get(&id).ok_or(ControlError::UnknownBus(id))
    }

    fn send(&mut self, command: Command) -> Result<(), ControlError> {
        self.commands
            .push(command)
            .map_err(|_| ControlError::QueueFull)
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn reclaim(&mut self) {
        while let Ok(retired) = self.retired.pop() {
            match retired {
                Retired::Channel { slot, channel } => {
                    self.channel_slots[slot] = Slot::Free;
                    drop(channel);
                }
                Retired::Bus { slot, bus } => {
                    self.bus_slots[slot] = Slot::Free;
                    drop(bus);
                }
            }
        }
    }
}

fn free_slot(slots: &[Slot]) -> Result<usize, ControlError> {
    slots
        .iter()
        .position(|slot| *slot == Slot::Free)
        .ok_or(ControlError::NoFreeSlot)
}

fn peak_dbfs(peak: [f32; 2]) -> [f32; 2] {
    [gain_to_db(peak[0]), gain_to_db(peak[1])]
}
