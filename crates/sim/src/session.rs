use crate::capture::{Capture, Recording};
use crate::feed::{Feed, Signal};
use crate::wav;
use mixer_engine::{BusId, ChannelId, ChannelSpec, Control, Engine, EngineConfig};
use mixer_script::{
    ChannelDecl, Command, EngineSettings, Expectation, Layout, Metric, Side, SourceChange, Tap,
};
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::path::PathBuf;
use std::time::Duration;

const PROGRAM: &str = "program";

#[derive(Debug)]
pub struct SessionError(String);

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SessionError {}

impl From<mixer_engine::ControlError> for SessionError {
    fn from(error: mixer_engine::ControlError) -> Self {
        SessionError(error.to_string())
    }
}

impl From<String> for SessionError {
    fn from(message: String) -> Self {
        SessionError(message)
    }
}

type Result<T> = std::result::Result<T, SessionError>;

fn error<T>(message: impl Into<String>) -> Result<T> {
    Err(SessionError(message.into()))
}

#[derive(Debug, PartialEq)]
pub enum Report {
    Text(String),
    Check { passed: bool, text: String },
}

#[derive(Default)]
pub struct Session {
    settings: EngineSettings,
    mixer: Option<Mixer>,
    finished: Vec<Recording>,
}

struct Mixer {
    engine: Engine,
    control: Control,
    rate: u32,
    block: usize,
    elapsed_frames: u64,
    channels: BTreeMap<String, ChannelState>,
    outputs: BTreeMap<String, OutputState>,
}

struct ChannelState {
    id: ChannelId,
    feed: Feed,
}

struct OutputState {
    kind: OutputKind,
    capture: Capture,
}

enum OutputKind {
    Program,
    Aux(BusId),
    MixMinus { id: BusId, channel: String },
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn execute(&mut self, command: &Command) -> Result<Option<Report>> {
        match command {
            Command::Engine(settings) => {
                if self.mixer.is_some() {
                    return error("`engine` has to come before anything else");
                }
                merge(&mut self.settings, settings);
            }
            Command::Echo(text) => return Ok(Some(Report::Text(text.clone()))),
            Command::Channel(decl) => self.mixer()?.add_channel(decl)?,
            Command::Aux(name) => {
                let mixer = self.mixer()?;
                mixer.claim(name)?;
                let (id, reader) = mixer.control.add_aux()?;
                mixer.add_output(name, OutputKind::Aux(id), reader);
            }
            Command::MixMinus { channel, name } => {
                let mixer = self.mixer()?;
                mixer.claim(name)?;
                let channel_id = mixer.channel(channel)?.id;
                let (id, reader) = mixer.control.add_mix_minus(channel_id)?;
                let kind = OutputKind::MixMinus {
                    id,
                    channel: channel.clone(),
                };
                mixer.add_output(name, kind, reader);
            }
            Command::Remove(name) => {
                let removed = self.mixer()?.remove(name)?;
                self.finished.extend(removed);
            }
            Command::Trim { channel, db } => {
                let mixer = self.mixer()?;
                let id = mixer.channel(channel)?.id;
                mixer.control.set_trim(id, *db)?;
            }
            Command::Fader { target, db } => self.mixer()?.fader(target, *db)?,
            Command::Mute { target, muted } => self.mixer()?.mute(target, *muted)?,
            Command::Pan { channel, pan } => {
                let mixer = self.mixer()?;
                let id = mixer.channel(channel)?.id;
                mixer.control.set_pan(id, *pan)?;
            }
            Command::Program { channel, assigned } => {
                let mixer = self.mixer()?;
                let id = mixer.channel(channel)?.id;
                mixer.control.set_program(id, *assigned)?;
            }
            Command::Send {
                channel,
                aux,
                db,
                tap,
            } => self.mixer()?.send(channel, aux, *db, *tap)?,
            Command::Source { channel, change } => {
                let feed = &mut self.mixer()?.channel_mut(channel)?.feed;
                match change {
                    SourceChange::Stop => feed.stop(),
                    SourceChange::Start => feed.start(),
                    SourceChange::Drift(ppm) => feed.set_drift(*ppm),
                    SourceChange::Burst(length) => feed.burst(*length),
                }
            }
            Command::Run(length) => self.mixer()?.run(*length),
            Command::Record { output, path } => {
                let replaced = self
                    .mixer()?
                    .output_mut(output)?
                    .capture
                    .record(path.clone());
                self.finished.extend(replaced);
            }
            Command::Meter(name) => {
                return self
                    .mixer()?
                    .meter(name.as_deref())
                    .map(|text| Some(Report::Text(text)));
            }
            Command::Expect(expectation) => {
                let actual = self.mixer()?.measure(expectation)?;
                return Ok(Some(Report::Check {
                    passed: expectation.comparison.holds(actual),
                    text: format!("{expectation} (got {})", show(actual)),
                }));
            }
        }
        Ok(None)
    }

