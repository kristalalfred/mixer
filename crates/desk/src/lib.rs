use mixer_engine::{
    BusId, ChannelId, ChannelSpec, Control, ControlError, EngineConfig, Reader, RetimeStatus,
    Writer,
};
use mixer_script::{EngineSettings, Expectation, Metric, Side, Tap};
use std::collections::BTreeMap;
use std::fmt;

pub const PROGRAM: &str = "program";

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

enum Output {
    Program,
    Aux(BusId),
    MixMinus { id: BusId, channel: String },
}

pub struct Desk {
    control: Control,
    channels: BTreeMap<String, ChannelId>,
    outputs: BTreeMap<String, Output>,
}

impl Desk {
    pub fn new(control: Control) -> Self {
        Self {
            control,
            channels: BTreeMap::new(),
            outputs: BTreeMap::from([(PROGRAM.to_string(), Output::Program)]),
        }
    }

    pub fn rate(&self) -> u32 {
        self.control.config().sample_rate
    }

    pub fn block_size(&self) -> usize {
        self.control.config().block_size
    }

    pub fn claim(&self, name: &str) -> Result<()> {
        if self.channels.contains_key(name) || self.outputs.contains_key(name) {
            return error(format!("the name {name} is already taken"));
        }
        Ok(())
    }

    pub fn has_channel(&self, name: &str) -> bool {
        self.channels.contains_key(name)
    }

    pub fn has_output(&self, name: &str) -> bool {
        self.outputs.contains_key(name)
    }

    pub fn channel_names(&self) -> Vec<String> {
        self.channels.keys().cloned().collect()
    }

    pub fn output_names(&self) -> Vec<String> {
        self.outputs.keys().cloned().collect()
    }

    pub fn add_channel(&mut self, name: &str, spec: ChannelSpec) -> Result<Writer> {
        self.claim(name)?;
        let (id, writer) = self.control.add_channel(spec)?;
        self.channels.insert(name.to_string(), id);
        Ok(writer)
    }

    pub fn add_aux(&mut self, name: &str) -> Result<Reader> {
        self.claim(name)?;
        let (id, reader) = self.control.add_aux()?;
        self.outputs.insert(name.to_string(), Output::Aux(id));
        Ok(reader)
    }

    pub fn add_mix_minus(&mut self, channel: &str, name: &str) -> Result<Reader> {
        self.claim(name)?;
        let channel_id = self.channel(channel)?;
        let (id, reader) = self.control.add_mix_minus(channel_id)?;
        let output = Output::MixMinus {
            id,
            channel: channel.to_string(),
        };
        self.outputs.insert(name.to_string(), output);
        Ok(reader)
    }

    pub fn remove(&mut self, name: &str) -> Result<Vec<String>> {
        if let Some(id) = self.channels.get(name) {
            self.control.remove_channel(*id)?;
            self.channels.remove(name);
            let returns: Vec<String> = self
                .outputs
                .iter()
                .filter(|(_, output)| {
                    matches!(output, Output::MixMinus { channel, .. } if channel == name)
                })
                .map(|(name, _)| name.clone())
                .collect();
            for output in &returns {
                self.outputs.remove(output);
            }
            return Ok(returns);
        }
        let id = match self.output(name)? {
            Output::Program => return error("program cannot be removed"),
            Output::Aux(id) | Output::MixMinus { id, .. } => *id,
        };
        self.control.remove_bus(id)?;
        self.outputs.remove(name);
        Ok(vec![name.to_string()])
    }

    pub fn trim(&mut self, channel: &str, db: f32) -> Result<()> {
        let id = self.channel(channel)?;
        Ok(self.control.set_trim(id, db)?)
    }

    pub fn pan(&mut self, channel: &str, pan: f32) -> Result<()> {
        let id = self.channel(channel)?;
        Ok(self.control.set_pan(id, pan)?)
    }

    pub fn program(&mut self, channel: &str, assigned: bool) -> Result<()> {
        let id = self.channel(channel)?;
        Ok(self.control.set_program(id, assigned)?)
    }

