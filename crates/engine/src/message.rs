use crate::bus::Bus;
use crate::channel::{Channel, Tap};
use crate::{Insert, InsertId};

pub(crate) enum Command {
    AddChannel {
        slot: usize,
        channel: Box<Channel>,
    },
    RemoveChannel {
        slot: usize,
    },
    AddInsert {
        channel: usize,
        id: InsertId,
        insert: Box<dyn Insert>,
        latency: u32,
    },
    RemoveInsert {
        channel: usize,
        id: InsertId,
    },
    AddBus {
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
    Channel {
        slot: usize,
        channel: Box<Channel>,
    },
    Insert {
        id: InsertId,
        insert: Box<dyn Insert>,
    },
    Bus {
        slot: usize,
        bus: Box<Bus>,
    },
}