    pub fn finish(&mut self) -> Result<Vec<PathBuf>> {
        let rate = self.rate();
        let mut recordings = std::mem::take(&mut self.finished);
        if let Some(mixer) = &mut self.mixer {
            recordings.extend(
                mixer
                    .outputs
                    .values_mut()
                    .filter_map(|output| output.capture.take_recording()),
            );
        }
        let mut written = Vec::new();
        for recording in recordings {
            wav::write_stereo(&recording.path, rate, &recording.samples)?;
            written.push(recording.path);
        }
        Ok(written)
    }

    fn rate(&self) -> u32 {
        self.mixer
            .as_ref()
            .map_or_else(|| config(&self.settings).sample_rate, |mixer| mixer.rate)
    }

    fn mixer(&mut self) -> Result<&mut Mixer> {
        if self.mixer.is_none() {
            self.mixer = Some(Mixer::new(config(&self.settings))?);
        }
        Ok(self.mixer.as_mut().expect("created above"))
    }
}

impl Mixer {
    fn new(config: EngineConfig) -> Result<Self> {
        let rate = config.sample_rate;
        let block = config.block_size;
        let (engine, control, program) = mixer_engine::new(config)?;
        let mut outputs = BTreeMap::new();
        outputs.insert(
            PROGRAM.to_string(),
            OutputState {
                kind: OutputKind::Program,
                capture: Capture::new(program),
            },
        );
        Ok(Self {
            engine,
            control,
            rate,
            block,
            elapsed_frames: 0,
            channels: BTreeMap::new(),
            outputs,
        })
    }

    fn claim(&self, name: &str) -> Result<()> {
        if self.channels.contains_key(name) || self.outputs.contains_key(name) {
            return error(format!("the name {name} is already taken"));
        }
        Ok(())
    }

    fn add_channel(&mut self, decl: &ChannelDecl) -> Result<()> {
        self.claim(&decl.name)?;
        let channels = match decl.layout {
            Layout::Mono => 1,
            Layout::Stereo => 2,
        };
        let generated_rate = decl.rate.unwrap_or(self.rate);
        let (signal, source_rate) = match &decl.signal {
            mixer_script::Signal::Tone { hz, dbfs } => (
                Signal::Tone {
                    step: std::f64::consts::TAU * hz / generated_rate as f64,
                    amplitude: 10f32.powf(dbfs / 20.0),
                    phase: 0.0,
                },
                generated_rate,
            ),
            mixer_script::Signal::Silence => (Signal::Silence, generated_rate),
            mixer_script::Signal::Wav(_) if decl.rate.is_some() => {
                return error("a wav source plays at the file's own rate");
            }
            mixer_script::Signal::Wav(path) => {
                let file = wav::read(path)?;
                if file.channels as usize != channels {
                    return error(format!(
                        "{} has {} channels but {} is declared with {channels}",
                        path.display(),
                        file.channels,
                        decl.name
                    ));
                }
                (
                    Signal::Recording {
                        samples: file.samples,
                        position: 0,
                    },
                    file.rate,
                )
            }
        };
        let layout = match decl.layout {
            Layout::Mono => mixer_engine::Layout::Mono,
            Layout::Stereo => mixer_engine::Layout::Stereo,
        };
        let mut spec = ChannelSpec::new(layout, source_rate);
        if let Some(latency) = decl.latency {
            spec.latency = latency;
        }
        let (id, writer) = self.control.add_channel(spec)?;
        let feed = Feed::new(
            writer,
            signal,
            source_rate,
            self.rate,
            decl.drift_ppm,
            decl.packet,
        );
        self.channels
            .insert(decl.name.clone(), ChannelState { id, feed });
        Ok(())
    }

    fn add_output(&mut self, name: &str, kind: OutputKind, reader: mixer_engine::Reader) {
        self.outputs.insert(
            name.to_string(),
            OutputState {
                kind,
                capture: Capture::new(reader),
            },
        );
    }

