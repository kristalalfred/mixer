use crate::bus::{Bus, BusKind, BusOutput};
use crate::channel::Channel;
use crate::message::{ChannelChange, Command, Retired};
use crate::meters::{BusReading, ChannelReading, MeterFrame};
use crate::{EngineConfig, Insert, InsertId};
use mixer_bridge::Writer;
use mixer_meter::LoudnessMeter;
use rtrb::{Consumer, Producer};
use std::time::Duration;

pub struct Engine {
    block_size: usize,
    commands: Consumer<Command>,
    retired: Producer<Retired>,
    meters: triple_buffer::Input<MeterFrame>,
    channels: Vec<Option<Box<Channel>>>,
    buses: Vec<Option<Box<Bus>>>,
    program_sum: Vec<f32>,
    program_mix: Vec<f32>,
    program: BusOutput,
    loudness: LoudnessMeter,
}

impl Engine {
    pub(crate) fn new(
        config: &EngineConfig,
        commands: Consumer<Command>,
        retired: Producer<Retired>,
        meters: triple_buffer::Input<MeterFrame>,
        program_writer: Writer,
    ) -> Self {
        Self {
            block_size: config.block_size,
            commands,
            retired,
            meters,
            channels: (0..config.max_channels).map(|_| None).collect(),
            buses: (0..config.max_buses).map(|_| None).collect(),
            program_sum: vec![0.0; config.block_size * 2],
            program_mix: vec![0.0; config.block_size * 2],
            program: BusOutput::new(program_writer, config),
            loudness: LoudnessMeter::new(config.sample_rate),
        }
    }

    pub fn block_size(&self) -> usize {
        self.block_size
    }

    pub fn process(&mut self, time: Duration) {
        self.apply_commands();

        for channel in self.channels.iter_mut().flatten() {
            channel.process(time);
        }

        self.program_sum.fill(0.0);
        for channel in self.channels.iter().flatten() {
            for (sum, sample) in self.program_sum.iter_mut().zip(channel.contribution()) {
                *sum += sample;
            }
        }

        for (slot, bus) in self.buses.iter_mut().enumerate() {
            let Some(bus) = bus else { continue };
            match bus.kind {
                BusKind::Aux => {
                    bus.mix.fill(0.0);
                    for channel in self.channels.iter_mut().flatten() {
                        channel.add_send(slot, &mut bus.mix);
                    }
                }
                // Claude: subtracting from the raw program sum, before the program fader,
                // keeps a guest's return independent of program level and makes the
                // subtraction cancel the guest's own signal exactly.
                BusKind::MixMinus { channel_slot } => {
                    bus.mix.copy_from_slice(&self.program_sum);
                    if let Some(channel) = &self.channels[channel_slot] {
                        for (mix, own) in bus.mix.iter_mut().zip(channel.contribution()) {
                            *mix -= own;
                        }
                    }
                }
            }
            bus.output.finish(&mut bus.mix, time);
        }

        self.program_mix.copy_from_slice(&self.program_sum);
        self.program.finish(&mut self.program_mix, time);
        self.loudness.process(&self.program_mix);

        self.publish_meters();
        self.hand_back_finished();
    }

    fn apply_commands(&mut self) {
        while let Ok(command) = self.commands.pop() {
            match command {
                Command::AddChannel { slot, channel } => {
                    debug_assert!(self.channels[slot].is_none());
                    self.channels[slot] = Some(channel);
                }
                Command::RemoveChannel { slot } => {
                    if let Some(channel) = &mut self.channels[slot] {
                        channel.remove();
                    }
                }
                Command::AddInsert {
                    channel,
                    id,
                    insert,
                    latency,
                } => match &mut self.channels[channel] {
                    Some(channel) => channel.inserts_mut().add(id, insert, latency),
                    None => hand_back_insert(&mut self.retired, id, insert),
                },
                Command::RemoveInsert { channel, id } => {
                    if let Some(channel) = &mut self.channels[channel] {
                        channel.inserts_mut().remove(id);
                    }
                }
                Command::AddBus { slot, bus } => {
                    debug_assert!(self.buses[slot].is_none());
                    for channel in self.channels.iter_mut().flatten() {
                        channel.clear_send(slot);
                    }
                    self.buses[slot] = Some(bus);
                }
                Command::RemoveBus { slot } => {
                    if let Some(bus) = self.buses[slot].take() {
                        hand_back(&mut self.retired, Retired::Bus { slot, bus });
                    }
                }
                Command::Channel { slot, change } => {
                    if let Some(channel) = &mut self.channels[slot] {
                        match change {
                            ChannelChange::Trim(gain) => channel.set_trim(gain),
                            ChannelChange::Fader(gain) => channel.strip_mut().set_fader(gain),
                            ChannelChange::Mute(muted) => channel.strip_mut().set_mute(muted),
                            ChannelChange::Pan(pan) => channel.strip_mut().set_pan(pan),
                            ChannelChange::Program(assigned) => channel.set_program(assigned),
                        }
                    }
                }
                Command::Send {
                    channel,
                    bus,
                    gain,
                    tap,
                } => {
                    if let Some(channel) = &mut self.channels[channel] {
                        channel.send_mut(bus).set(gain, tap);
                    }
                }
                Command::Bus { slot, change } => {
                    if let Some(bus) = &mut self.buses[slot] {
                        bus.output.apply(change);
                    }
                }
                Command::Program(change) => self.program.apply(change),
            }
        }
    }

    fn publish_meters(&mut self) {
        let frame = self.meters.input_buffer_mut();
        for (reading, channel) in frame.channels.iter_mut().zip(&self.channels) {
            *reading = match channel {
                Some(channel) => ChannelReading {
                    peak: channel.peak(),
                    input: channel.input().status(),
                },
                None => ChannelReading::default(),
            };
        }
        for (reading, bus) in frame.buses.iter_mut().zip(&self.buses) {
            *reading = match bus {
                Some(bus) => BusReading {
                    peak: bus.output.peak(),
                    dropped_frames: bus.output.dropped_frames(),
                },
                None => BusReading::default(),
            };
        }
        frame.program = BusReading {
            peak: self.program.peak(),
            dropped_frames: self.program.dropped_frames(),
        };
        frame.loudness = self.loudness.reading();
        self.meters.publish();
    }

    fn hand_back_finished(&mut self) {
        for (slot, entry) in self.channels.iter_mut().enumerate() {
            let Some(channel) = entry else { continue };
            while let Some((id, insert)) = channel.inserts_mut().take_finished() {
                hand_back_insert(&mut self.retired, id, insert);
            }
            if channel.is_removed()
                && let Some(mut channel) = entry.take()
            {
                for (id, insert) in channel.inserts_mut().take_all() {
                    hand_back_insert(&mut self.retired, id, insert);
                }
                hand_back(&mut self.retired, Retired::Channel { slot, channel });
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        while let Ok(command) = self.commands.pop() {
            if let Command::AddInsert { id, insert, .. } = command {
                hand_back_insert(&mut self.retired, id, insert);
            }
        }
        for channel in self.channels.iter_mut().flatten() {
            for (id, insert) in channel.inserts_mut().take_all() {
                hand_back_insert(&mut self.retired, id, insert);
            }
        }
    }
}

fn hand_back_insert(retired: &mut Producer<Retired>, id: InsertId, mut insert: Box<dyn Insert>) {
    insert.retire();
    hand_back(retired, Retired::Insert { id, insert });
}

fn hand_back(retired: &mut Producer<Retired>, object: Retired) {
    let pushed = retired.push(object);
    debug_assert!(pushed.is_ok(), "the retired queue has room for every slot");
}
