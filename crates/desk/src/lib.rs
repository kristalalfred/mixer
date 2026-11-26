mod companions;
#[cfg(feature = "clap")]
mod plugin;
mod scene;
mod state;

use companions::Companions;
use mixer_engine::{BusId, ChannelId, Control};
use std::error::Error;
use std::fmt;
use std::io::Write;
use std::time::Duration;

pub use mixer_engine::{
    ChannelSpec, ControlError, Engine, EngineConfig, Feed, INPUT_LATENCY, Insert, InsertSpec,
    Layout, Loudness, Reader, RetimeStatus, Tap, Writer,
};

pub use scene::{ChannelScene, InsertScene, OutputScene, Scene};
pub use state::{Change, ChannelState, OutputKind, OutputState, ParamState, SendState, Snapshot};

pub type SendDesk = Desk<dyn InsertControl + Send>;

impl<K: InsertControl + 'static> From<K> for Box<dyn InsertControl> {
    fn from(control: K) -> Self {
        Box::new(control)
    }
}

impl<K: InsertControl + Send + 'static> From<K> for Box<dyn InsertControl + Send> {
    fn from(control: K) -> Self {
        Box::new(control)
    }
}

pub type BoxError = Box<dyn Error + Send + Sync>;

// Claude: the control-thread half of an insert, kept by the desk until the engine
// has handed the processing half back and Control has dropped it.
pub trait InsertControl {
    fn label(&self) -> &str;

    fn set(&mut self, param: &str, value: &str) -> std::result::Result<(), BoxError>;

    fn poll(&mut self) {}

    fn failure(&self) -> Option<String> {
        None
    }
}

pub const PROGRAM: &str = "program";
const RELEASE_PATIENCE: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum DeskError {
    NameTaken(String),
    NoChannel(String),
    NoOutput(String),
    NoInsert(String),
    NotAnAux(String),
    ProgramIsPermanent,
    NoInsertRoom(String),
    Engine(ControlError),
    Insert(BoxError),
}

impl fmt::Display for DeskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeskError::NameTaken(name) => write!(f, "the name {name} is already taken"),
            DeskError::NoChannel(name) => write!(f, "no channel named {name}"),
            DeskError::NoOutput(name) => write!(f, "no output named {name}"),
            DeskError::NoInsert(name) => write!(f, "no insert named {name}"),
            DeskError::NotAnAux(name) => write!(f, "{name} is not an aux"),
            DeskError::ProgramIsPermanent => write!(f, "program cannot be removed"),
            DeskError::NoInsertRoom(channel) => {
                write!(f, "{channel} has no room for another insert")
            }
            DeskError::Engine(error) => error.fmt(f),
            DeskError::Insert(error) => error.fmt(f),
        }
    }
}