    fn remove(&mut self, name: &str) -> Result<Vec<Recording>> {
        let mut recordings = Vec::new();
        if let Some(channel) = self.channels.get(name) {
            self.control.remove_channel(channel.id)?;
            self.channels.remove(name);
            let returns: Vec<String> = self
                .outputs
                .iter()
                .filter(|(_, output)| {
                    matches!(&output.kind, OutputKind::MixMinus { channel, .. } if channel == name)
                })
                .map(|(name, _)| name.clone())
                .collect();
            for output in returns {
                if let Some(mut output) = self.outputs.remove(&output) {
                    recordings.extend(output.capture.take_recording());
                }
            }
            return Ok(recordings);
        }
        let id = match self.output(name)?.kind {
            OutputKind::Program => return error("program cannot be removed"),
            OutputKind::Aux(id) | OutputKind::MixMinus { id, .. } => id,
        };
        self.control.remove_bus(id)?;
        if let Some(mut output) = self.outputs.remove(name) {
            recordings.extend(output.capture.take_recording());
        }
        Ok(recordings)
    }

    fn send(&mut self, channel: &str, aux: &str, db: f32, tap: Tap) -> Result<()> {
        let channel = self.channel(channel)?.id;
        let OutputKind::Aux(bus) = self.output(aux)?.kind else {
            return error(format!("{aux} is not an aux"));
        };
        let tap = match tap {
            Tap::Pre => mixer_engine::Tap::PreFader,
            Tap::Post => mixer_engine::Tap::PostFader,
        };
        Ok(self.control.set_send(channel, bus, db, tap)?)
    }

    fn fader(&mut self, target: &str, db: f32) -> Result<()> {
        if let Some(channel) = self.channels.get(target) {
            return Ok(self.control.set_fader(channel.id, db)?);
        }
        match self.output(target)?.kind {
            OutputKind::Program => self.control.set_program_fader(db)?,
            OutputKind::Aux(id) | OutputKind::MixMinus { id, .. } => {
                self.control.set_bus_fader(id, db)?
            }
        }
        Ok(())
    }

    fn mute(&mut self, target: &str, muted: bool) -> Result<()> {
        if let Some(channel) = self.channels.get(target) {
            return Ok(self.control.set_mute(channel.id, muted)?);
        }
        match self.output(target)?.kind {
            OutputKind::Program => self.control.set_program_mute(muted)?,
            OutputKind::Aux(id) | OutputKind::MixMinus { id, .. } => {
                self.control.set_bus_mute(id, muted)?
            }
        }
        Ok(())
    }

    fn run(&mut self, length: Duration) {
        let blocks = (length.as_secs_f64() * self.rate as f64 / self.block as f64).round() as usize;
        let mut block = vec![0.0; self.block * 2];
        for output in self.outputs.values_mut() {
            output.capture.start_window();
        }
        for index in 0..blocks {
            let start = self.elapsed_frames + (index * self.block) as u64;
            let end = self.time(start + self.block as u64);
            for channel in self.channels.values_mut() {
                channel.feed.advance(self.block, end);
            }
            self.engine.process(self.time(start));
            for output in self.outputs.values_mut() {
                output.capture.drain(&mut block);
            }
        }
        for output in self.outputs.values_mut() {
            output.capture.end_window(self.rate);
        }
        self.elapsed_frames += (blocks * self.block) as u64;
    }

    fn time(&self, frames: u64) -> Duration {
        Duration::from_secs_f64(frames as f64 / self.rate as f64)
    }

