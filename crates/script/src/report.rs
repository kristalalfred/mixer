use crate::{EngineSettings, Expectation, Metric, Side};
use mixer_desk::{Desk, DeskError, EngineConfig, PROGRAM, RetimeStatus, Scene};
use std::fmt;
use std::path::Path;

#[derive(Debug, PartialEq)]
pub enum Report {
    Text(String),
    Check { passed: bool, text: String },
}

#[derive(Debug)]
pub struct ScriptError(String);

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ScriptError {}

impl From<DeskError> for ScriptError {
    fn from(error: DeskError) -> Self {
        ScriptError(error.to_string())
    }
}

impl From<mixer_desk::ControlError> for ScriptError {
    fn from(error: mixer_desk::ControlError) -> Self {
        ScriptError(error.to_string())
    }
}

impl From<String> for ScriptError {
    fn from(message: String) -> Self {
        ScriptError(message)
    }
}

pub type Result<T> = std::result::Result<T, ScriptError>;

pub fn error<T>(message: impl Into<String>) -> Result<T> {
    Err(ScriptError(message.into()))
}

pub fn save(desk: &Desk, path: &Path) -> Result<()> {
    let json = serde_json::to_string_pretty(&desk.scene()).expect("a scene always serializes");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot save {}: {error}", path.display()))?;
    }
    std::fs::write(path, json + "\n")
        .map_err(|error| format!("cannot save {}: {error}", path.display()))?;
    Ok(())
}

pub fn recall(desk: &mut Desk, path: &Path) -> Result<Option<Report>> {
    let json = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot recall {}: {error}", path.display()))?;
    let scene: Scene = serde_json::from_str(&json)
        .map_err(|error| format!("cannot read the scene in {}: {error}", path.display()))?;
    let skipped: Vec<String> = desk
        .recall(&scene)
        .iter()
        .map(|problem| format!("skipped: {problem}"))
        .collect();
    Ok((!skipped.is_empty()).then(|| Report::Text(skipped.join("\n"))))
}

// Claude: covers what the engine meters by itself; the host measures the rest
// from what it hears, which differs between a simulation and real devices.
pub fn measure(desk: &mut Desk, expectation: &Expectation) -> Result<Option<f64>> {
    let target = expectation.target.as_str();
    Ok(Some(match expectation.metric {
        Metric::Peak | Metric::Rms | Metric::Tone(_) => return Ok(None),
        Metric::Dropped => desk.output_dropped_frames(target)? as f64,
        Metric::Momentary | Metric::ShortTerm | Metric::Integrated | Metric::TruePeak => {
            if target != PROGRAM {
                return error(format!(
                    "{} is only measured on program",
                    expectation.metric
                ));
            }
            let loudness = desk.loudness();
            match expectation.metric {
                Metric::Momentary => loudness.momentary_lufs,
                Metric::ShortTerm => loudness.short_term_lufs,
                Metric::Integrated => loudness.integrated_lufs,
                _ => loudness.max_true_peak_dbtp,
            }
        }
        Metric::InputPeak => pick(expectation.side, desk.channel_peak_dbfs(target)?) as f64,
        Metric::Correction | Metric::Buffered | Metric::Underruns | Metric::Resyncs => {
            if !desk.has_channel(target) {
                return Ok(None);
            }
            retime_metric(expectation.metric, &desk.input_status(target)?)
        }
    }))
}

pub fn check(expectation: &Expectation, actual: f64) -> Report {
    Report::Check {
        passed: expectation.comparison.holds(actual),
        text: format!("{expectation} (got {})", show(actual)),
    }
}

pub fn pick(side: Side, levels: [f32; 2]) -> f32 {
    match side {
        Side::Both => levels[0].max(levels[1]),
        Side::Left => levels[0],
        Side::Right => levels[1],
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

pub fn channel_line(desk: &mut Desk, name: &str) -> Result<String> {
    let peak = desk.channel_peak_dbfs(name)?;
    let input = desk.input_status(name)?;
    Ok(format!(
        "{name:<14} input-peak {:>6} dBFS  {}",
        show(peak[0].max(peak[1]) as f64),
        retime_line(&input),
    ))
}

pub fn insert_line(desk: &mut Desk, channel: &str) -> Result<Option<String>> {
    let inserts: Vec<String> = desk
        .inserts(channel)?
        .into_iter()
        .map(|insert| match insert.failure {
            None => format!("{} ({})", insert.name, insert.label),
            Some(failure) => format!("{} ({}, {failure})", insert.name, insert.label),
        })
        .collect();
    if inserts.is_empty() {
        return Ok(None);
    }
    let latency_ms = desk.channel_latency_frames(channel)? as f64 * 1000.0 / desk.rate() as f64;
    Ok(Some(format!(
        "{:<14} inserts {}  latency {latency_ms:.1} ms",
        "",
        inserts.join(", ")
    )))
}

pub fn loudness_line(desk: &mut Desk) -> String {
    let loudness = desk.loudness();
    format!(
        "{:<14} momentary {} LUFS  short-term {} LUFS  integrated {} LUFS  true-peak {} dBTP",
        "",
        show(loudness.momentary_lufs),
        show(loudness.short_term_lufs),
        show(loudness.integrated_lufs),
        show(loudness.max_true_peak_dbtp),
    )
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

pub fn show(value: f64) -> String {
    if value == f64::NEG_INFINITY {
        "-inf".to_string()
    } else {
        format!("{value:.1}")
    }
}
