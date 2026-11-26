use crate::bus::{Bus, BusKind};
use crate::channel::{Channel, Tap};
use crate::ids::{BusId, ChannelId, InsertId};
use crate::input::{Direct, Input};
use crate::message::{BusChange, ChannelChange, Command, Retired};
use crate::meters::{BusMeter, ChannelMeter, MeterFrame, ProgramMeter};
use crate::{EngineConfig, Insert, InsertSpec, Layout, MAX_INSERTS};
use mixer_bridge::{BridgeError, Reader, RetimeSpec, Writer};
use mixer_dsp::{db_to_gain, gain_to_db};
use rtrb::{Consumer, Producer};
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

pub const INPUT_LATENCY: Duration = Duration::from_millis(20);

#[derive(Clone, Debug)]
pub struct ChannelSpec {
    pub layout: Layout,
    pub feed: Feed,
}

#[derive(Clone, Debug)]
pub enum Feed {
    Retimed { source_rate: u32, latency: Duration },
    Direct,
}

impl ChannelSpec {
    pub fn new(layout: Layout, source_rate: u32) -> Self {
        Self::retimed(layout, source_rate, INPUT_LATENCY)
    }

    pub fn retimed(layout: Layout, source_rate: u32, latency: Duration) -> Self {
        Self {
            layout,
            feed: Feed::Retimed {
                source_rate,
                latency,
            },
        }
    }

    pub fn direct(layout: Layout) -> Self {
        Self {
            layout,
            feed: Feed::Direct,
        }
    }
}