impl Error for DeskError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            DeskError::Engine(error) => Some(error),
            DeskError::Insert(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

impl From<ControlError> for DeskError {
    fn from(error: ControlError) -> Self {
        DeskError::Engine(error)
    }
}

pub type Result<T> = std::result::Result<T, DeskError>;

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct InsertView {
    pub name: String,
    pub label: String,
    pub params: Vec<ParamState>,
    pub failure: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChannelSettings {
    #[serde(deserialize_with = "state::level")]
    pub trim_db: f32,
    #[serde(deserialize_with = "state::level")]
    pub fader_db: f32,
    pub muted: bool,
    pub pan: f32,
    pub program: bool,
}

impl Default for ChannelSettings {
    fn default() -> Self {
        Self {
            trim_db: 0.0,
            fader_db: 0.0,
            muted: false,
            pan: 0.0,
            program: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BusSettings {
    #[serde(deserialize_with = "state::level")]
    pub fader_db: f32,
    pub muted: bool,
}

enum Output {
    Program,
    Aux(BusId),
    MixMinus { id: BusId, channel: String },
}

struct ChannelEntry {
    name: String,
    id: ChannelId,
    settings: ChannelSettings,
    sends: Vec<SendState>,
}

struct OutputEntry {
    name: String,
    output: Output,
    settings: BusSettings,
}

struct Held<C: ?Sized> {
    control: Box<C>,
    placement: Option<Placement>,
}

struct Placement {
    name: String,
    channel: String,
    params: Vec<ParamState>,
    failure_told: bool,
}

impl<C: ?Sized> Held<C> {
    fn is_named(&self, name: &str) -> bool {
        self.placement
            .as_ref()
            .is_some_and(|placement| placement.name == name)
    }
}

enum Refusal {
    Control(ControlError),
    Insert(BoxError),
}

impl From<ControlError> for Refusal {
    fn from(error: ControlError) -> Self {
        Refusal::Control(error)
    }
}

// Claude: C is what the desk keeps of each insert on its own thread. The default
// takes any insert, CLAP plugins included, which must stay on the thread that
// opened them; a SendDesk only takes inserts that may move, so it can be shared.
pub struct Desk<C: ?Sized + InsertControl = dyn InsertControl> {
    control: Control,
    channels: Vec<ChannelEntry>,
    outputs: Vec<OutputEntry>,
    inserts: Companions<Held<C>>,
}

impl<C: ?Sized + InsertControl> Desk<C> {
    pub fn create(config: EngineConfig) -> Result<(Self, Engine, Reader)> {
        let (engine, control, program) = mixer_engine::new(config)?;
        Ok((Desk::new(control), engine, program))
    }

    pub fn new(control: Control) -> Self {
        Self {
            control,
            channels: Vec::new(),
            outputs: vec![OutputEntry {
                name: PROGRAM.to_string(),
                output: Output::Program,
                settings: BusSettings::default(),
            }],
            inserts: Companions::new(),
        }
    }

    pub fn rate(&self) -> u32 {
        self.control.config().sample_rate
    }

    pub fn block_size(&self) -> usize {
        self.control.config().block_size
    }

    pub fn claim(&self, name: &str) -> Result<()> {
        if self.has_channel(name) || self.has_output(name) || self.has_insert(name) {
            return Err(DeskError::NameTaken(name.to_string()));
        }
        Ok(())
    }

    pub fn has_channel(&self, name: &str) -> bool {
        self.channels.iter().any(|entry| entry.name == name)
    }

    pub fn has_output(&self, name: &str) -> bool {
        self.outputs.iter().any(|entry| entry.name == name)
    }

    pub fn has_insert(&self, name: &str) -> bool {
        self.inserts.iter().any(|(_, held)| held.is_named(name))
    }

    pub fn held_inserts(&self) -> usize {
        self.inserts.len()
    }

    pub fn channel_names(&self) -> Vec<String> {
        self.channels
            .iter()
            .map(|entry| entry.name.clone())
            .collect()
    }

    pub fn output_names(&self) -> Vec<String> {
        self.outputs
            .iter()
            .map(|entry| entry.name.clone())
            .collect()
    }

    pub fn channel_settings(&self, name: &str) -> Result<ChannelSettings> {
        Ok(self.channel(name)?.settings)
    }

    pub fn output_settings(&self, name: &str) -> Result<BusSettings> {
        Ok(self.output(name)?.settings)
    }

    pub fn add_channel(&mut self, name: &str, spec: ChannelSpec) -> Result<Writer> {
        self.claim(name)?;
        let (id, writer) = self.control.add_channel(spec)?;
        self.channels.push(ChannelEntry {
            name: name.to_string(),
            id,
            settings: ChannelSettings::default(),
            sends: Vec::new(),
        });
        Ok(writer)
    }

    pub fn add_aux(&mut self, name: &str) -> Result<Reader> {
        self.claim(name)?;
        let (id, reader) = self.control.add_aux()?;
        self.add_output(name, Output::Aux(id));
        Ok(reader)
    }

    pub fn add_mix_minus(&mut self, channel: &str, name: &str) -> Result<Reader> {
        self.claim(name)?;
        let channel_id = self.channel(channel)?.id;
        let (id, reader) = self.control.add_mix_minus(channel_id)?;
        let output = Output::MixMinus {
            id,
            channel: channel.to_string(),
        };
        self.add_output(name, output);
        Ok(reader)
    }

    pub fn add_insert<K, I, E>(
        &mut self,
        channel: &str,
        name: &str,
        build: impl FnOnce(&InsertSpec) -> std::result::Result<(K, I), E>,
    ) -> Result<()>
    where
        Box<C>: From<K>,
        I: Insert + 'static,
        E: Into<BoxError>,
    {
        self.claim(name)?;
        let channel_id = self.channel(channel)?.id;
        let mut built = None;
        let id = self
            .control
            .add_insert(channel_id, |spec| -> std::result::Result<_, Refusal> {
                let (control, insert) =
                    build(spec).map_err(|error| Refusal::Insert(error.into()))?;
                built = Some(control);
                Ok(insert)
            })
            .map_err(|refusal| match refusal {
                Refusal::Control(ControlError::NoFreeInsertSlot(_)) => {
                    DeskError::NoInsertRoom(channel.to_string())
                }
                Refusal::Control(error) => error.into(),
                Refusal::Insert(error) => DeskError::Insert(error),
            })?;
        let control = built.expect("the insert was built along with its control");
        self.inserts.hold(
            id,
            Held {
                control: Box::from(control),
                placement: Some(Placement {
                    name: name.to_string(),
                    channel: channel.to_string(),
                    params: Vec::new(),
                    failure_told: false,
                }),
            },
        );
        Ok(())
    }

    pub fn set_param(&mut self, insert: &str, param: &str, value: &str) -> Result<()> {
        let (_, held) = self
            .inserts
            .iter_mut()
            .find(|(_, held)| held.is_named(insert))
            .ok_or_else(|| DeskError::NoInsert(insert.to_string()))?;
        held.control.set(param, value).map_err(DeskError::Insert)?;
        let params = &mut held
            .placement
            .as_mut()
            .expect("a named insert is placed")
            .params;
        let state = ParamState {
            param: param.to_string(),
            value: value.to_string(),
        };
        match params.iter_mut().find(|held| held.param == param) {
            Some(existing) => *existing = state,
            None => params.push(state),
        }
        Ok(())
    }

    pub fn maintain(&mut self) -> Vec<String> {
        self.inserts.reclaim(&mut self.control);
        let mut notices = Vec::new();
        for (_, held) in self.inserts.iter_mut() {
            held.control.poll();
            if let Some(placement) = &mut held.placement
                && !placement.failure_told
                && let Some(failure) = held.control.failure()
            {
                placement.failure_told = true;
                notices.push(format!(
                    "{} on {} is silent: {} {failure}",
                    placement.name,
                    placement.channel,
                    held.control.label()
                ));
            }
        }
        notices
    }

    pub fn remove(&mut self, name: &str) -> Result<Vec<String>> {
        if let Some((id, held)) = self
            .inserts
            .iter_mut()
            .find(|(_, held)| held.is_named(name))
        {
            self.control.remove_insert(id)?;
            held.placement = None;
            return Ok(Vec::new());
        }
        if let Some(index) = self.channels.iter().position(|entry| entry.name == name) {
            self.control.remove_channel(self.channels[index].id)?;
            self.channels.remove(index);
            for (_, held) in self.inserts.iter_mut() {
                if held
                    .placement
                    .as_ref()
                    .is_some_and(|placement| placement.channel == name)
                {
                    held.placement = None;
                }
            }
            let returns: Vec<String> = self
                .outputs
                .iter()
                .filter(|entry| {
                    matches!(&entry.output, Output::MixMinus { channel, .. } if channel == name)
                })
                .map(|entry| entry.name.clone())
                .collect();
            self.outputs.retain(|entry| !returns.contains(&entry.name));
            return Ok(returns);
        }
        let id = match self.output(name)?.output {
            Output::Program => return Err(DeskError::ProgramIsPermanent),
            Output::Aux(id) | Output::MixMinus { id, .. } => id,
        };
        self.control.remove_bus(id)?;
        self.outputs.retain(|entry| entry.name != name);
        for channel in &mut self.channels {
            channel.sends.retain(|send| send.aux != name);
        }
        Ok(vec![name.to_string()])
    }

    pub fn trim(&mut self, channel: &str, db: f32) -> Result<()> {
        let id = self.channel(channel)?.id;
        self.control.set_trim(id, db)?;
        self.channel_mut(channel).settings.trim_db = db;
        Ok(())
    }

    pub fn pan(&mut self, channel: &str, pan: f32) -> Result<()> {
        let id = self.channel(channel)?.id;
        self.control.set_pan(id, pan)?;
        self.channel_mut(channel).settings.pan = pan.clamp(-1.0, 1.0);
        Ok(())
    }

    pub fn program(&mut self, channel: &str, assigned: bool) -> Result<()> {
        let id = self.channel(channel)?.id;
        self.control.set_program(id, assigned)?;
        self.channel_mut(channel).settings.program = assigned;
        Ok(())
    }

    pub fn send(&mut self, channel: &str, aux: &str, db: f32, tap: Tap) -> Result<()> {
        let id = self.channel(channel)?.id;
        let Output::Aux(bus) = self.output(aux)?.output else {
            return Err(DeskError::NotAnAux(aux.to_string()));
        };
        self.control.set_send(id, bus, db, tap)?;
        let sends = &mut self.channel_mut(channel).sends;
        let send = SendState {
            aux: aux.to_string(),
            db,
            tap,
        };
        match sends.iter_mut().find(|send| send.aux == aux) {
            Some(existing) => *existing = send,
            None => sends.push(send),
        }
        Ok(())
    }

    pub fn fader(&mut self, target: &str, db: f32) -> Result<()> {
        if let Ok(channel) = self.channel(target) {
            self.control.set_fader(channel.id, db)?;
            self.channel_mut(target).settings.fader_db = db;
            return Ok(());
        }
        match self.output(target)?.output {
            Output::Program => self.control.set_program_fader(db)?,
            Output::Aux(id) | Output::MixMinus { id, .. } => self.control.set_bus_fader(id, db)?,
        }
        self.output_mut(target).settings.fader_db = db;
        Ok(())
    }

    pub fn mute(&mut self, target: &str, muted: bool) -> Result<()> {
        if let Ok(channel) = self.channel(target) {
            self.control.set_mute(channel.id, muted)?;
            self.channel_mut(target).settings.muted = muted;
            return Ok(());
        }
        match self.output(target)?.output {
            Output::Program => self.control.set_program_mute(muted)?,
            Output::Aux(id) | Output::MixMinus { id, .. } => {
                self.control.set_bus_mute(id, muted)?
            }
        }
        self.output_mut(target).settings.muted = muted;
        Ok(())
    }

    pub fn input_status(&mut self, channel: &str) -> Result<RetimeStatus> {
        let id = self.channel(channel)?.id;
        Ok(self.control.channel_meter(id)?.input)
    }

    pub fn channel_peak_dbfs(&mut self, channel: &str) -> Result<[f32; 2]> {
        let id = self.channel(channel)?.id;
        Ok(self.control.channel_meter(id)?.peak_dbfs)
    }

    pub fn output_peak_dbfs(&mut self, output: &str) -> Result<[f32; 2]> {
        Ok(match self.output(output)?.output {
            Output::Program => self.control.program_meter().peak_dbfs,
            Output::Aux(id) | Output::MixMinus { id, .. } => self.control.bus_meter(id)?.peak_dbfs,
        })
    }

    pub fn loudness(&mut self) -> Loudness {
        self.control.program_meter().loudness
    }

    pub fn output_dropped_frames(&mut self, output: &str) -> Result<u64> {
        Ok(match self.output(output)?.output {
            Output::Program => self.control.program_meter().dropped_frames,
            Output::Aux(id) | Output::MixMinus { id, .. } => {
                self.control.bus_meter(id)?.dropped_frames
            }
        })
    }

    pub fn inserts(&self, channel: &str) -> Result<Vec<InsertView>> {
        self.channel(channel)?;
        Ok(self
            .inserts
            .iter()
            .filter_map(|(_, held)| {
                let placement = held.placement.as_ref().filter(|p| p.channel == channel)?;
                Some(InsertView {
                    name: placement.name.clone(),
                    label: held.control.label().to_string(),
                    params: placement.params.clone(),
                    failure: held.control.failure(),
                })
            })
            .collect())
    }

    pub fn channel_latency_frames(&mut self, channel: &str) -> Result<u32> {
        let id = self.channel(channel)?.id;
        Ok(self.control.channel_latency(id)?)
    }

    fn add_output(&mut self, name: &str, output: Output) {
        self.outputs.push(OutputEntry {
            name: name.to_string(),
            output,
            settings: BusSettings::default(),
        });
    }

    fn channel(&self, name: &str) -> Result<&ChannelEntry> {
        self.channels
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| DeskError::NoChannel(name.to_string()))
    }

    fn channel_mut(&mut self, name: &str) -> &mut ChannelEntry {
        self.channels
            .iter_mut()
            .find(|entry| entry.name == name)
            .expect("the caller looked the channel up")
    }

    fn output(&self, name: &str) -> Result<&OutputEntry> {
        self.outputs
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| DeskError::NoOutput(name.to_string()))
    }

    fn output_mut(&mut self, name: &str) -> &mut OutputEntry {
        self.outputs
            .iter_mut()
            .find(|entry| entry.name == name)
            .expect("the caller looked the output up")
    }
}

// Claude: hosts drop the engine, or let it hand back every insert, before the desk.
// Otherwise the desk asks for its inserts back and waits a while; an insert whose
// processing half is still out after that keeps its control half alive for good,
// since a plugin dropped under its processor leaks it.
impl<C: ?Sized + InsertControl> Drop for Desk<C> {
    fn drop(&mut self) {
        for (id, held) in self.inserts.iter_mut() {
            if held.placement.take().is_some() {
                let _ = self.control.remove_insert(id);
            }
        }
        self.inserts
            .settle(&mut self.control, RELEASE_PATIENCE, |held| {
                let _ = writeln!(
                    std::io::stderr(),
                    "warning: {} is still processing in an engine that was not stopped, so it stays loaded",
                    held.control.label()
                );
                std::mem::forget(held);
            });
    }
}
