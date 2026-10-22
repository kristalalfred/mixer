mod companions;

use companions::Companions;
use mixer_clap::{ClapError, Plugin};
use mixer_engine::{
    BusId, ChannelId, ChannelSpec, Control, ControlError, EngineConfig, Loudness, Reader,
    RetimeStatus, Writer,
};
use mixer_script::{EngineSettings, Expectation, Metric, Side, Tap};
use std::fmt;
use std::io::Write;
use std::time::Duration;

pub const PROGRAM: &str = "program";
const RELEASE_PATIENCE: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq)]
pub enum Report {
    Text(String),
    Check { passed: bool, text: String },
}

#[derive(Debug)]
pub struct DeskError(String);

impl fmt::Display for DeskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DeskError {}

impl From<ControlError> for DeskError {
    fn from(error: ControlError) -> Self {
        DeskError(error.to_string())
    }
}

impl From<String> for DeskError {
    fn from(message: String) -> Self {
        DeskError(message)
    }
}

pub type Result<T> = std::result::Result<T, DeskError>;

pub fn error<T>(message: impl Into<String>) -> Result<T> {
    Err(DeskError(message.into()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelSettings {
    pub trim_db: f32,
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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BusSettings {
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
}

struct OutputEntry {
    name: String,
    output: Output,
    settings: BusSettings,
}

struct Held {
    plugin: Plugin,
    placement: Option<Placement>,
}

struct Placement {
    name: String,
    channel: String,
    failure_told: bool,
}

impl Held {
    fn is_named(&self, name: &str) -> bool {
        self.placement
            .as_ref()
            .is_some_and(|placement| placement.name == name)
    }
}

enum Refusal {
    Control(ControlError),
    Plugin(ClapError),
}

impl From<ControlError> for Refusal {
    fn from(error: ControlError) -> Self {
        Refusal::Control(error)
    }
}

impl From<ClapError> for Refusal {
    fn from(error: ClapError) -> Self {
        Refusal::Plugin(error)
    }
}

pub struct Desk {
    control: Control,
    channels: Vec<ChannelEntry>,
    outputs: Vec<OutputEntry>,
    plugins: Companions<Held>,
}

impl Desk {
    pub fn new(control: Control) -> Self {
        Self {
            control,
            channels: Vec::new(),
            outputs: vec![OutputEntry {
                name: PROGRAM.to_string(),
                output: Output::Program,
                settings: BusSettings::default(),
            }],
            plugins: Companions::new(),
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
            return error(format!("the name {name} is already taken"));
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
        self.plugins.iter().any(|(_, held)| held.is_named(name))
    }

    pub fn loaded_plugins(&self) -> usize {
        self.plugins.len()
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

    pub fn add_insert(&mut self, channel: &str, name: &str, plugin: &str) -> Result<()> {
        self.claim(name)?;
        let channel_id = self.channel(channel)?.id;
        let mut opened = None;
        let id = self
            .control
            .add_insert(channel_id, |spec| -> std::result::Result<_, Refusal> {
                let mut plugin = Plugin::open(plugin)?;
                let processor = plugin.activate(spec)?;
                opened = Some(plugin);
                Ok(processor)
            })
            .map_err(|refusal| match refusal {
                Refusal::Control(ControlError::NoFreeInsertSlot(_)) => {
                    DeskError(format!("{channel} has no room for another insert"))
                }
                Refusal::Control(error) => error.into(),
                Refusal::Plugin(error) => DeskError(error.to_string()),
            })?;
        let plugin = opened.expect("the insert was built from the opened plugin");
        self.plugins.hold(
            id,
            Held {
                plugin,
                placement: Some(Placement {
                    name: name.to_string(),
                    channel: channel.to_string(),
                    failure_told: false,
                }),
            },
        );
        Ok(())
    }

    pub fn set_param(&mut self, insert: &str, param: &str, value: &str) -> Result<()> {
        let (_, held) = self
            .plugins
            .iter_mut()
            .find(|(_, held)| held.is_named(insert))
            .ok_or_else(|| DeskError(format!("no insert named {insert}")))?;
        held.plugin
            .set(param, value)
            .map_err(|cause| DeskError(cause.to_string()))
    }

    pub fn maintain(&mut self) -> Vec<String> {
        self.plugins.reclaim(&mut self.control);
        let mut notices = Vec::new();
        for (_, held) in self.plugins.iter_mut() {
            held.plugin.poll();
            if let Some(placement) = &mut held.placement
                && !placement.failure_told
                && let Some(failure) = held.plugin.failure()
            {
                placement.failure_told = true;
                notices.push(format!(
                    "{} on {} is silent: {} {failure}",
                    placement.name,
                    placement.channel,
                    held.plugin.name()
                ));
            }
        }
        notices
    }

    pub fn remove(&mut self, name: &str) -> Result<Vec<String>> {
        if let Some((id, held)) = self
            .plugins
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
            for (_, held) in self.plugins.iter_mut() {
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
            Output::Program => return error("program cannot be removed"),
            Output::Aux(id) | Output::MixMinus { id, .. } => id,
        };
        self.control.remove_bus(id)?;
        self.outputs.retain(|entry| entry.name != name);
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
        let channel = self.channel(channel)?.id;
        let Output::Aux(bus) = self.output(aux)?.output else {
            return error(format!("{aux} is not an aux"));
        };
        let tap = match tap {
            Tap::Pre => mixer_engine::Tap::PreFader,
            Tap::Post => mixer_engine::Tap::PostFader,
        };
        Ok(self.control.set_send(channel, bus, db, tap)?)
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

    // Claude: covers what the engine meters by itself; the host measures the rest
    // from what it hears, which differs between a simulation and real devices.
    pub fn measure(&mut self, expectation: &Expectation) -> Result<Option<f64>> {
        let target = expectation.target.as_str();
        Ok(Some(match expectation.metric {
            Metric::Peak | Metric::Rms | Metric::Tone(_) => return Ok(None),
            Metric::Dropped => match self.output(target)?.output {
                Output::Program => self.control.program_meter().dropped_frames as f64,
                Output::Aux(id) | Output::MixMinus { id, .. } => {
                    self.control.bus_meter(id)?.dropped_frames as f64
                }
            },
            Metric::Momentary | Metric::ShortTerm | Metric::Integrated | Metric::TruePeak => {
                if target != PROGRAM {
                    return error(format!(
                        "{} is only measured on program",
                        expectation.metric
                    ));
                }
                let loudness = self.loudness();
                match expectation.metric {
                    Metric::Momentary => loudness.momentary_lufs,
                    Metric::ShortTerm => loudness.short_term_lufs,
                    Metric::Integrated => loudness.integrated_lufs,
                    _ => loudness.max_true_peak_dbtp,
                }
            }
            Metric::InputPeak => pick(expectation.side, self.channel_peak_dbfs(target)?) as f64,
            Metric::Correction | Metric::Buffered | Metric::Underruns | Metric::Resyncs => {
                if !self.has_channel(target) {
                    return Ok(None);
                }
                retime_metric(expectation.metric, &self.input_status(target)?)
            }
        }))
    }

    pub fn channel_line(&mut self, name: &str) -> Result<String> {
        let id = self.channel(name)?.id;
        let meter = self.control.channel_meter(id)?;
        Ok(format!(
            "{name:<14} input-peak {:>6} dBFS  {}",
            show(meter.peak_dbfs[0].max(meter.peak_dbfs[1]) as f64),
            retime_line(&meter.input),
        ))
    }

    pub fn insert_line(&mut self, channel: &str) -> Result<Option<String>> {
        let id = self.channel(channel)?.id;
        let mut inserts = Vec::new();
        for (_, held) in self.plugins.iter() {
            let Some(placement) = held.placement.as_ref().filter(|p| p.channel == channel) else {
                continue;
            };
            let plugin = &held.plugin;
            inserts.push(match plugin.failure() {
                None => format!("{} ({})", placement.name, plugin.name()),
                Some(failure) => format!("{} ({}, {failure})", placement.name, plugin.name()),
            });
        }
        if inserts.is_empty() {
            return Ok(None);
        }
        let latency_ms = self.control.channel_latency(id)? as f64 * 1000.0 / self.rate() as f64;
        Ok(Some(format!(
            "{:<14} inserts {}  latency {latency_ms:.1} ms",
            "",
            inserts.join(", ")
        )))
    }

    pub fn loudness_line(&mut self) -> String {
        let loudness = self.loudness();
        format!(
            "{:<14} momentary {} LUFS  short-term {} LUFS  integrated {} LUFS  true-peak {} dBTP",
            "",
            show(loudness.momentary_lufs),
            show(loudness.short_term_lufs),
            show(loudness.integrated_lufs),
            show(loudness.max_true_peak_dbtp),
        )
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
            .ok_or_else(|| DeskError(format!("no channel named {name}")))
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
            .ok_or_else(|| DeskError(format!("no output named {name}")))
    }

    fn output_mut(&mut self, name: &str) -> &mut OutputEntry {
        self.outputs
            .iter_mut()
            .find(|entry| entry.name == name)
            .expect("the caller looked the output up")
    }
}

// Claude: hosts drop the engine, or let it hand back every insert, before the desk.
// Otherwise the desk asks for its inserts back and waits a while; a plugin whose
// processor is still out after that stays loaded, since dropping it would leak it.
impl Drop for Desk {
    fn drop(&mut self) {
        for (id, held) in self.plugins.iter_mut() {
            if held.placement.take().is_some() {
                let _ = self.control.remove_insert(id);
            }
        }
        self.plugins
            .settle(&mut self.control, RELEASE_PATIENCE, |held| {
                let _ = writeln!(
                    std::io::stderr(),
                    "warning: {} is still processing in an engine that was not stopped, so it stays loaded",
                    held.plugin.name()
                );
                std::mem::forget(held);
            });
    }
}

pub fn retime_metric(metric: Metric, status: &RetimeStatus) -> f64 {
    match metric {
        Metric::Correction => status.correction_ppm as f64,
        Metric::Buffered => status.buffered_ms as f64,
        Metric::Underruns => status.underruns as f64,
        _ => status.resyncs as f64,
    }
}

pub fn retime_line(status: &RetimeStatus) -> String {
    format!(
        "{:<7}  buffered {:5.1} ms  correction {:+7.1} ppm  underruns {}  resyncs {}",
        if status.running { "running" } else { "waiting" },
        status.buffered_ms,
        status.correction_ppm,
        status.underruns,
        status.resyncs,
    )
}

pub fn pick(side: Side, levels: [f32; 2]) -> f32 {
    match side {
        Side::Both => levels[0].max(levels[1]),
        Side::Left => levels[0],
        Side::Right => levels[1],
    }
}

pub fn check(expectation: &Expectation, actual: f64) -> Report {
    Report::Check {
        passed: expectation.comparison.holds(actual),
        text: format!("{expectation} (got {})", show(actual)),
    }
}

pub fn merge(settings: &mut EngineSettings, update: &EngineSettings) {
    settings.rate = update.rate.or(settings.rate);
    settings.block = update.block.or(settings.block);
    settings.channels = update.channels.or(settings.channels);
    settings.buses = update.buses.or(settings.buses);
    settings.period = update.period.or(settings.period);
    settings.clock = update.clock.clone().or(settings.clock.take());
}

pub fn engine_config(settings: &EngineSettings) -> EngineConfig {
    let defaults = EngineConfig::default();
    EngineConfig {
        sample_rate: settings.rate.unwrap_or(defaults.sample_rate),
        block_size: settings.block.unwrap_or(defaults.block_size),
        max_channels: settings.channels.unwrap_or(defaults.max_channels),
        max_buses: settings.buses.unwrap_or(defaults.max_buses),
    }
}

pub fn show(value: f64) -> String {
    if value == f64::NEG_INFINITY {
        "-inf".to_string()
    } else {
        format!("{value:.1}")
    }
}