#[derive(Debug)]
pub enum ControlError {
    InvalidConfig(&'static str),
    Bridge(BridgeError),
    NoFreeSlot,
    NoFreeInsertSlot(ChannelId),
    UnknownChannel(ChannelId),
    UnknownInsert(InsertId),
    UnknownBus(BusId),
    NotAnAux(BusId),
    QueueFull,
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlError::InvalidConfig(reason) => write!(f, "invalid engine config: {reason}"),
            ControlError::Bridge(error) => write!(f, "{error}"),
            ControlError::NoFreeSlot => write!(f, "the engine has no free slot"),
            ControlError::NoFreeInsertSlot(id) => {
                write!(f, "channel {id:?} has no free insert slot")
            }
            ControlError::UnknownChannel(id) => write!(f, "unknown channel {id:?}"),
            ControlError::UnknownInsert(id) => write!(f, "unknown insert {id:?}"),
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

struct ChannelEntry {
    slot: usize,
    layout: Layout,
}

struct InsertEntry {
    channel_slot: usize,
    state: InsertState,
}

enum InsertState {
    Live { latency: u32 },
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
    channels: BTreeMap<ChannelId, ChannelEntry>,
    inserts: BTreeMap<InsertId, InsertEntry>,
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
            inserts: BTreeMap::new(),
            buses: BTreeMap::new(),
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn add_channel(&mut self, spec: ChannelSpec) -> Result<(ChannelId, Writer), ControlError> {
        self.reclaim();
        let slot = free_slot(&self.channel_slots)?;
        let channels = spec.layout.channels();
        let (writer, input) = match spec.feed {
            Feed::Retimed {
                source_rate,
                latency,
            } => {
                let retime = RetimeSpec {
                    read_rate: self.config.sample_rate,
                    block_size: self.config.block_size,
                    latency,
                };
                let (writer, retimer) = mixer_bridge::bridge(channels, source_rate, &retime)
                    .map_err(ControlError::Bridge)?;
                (writer, Input::Retimed(Box::new(retimer)))
            }
            Feed::Direct => {
                let (writer, reader) = mixer_bridge::ring(
                    channels,
                    self.config.sample_rate,
                    self.config.output_capacity_frames(),
                );
                (
                    writer,
                    Input::Direct(Direct::new(reader, self.config.block_size)),
                )
            }
        };
        let channel = Box::new(Channel::new(input, spec.layout, &self.config));
        self.send(Command::AddChannel { slot, channel })?;

        self.channel_slots[slot] = Slot::Used;
        let id = ChannelId(self.next_id());
        self.channels.insert(
            id,
            ChannelEntry {
                slot,
                layout: spec.layout,
            },
        );
        Ok((id, writer))
    }

    pub fn remove_channel(&mut self, id: ChannelId) -> Result<(), ControlError> {
        self.reclaim();
        let slot = self.channel(id)?.slot;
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
        for insert in self.inserts.values_mut() {
            if insert.channel_slot == slot {
                insert.state = InsertState::Retiring;
            }
        }
        Ok(())
    }

    pub fn add_insert<I, E>(
        &mut self,
        channel: ChannelId,
        build: impl FnOnce(&InsertSpec) -> Result<I, E>,
    ) -> Result<InsertId, E>
    where
        I: Insert + 'static,
        E: From<ControlError>,
    {
        self.reclaim();
        let &ChannelEntry { slot, layout } = self.channel(channel)?;
        let held = self
            .inserts
            .values()
            .filter(|insert| insert.channel_slot == slot)
            .count();
        if held >= MAX_INSERTS {
            return Err(ControlError::NoFreeInsertSlot(channel).into());
        }
        if self.commands.is_full() {
            return Err(ControlError::QueueFull.into());
        }
        let insert = build(&InsertSpec {
            sample_rate: self.config.sample_rate,
            block_size: self.config.block_size,
            layout,
        })?;
        let latency = insert.latency();
        let id = InsertId(self.next_id());
        self.send(Command::AddInsert {
            channel: slot,
            id,
            insert: Box::new(insert),
            latency,
        })?;
        self.inserts.insert(
            id,
            InsertEntry {
                channel_slot: slot,
                state: InsertState::Live { latency },
            },
        );
        Ok(id)
    }

    pub fn remove_insert(&mut self, id: InsertId) -> Result<(), ControlError> {
        self.reclaim();
        let channel = match self.inserts.get(&id) {
            Some(InsertEntry {
                channel_slot,
                state: InsertState::Live { .. },
            }) => *channel_slot,
            _ => return Err(ControlError::UnknownInsert(id)),
        };
        self.send(Command::RemoveInsert { channel, id })?;
        self.inserts.insert(
            id,
            InsertEntry {
                channel_slot: channel,
                state: InsertState::Retiring,
            },
        );
        Ok(())
    }

    pub fn channel_latency(&mut self, channel: ChannelId) -> Result<u32, ControlError> {
        self.reclaim();
        let slot = self.channel(channel)?.slot;
        Ok(self
            .inserts
            .values()
            .filter(|insert| insert.channel_slot == slot)
            .map(|insert| match insert.state {
                InsertState::Live { latency } => latency,
                InsertState::Retiring => 0,
            })
            .fold(0, u32::saturating_add))
    }

    pub fn has_insert(&mut self, id: InsertId) -> bool {
        self.reclaim();
        self.inserts.contains_key(&id)
    }

    pub fn add_aux(&mut self) -> Result<(BusId, Reader), ControlError> {
        self.reclaim();
        self.add_bus(BusKind::Aux)
    }

    pub fn add_mix_minus(&mut self, channel: ChannelId) -> Result<(BusId, Reader), ControlError> {
        self.reclaim();
        let channel_slot = self.channel(channel)?.slot;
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
        let channel = self.channel(channel)?.slot;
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
        let slot = self.channel(id)?.slot;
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

    fn add_bus(&mut self, kind: BusKind) -> Result<(BusId, Reader), ControlError> {
        let slot = free_slot(&self.bus_slots)?;
        let (writer, reader) = mixer_bridge::ring(
            2,
            self.config.sample_rate,
            self.config.output_capacity_frames(),
        );
        let bus = Box::new(Bus::new(kind, writer, &self.config));
        self.send(Command::AddBus { slot, bus })?;

        self.bus_slots[slot] = Slot::Used;
        let id = BusId(self.next_id());
        self.buses.insert(id, BusEntry { slot, kind });
        Ok((id, reader))
    }

    fn change_channel(&mut self, id: ChannelId, change: ChannelChange) -> Result<(), ControlError> {
        self.reclaim();
        let slot = self.channel(id)?.slot;
        self.send(Command::Channel { slot, change })
    }

    fn change_bus(&mut self, id: BusId, change: BusChange) -> Result<(), ControlError> {
        self.reclaim();
        let slot = self.bus(id)?.slot;
        self.send(Command::Bus { slot, change })
    }

    fn channel(&self, id: ChannelId) -> Result<&ChannelEntry, ControlError> {
        self.channels
            .get(&id)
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
                Retired::Insert { id, insert } => {
                    self.inserts.remove(&id);
                    drop(insert);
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