    pub fn send(&mut self, channel: &str, aux: &str, db: f32, tap: Tap) -> Result<()> {
        let channel = self.channel(channel)?;
        let Output::Aux(bus) = *self.output(aux)? else {
            return error(format!("{aux} is not an aux"));
        };
        let tap = match tap {
            Tap::Pre => mixer_engine::Tap::PreFader,
            Tap::Post => mixer_engine::Tap::PostFader,
        };
        Ok(self.control.set_send(channel, bus, db, tap)?)
    }

    pub fn fader(&mut self, target: &str, db: f32) -> Result<()> {
        if let Some(id) = self.channels.get(target) {
            return Ok(self.control.set_fader(*id, db)?);
        }
        match *self.output(target)? {
            Output::Program => self.control.set_program_fader(db)?,
            Output::Aux(id) | Output::MixMinus { id, .. } => self.control.set_bus_fader(id, db)?,
        }
        Ok(())
    }

    pub fn mute(&mut self, target: &str, muted: bool) -> Result<()> {
        if let Some(id) = self.channels.get(target) {
            return Ok(self.control.set_mute(*id, muted)?);
        }
        match *self.output(target)? {
            Output::Program => self.control.set_program_mute(muted)?,
            Output::Aux(id) | Output::MixMinus { id, .. } => {
                self.control.set_bus_mute(id, muted)?
            }
        }
        Ok(())
    }

    pub fn input_status(&mut self, channel: &str) -> Result<RetimeStatus> {
        let id = self.channel(channel)?;
        Ok(self.control.channel_meter(id)?.input)
    }

    pub fn output_peak_dbfs(&mut self, output: &str) -> Result<[f32; 2]> {
        Ok(match *self.output(output)? {
            Output::Program => self.control.program_meter().peak_dbfs,
            Output::Aux(id) | Output::MixMinus { id, .. } => self.control.bus_meter(id)?.peak_dbfs,
        })
    }

    // Claude: covers what the engine meters by itself; the host measures the rest
    // from what it hears, which differs between a simulation and real devices.
    pub fn measure(&mut self, expectation: &Expectation) -> Result<Option<f64>> {
        let target = expectation.target.as_str();
        Ok(Some(match expectation.metric {
            Metric::Peak | Metric::Rms | Metric::Tone(_) => return Ok(None),
            Metric::Dropped => match *self.output(target)? {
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
                let loudness = self.control.program_meter().loudness;
                match expectation.metric {
                    Metric::Momentary => loudness.momentary_lufs,
                    Metric::ShortTerm => loudness.short_term_lufs,
                    Metric::Integrated => loudness.integrated_lufs,
                    _ => loudness.max_true_peak_dbtp,
                }
            }
            Metric::InputPeak => {
                let id = self.channel(target)?;
                let peak = self.control.channel_meter(id)?.peak_dbfs;
                pick(expectation.side, peak) as f64
            }
            Metric::Correction | Metric::Buffered | Metric::Underruns | Metric::Resyncs => {
                if !self.channels.contains_key(target) {
                    return Ok(None);
                }
                retime_metric(expectation.metric, &self.input_status(target)?)
            }
        }))
    }

    pub fn channel_line(&mut self, name: &str) -> Result<String> {
        let id = self.channel(name)?;
        let meter = self.control.channel_meter(id)?;
        Ok(format!(
            "{name:<14} input-peak {:>6} dBFS  {}",
            show(meter.peak_dbfs[0].max(meter.peak_dbfs[1]) as f64),
            retime_line(&meter.input),
        ))
    }

    pub fn loudness_line(&mut self) -> String {
        let loudness = self.control.program_meter().loudness;
        format!(
            "{:<14} momentary {} LUFS  short-term {} LUFS  integrated {} LUFS  true-peak {} dBTP",
            "",
            show(loudness.momentary_lufs),
            show(loudness.short_term_lufs),
            show(loudness.integrated_lufs),
            show(loudness.max_true_peak_dbtp),
        )
    }

    fn channel(&self, name: &str) -> Result<ChannelId> {
        self.channels
            .get(name)
            .copied()
            .ok_or_else(|| DeskError(format!("no channel named {name}")))
    }

    fn output(&self, name: &str) -> Result<&Output> {
        self.outputs
            .get(name)
            .ok_or_else(|| DeskError(format!("no output named {name}")))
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