    fn measure(&mut self, expectation: &Expectation) -> Result<f64> {
        let target = expectation.target.as_str();
        let side = expectation.side;
        Ok(match expectation.metric {
            Metric::Peak => self.output(target)?.capture.peak_dbfs(side),
            Metric::Rms => self.output(target)?.capture.rms_dbfs(side),
            Metric::Tone(hz) => self.output(target)?.capture.tone_dbfs(side, hz, self.rate),
            Metric::Dropped => match self.output(target)?.kind {
                OutputKind::Program => self.control.program_meter().dropped_frames as f64,
                OutputKind::Aux(id) | OutputKind::MixMinus { id, .. } => {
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
            Metric::InputPeak
            | Metric::Correction
            | Metric::Buffered
            | Metric::Underruns
            | Metric::Resyncs => {
                let id = self.channel(target)?.id;
                let meter = self.control.channel_meter(id)?;
                match expectation.metric {
                    Metric::InputPeak => match side {
                        Side::Both => meter.peak_dbfs[0].max(meter.peak_dbfs[1]) as f64,
                        Side::Left => meter.peak_dbfs[0] as f64,
                        Side::Right => meter.peak_dbfs[1] as f64,
                    },
                    Metric::Correction => meter.input.correction_ppm as f64,
                    Metric::Buffered => meter.input.buffered_ms as f64,
                    Metric::Underruns => meter.input.underruns as f64,
                    _ => meter.input.resyncs as f64,
                }
            }
        })
    }

    fn meter(&mut self, name: Option<&str>) -> Result<String> {
        let mut text = format!("t={:.3} s", self.elapsed_frames as f64 / self.rate as f64);
        let channels: Vec<String> = match name {
            Some(name) if self.channels.contains_key(name) => vec![name.to_string()],
            Some(name) => {
                self.output(name)?;
                Vec::new()
            }
            None => self.channels.keys().cloned().collect(),
        };
        let outputs: Vec<String> = match name {
            Some(name) if self.outputs.contains_key(name) => vec![name.to_string()],
            Some(_) => Vec::new(),
            None => self.outputs.keys().cloned().collect(),
        };
        for name in channels {
            let meter = self.control.channel_meter(self.channels[&name].id)?;
            let input = meter.input;
            let _ = write!(
                text,
                "\n{name:<14} input-peak {:>6} dBFS  {:<7}  buffered {:5.1} ms  correction {:+7.1} ppm  underruns {}  resyncs {}",
                show(meter.peak_dbfs[0].max(meter.peak_dbfs[1]) as f64),
                if input.running { "running" } else { "waiting" },
                input.buffered_ms,
                input.correction_ppm,
                input.underruns,
                input.resyncs,
            );
        }
        for name in outputs {
            let output = &self.outputs[&name];
            let _ = write!(
                text,
                "\n{name:<14} peak {:>6} dBFS  rms {:>6} dBFS  over the last {:.1} s",
                show(output.capture.peak_dbfs(Side::Both)),
                show(output.capture.rms_dbfs(Side::Both)),
                output.capture.window_seconds(self.rate),
            );
            if let OutputKind::Program = output.kind {
                let loudness = self.control.program_meter().loudness;
                let _ = write!(
                    text,
                    "\n{:<14} momentary {} LUFS  short-term {} LUFS  integrated {} LUFS  true-peak {} dBTP",
                    "",
                    show(loudness.momentary_lufs),
                    show(loudness.short_term_lufs),
                    show(loudness.integrated_lufs),
                    show(loudness.max_true_peak_dbtp),
                );
            }
        }
        Ok(text)
    }

    fn channel(&self, name: &str) -> Result<&ChannelState> {
        self.channels
            .get(name)
            .ok_or_else(|| SessionError(format!("no channel named {name}")))
    }

    fn channel_mut(&mut self, name: &str) -> Result<&mut ChannelState> {
        self.channels
            .get_mut(name)
            .ok_or_else(|| SessionError(format!("no channel named {name}")))
    }

    fn output(&self, name: &str) -> Result<&OutputState> {
        self.outputs
            .get(name)
            .ok_or_else(|| SessionError(format!("no output named {name}")))
    }

    fn output_mut(&mut self, name: &str) -> Result<&mut OutputState> {
        self.outputs
            .get_mut(name)
            .ok_or_else(|| SessionError(format!("no output named {name}")))
    }
}

fn merge(settings: &mut EngineSettings, update: &EngineSettings) {
    settings.rate = update.rate.or(settings.rate);
    settings.block = update.block.or(settings.block);
    settings.channels = update.channels.or(settings.channels);
    settings.buses = update.buses.or(settings.buses);
}

fn config(settings: &EngineSettings) -> EngineConfig {
    let defaults = EngineConfig::default();
    EngineConfig {
        sample_rate: settings.rate.unwrap_or(defaults.sample_rate),
        block_size: settings.block.unwrap_or(defaults.block_size),
        max_channels: settings.channels.unwrap_or(defaults.max_channels),
        max_buses: settings.buses.unwrap_or(defaults.max_buses),
    }
}

fn show(value: f64) -> String {
    if value == f64::NEG_INFINITY {
        "-inf".to_string()
    } else {
        format!("{value:.1}")
    }
}
