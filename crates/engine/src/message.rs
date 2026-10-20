use crate::bus::Bus;
use crate::channel::{Channel, Tap};

pub(crate) enum Command {
    InsertChannel {
        slot: usize,
        channel: Box<Channel>,
    },
    RemoveChannel {
        slot: usize,
    },
    InsertBus {
        slot: usize,
        bus: Box<Bus>,
    },
    RemoveBus {
        slot: usize,
    },
    Channel {
        slot: usize,
        change: ChannelChange,
    },
    Send {
        channel: usize,
        bus: usize,
        gain: f32,
        tap: Tap,
    },
    Bus {
        slot: usize,
        change: BusChange,
    },
    Program(BusChange),
}

pub(crate) enum ChannelChange {
    Trim(f32),
    Fader(f32),
    Mute(bool),
    Pan(f32),
    Program(bool),
}

pub(crate) enum BusChange {
    Fader(f32),
    Mute(bool),
}

pub(crate) enum Retired {
    Channel { slot: usize, channel: Box<Channel> },
    Bus { slot: usize, bus: Box<Bus> },
}
