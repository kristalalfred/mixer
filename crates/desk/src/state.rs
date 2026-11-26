use crate::{
    BusSettings, ChannelSettings, Desk, InsertControl, InsertView, Loudness, Output, Result,
    RetimeStatus, Tap,
};
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Snapshot {
    pub channels: Vec<ChannelState>,
    pub outputs: Vec<OutputState>,
    pub loudness: Loudness,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelState {
    pub name: String,
    pub settings: ChannelSettings,
    pub sends: Vec<SendState>,
    pub inserts: Vec<InsertView>,
    pub latency_frames: u32,
    pub peak_dbfs: [f32; 2],
    pub input: RetimeStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SendState {
    pub aux: String,
    #[serde(deserialize_with = "level")]
    pub db: f32,
    pub tap: Tap,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamState {
    pub param: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputState {
    pub name: String,
    #[serde(flatten)]
    pub kind: OutputKind,
    pub settings: BusSettings,
    pub peak_dbfs: [f32; 2],
    pub dropped_frames: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OutputKind {
    Program,
    Aux,
    MixMinus { channel: String },
}

// Claude: JSON has no infinities, so a level of -inf travels as null both ways.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Change {
    Trim {
        channel: String,
        #[serde(deserialize_with = "level")]
        db: f32,
    },
    Fader {
        target: String,
        #[serde(deserialize_with = "level")]
        db: f32,
    },
    Mute {
        target: String,
        muted: bool,
    },
    Pan {
        channel: String,
        pan: f32,
    },
    Program {
        channel: String,
        assigned: bool,
    },
    Send {
        channel: String,
        aux: String,
        #[serde(deserialize_with = "level")]
        db: f32,
        tap: Tap,
    },
    Param {
        insert: String,
        param: String,
        value: String,
    },
}

pub(crate) fn level<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<f32, D::Error> {
    Ok(Option::<f32>::deserialize(deserializer)?.unwrap_or(f32::NEG_INFINITY))
}

impl<C: ?Sized + InsertControl> Desk<C> {
    pub fn apply(&mut self, change: &Change) -> Result<()> {
        match change {
            Change::Trim { channel, db } => self.trim(channel, *db),
            Change::Fader { target, db } => self.fader(target, *db),
            Change::Mute { target, muted } => self.mute(target, *muted),
            Change::Pan { channel, pan } => self.pan(channel, *pan),
            Change::Program { channel, assigned } => self.program(channel, *assigned),
            Change::Send {
                channel,
                aux,
                db,
                tap,
            } => self.send(channel, aux, *db, *tap),
            Change::Param {
                insert,
                param,
                value,
            } => self.set_param(insert, param, value),
        }
    }

    pub fn snapshot(&mut self) -> Snapshot {
        let mut channels = Vec::with_capacity(self.channels.len());
        for index in 0..self.channels.len() {
            let name = self.channels[index].name.clone();
            let meter = self
                .control
                .channel_meter(self.channels[index].id)
                .expect("the desk only holds channels the engine knows");
            let latency_frames = self
                .channel_latency_frames(&name)
                .expect("the channel is on the desk");
            let inserts = self.inserts(&name).expect("the channel is on the desk");
            let entry = &self.channels[index];
            channels.push(ChannelState {
                name,
                settings: entry.settings,
                sends: entry.sends.clone(),
                inserts,
                latency_frames,
                peak_dbfs: meter.peak_dbfs,
                input: meter.input,
            });
        }
        let mut outputs = Vec::with_capacity(self.outputs.len());
        for index in 0..self.outputs.len() {
            let name = self.outputs[index].name.clone();
            let peak_dbfs = self
                .output_peak_dbfs(&name)
                .expect("the output is on the desk");
            let dropped_frames = self
                .output_dropped_frames(&name)
                .expect("the output is on the desk");
            let entry = &self.outputs[index];
            outputs.push(OutputState {
                kind: entry.output.kind(),
                name,
                settings: entry.settings,
                peak_dbfs,
                dropped_frames,
            });
        }
        Snapshot {
            channels,
            outputs,
            loudness: self.loudness(),
        }
    }
}

impl Output {
    pub(crate) fn kind(&self) -> OutputKind {
        match self {
            Output::Program => OutputKind::Program,
            Output::Aux(_) => OutputKind::Aux,
            Output::MixMinus { channel, .. } => OutputKind::MixMinus {
                channel: channel.clone(),
            },
        }
    }
}
