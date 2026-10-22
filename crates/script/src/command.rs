use crate::Expectation;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Engine(EngineSettings),
    Channel(ChannelDecl),
    Aux(String),
    MixMinus {
        channel: String,
        name: String,
    },
    Remove(String),
    Trim {
        channel: String,
        db: f32,
    },
    Fader {
        target: String,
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
        db: f32,
        tap: Tap,
    },
    Insert {
        channel: String,
        name: String,
        plugin: String,
    },
    Param {
        insert: String,
        param: String,
        value: String,
    },
    Source {
        channel: String,
        change: SourceChange,
    },
    Play(PlayDecl),
    Stop(String),
    Run(Duration),
    Record {
        output: String,
        path: PathBuf,
    },
    Meter(Option<String>),
    Expect(Expectation),
    Echo(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EngineSettings {
    pub rate: Option<u32>,
    pub block: Option<usize>,
    pub channels: Option<usize>,
    pub buses: Option<usize>,
    pub period: Option<Duration>,
    pub clock: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChannelDecl {
    pub name: String,
    pub layout: Layout,
    pub signal: Signal,
    pub rate: Option<u32>,
    pub drift_ppm: f64,
    pub latency: Option<Duration>,
    pub packet: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayDecl {
    pub output: String,
    pub device: Option<String>,
    pub rate: Option<u32>,
    pub drift_ppm: f64,
    pub period: Option<Duration>,
    pub latency: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Mono,
    Stereo,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Signal {
    Tone { hz: f64, dbfs: f32 },
    Wav(PathBuf),
    Silence,
    Device(String),
    App(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tap {
    Pre,
    Post,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SourceChange {
    Stop,
    Start,
    Drift(f64),
    Burst(Duration),
}
