use crate::clock;
use crate::devices::{self, Direction};
use crate::driver::Driver;
use crate::generator::Generator;
use crate::processes;
use crate::spaghetti::{self, AppLink};
use crate::stream::{self, Listening, Playing};
use mixer_desk::{BusSettings, ChannelSettings, Desk, PROGRAM};
use mixer_engine::{ChannelSpec, Loudness, Reader, RetimeStatus};
use mixer_script::report::{self, Report, Result, ScriptError, error};
use mixer_script::{
    ChannelDecl, Command, EngineSettings, Expectation, Metric, PlayDecl, Signal, SourceChange,
};
use mixer_signal::Feed;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

const DEVICE_LATENCY: Duration = Duration::from_millis(30);
const GENERATOR_LATENCY: Duration = Duration::from_millis(50);
const APP_DEVICE_PATIENCE: Duration = Duration::from_secs(5);
const SPAGHETTI_DAEMON: &str = "spaghettid";
pub const MAINTENANCE_INTERVAL: Duration = Duration::from_millis(20);

pub struct View {
    pub clock: String,
    pub rate: u32,
    pub channels: Vec<ChannelView>,
    pub outputs: Vec<OutputView>,
    pub loudness: Loudness,
}

pub struct ChannelView {
    pub name: String,
    pub source: String,
    pub settings: ChannelSettings,
    pub peak_dbfs: [f32; 2],
    pub input: RetimeStatus,
}

pub struct OutputView {
    pub name: String,
    pub settings: BusSettings,
    pub peak_dbfs: [f32; 2],
    pub device: Option<String>,
    pub retime: Option<RetimeStatus>,
}

#[derive(Default)]
pub struct LiveSession {
    settings: EngineSettings,
    live: Option<Live>,
}

// Claude: fields drop in order, and the streams have to stop before the desk does,
// because the engine still hands retired channels back to it until then.
struct Live {
    driver: Driver,
    generator: Generator,
    sources: BTreeMap<String, Source>,
    outputs: BTreeMap<String, Output>,
    desk: Desk,
    host: cpal::Host,
    rate: u32,
    started: Instant,
    notices: Vec<String>,
}

enum Source {
    Device {
        _stream: Listening,
        device: String,
    },
    App {
        _stream: Listening,
        link: AppLink,
        app: String,
    },
    Generated {
        label: String,
    },
}

enum Output {
    Idle(Reader),
    Clock(u64),
    Device { playing: Playing, device: String },
    Lost,
}

impl Drop for Live {
    fn drop(&mut self) {
        drop(self.driver.stop());
    }
}

impl LiveSession {
    pub fn new() -> Self {
        spaghetti::release_on_interrupt();
        Self::default()
    }

    pub fn execute(&mut self, command: &Command) -> Result<Option<Report>> {
        match command {
            Command::Engine(settings) => {
                if self.live.is_some() {
                    return error("`engine` has to come before anything else");
                }
                report::merge(&mut self.settings, settings);
            }
            Command::Echo(text) => return Ok(Some(Report::Text(text.clone()))),
            Command::Channel(decl) => self.live()?.add_channel(decl)?,
            Command::Aux(name) => {
                let live = self.live()?;
                let reader = live.desk.add_aux(name)?;
                live.outputs.insert(name.clone(), Output::Idle(reader));
            }
            Command::MixMinus { channel, name } => {
                let live = self.live()?;
                let reader = live.desk.add_mix_minus(channel, name)?;
                live.outputs.insert(name.clone(), Output::Idle(reader));
            }
            Command::Remove(name) => self.live()?.remove(name)?,
            Command::Trim { channel, db } => self.live()?.desk.trim(channel, *db)?,
            Command::Fader { target, db } => self.live()?.desk.fader(target, *db)?,
            Command::Mute { target, muted } => self.live()?.desk.mute(target, *muted)?,
            Command::Pan { channel, pan } => self.live()?.desk.pan(channel, *pan)?,
            Command::Program { channel, assigned } => {
                self.live()?.desk.program(channel, *assigned)?
            }
            Command::Send {
                channel,
                aux,
                db,
                tap,
            } => self.live()?.desk.send(channel, aux, *db, *tap)?,
            Command::Insert {
                channel,
                name,
                plugin,
            } => self.live()?.desk.add_plugin(channel, name, plugin)?,
            Command::Param {
                insert,
                param,
                value,
            } => self.live()?.desk.set_param(insert, param, value)?,
            Command::Source { channel, change } => self.live()?.change_source(channel, change)?,
            Command::Play(decl) => self.live()?.play(decl)?,
            Command::Stop(output) => self.live()?.stop(output)?,
            Command::Run(length) => {
                let live = self.live()?;
                let end = Instant::now() + *length;
                while let Some(left) = end.checked_duration_since(Instant::now()) {
                    std::thread::sleep(left.min(MAINTENANCE_INTERVAL));
                    let notices = live.desk.maintain();
                    live.notices.extend(notices);
                }
            }
            Command::Record { .. } => return error("recording only works in the simulator"),
            Command::Save(path) => report::save(&self.live()?.desk, path)?,
            Command::Recall(path) => return report::recall(&mut self.live()?.desk, path),
            Command::Meter(name) => {
                return self
                    .live()?
                    .meter(name.as_deref())
                    .map(|text| Some(Report::Text(text)));
            }
            Command::Expect(expectation) => {
                let live = self.live()?;
                let actual = match report::measure(&mut live.desk, expectation)? {
                    Some(actual) => actual,
                    None => live.measure(expectation)?,
                };
                return Ok(Some(report::check(expectation, actual)));
            }
        }
        Ok(None)
    }

    pub fn finish(&mut self) {
        self.live = None;
    }

    pub fn maintain(&mut self) -> Vec<String> {
        let Some(live) = &mut self.live else {
            return Vec::new();
        };
        let mut notices = std::mem::take(&mut live.notices);
        notices.extend(live.desk.maintain());
        notices
    }

    pub fn view(&mut self) -> Result<View> {
        self.live()?.view()
    }

    pub fn playing_apps(&mut self) -> Result<Vec<String>> {
        self.live()?.playing_apps()
    }

    pub fn inputs(&mut self) -> Result<Vec<(String, usize)>> {
        let live = self.live()?;
        Ok(devices::inputs(&live.host, &live.app_devices())?)
    }

    pub fn outputs(&mut self) -> Result<Vec<String>> {
        let live = self.live()?;
        Ok(devices::outputs(&live.host, &live.app_devices())?)
    }

    fn live(&mut self) -> Result<&mut Live> {
        if self.live.is_none() {
            self.live = Some(Live::start(&self.settings)?);
        }
        Ok(self.live.as_mut().expect("started above"))
    }
}

impl Live {
    fn start(settings: &EngineSettings) -> Result<Self> {
        let host = cpal::default_host();
        let clock = devices::find(&host, settings.clock.as_deref(), Direction::Output)?;
        let rate = match settings.rate {
            Some(rate) => rate,
            None => {
                use cpal::traits::DeviceTrait;
                clock
                    .default_output_config()
                    .map_err(|cause| ScriptError::from(cause.to_string()))?
                    .sample_rate()
            }
        };
        let mut config = report::engine_config(settings);
        config.sample_rate = rate;
        let (engine, control, program) = mixer_engine::new(config)?;
        let driver = Driver::start(&clock, engine, rate, settings.period)?;
        Ok(Self {
            driver,
            generator: Generator::start(),
            sources: BTreeMap::new(),
            outputs: BTreeMap::from([(PROGRAM.to_string(), Output::Idle(program))]),
            desk: Desk::new(control),
            host,
            rate,
            started: Instant::now(),
            notices: Vec::new(),
        })
    }

    fn add_channel(&mut self, decl: &ChannelDecl) -> Result<()> {
        self.desk.claim(&decl.name)?;
        let source = match &decl.signal {
            Signal::Device(wanted) => {
                only_generators_drift(decl)?;
                let device = devices::find(&self.host, Some(wanted), Direction::Input)?;
                Source::Device {
                    _stream: self.listen(decl, &device)?,
                    device: devices::name(&device),
                }
            }
            Signal::App(wanted) => {
                only_generators_drift(decl)?;
                let (app, pids) = find_app(wanted)?;
                let mut link = AppLink::create_device(&format!("Mixer {}", decl.name))?;
                for pid in pids {
                    link.connect(pid)?;
                }
                let device = devices::find_by_uid(
                    &self.host,
                    &link.device_uid,
                    Direction::Input,
                    APP_DEVICE_PATIENCE,
                )?;
                Source::App {
                    _stream: self.listen(decl, &device)?,
                    link,
                    app,
                }
            }
            Signal::Tone { .. } | Signal::Wav(_) | Signal::Silence => {
                let (signal, rate) = mixer_signal::from_decl(decl, self.rate)?;
                let spec = ChannelSpec::retimed(
                    decl.layout,
                    rate,
                    decl.latency.unwrap_or(GENERATOR_LATENCY),
                );
                let writer = self.desk.add_channel(&decl.name, spec)?;
                let now = clock::now().as_secs_f64();
                let feed = Feed::new(writer, signal, decl.drift_ppm, decl.packet, now);
                self.generator.add(&decl.name, feed);
                Source::Generated {
                    label: generator_label(&decl.signal),
                }
            }
        };
        self.sources.insert(decl.name.clone(), source);
        Ok(())
    }

    fn listen(&mut self, decl: &ChannelDecl, device: &cpal::Device) -> Result<Listening> {
        let (rate, device_channels) = stream::input_config(device)?;
        let spec = ChannelSpec::retimed(decl.layout, rate, decl.latency.unwrap_or(DEVICE_LATENCY));
        let writer = self.desk.add_channel(&decl.name, spec)?;
        match stream::listen(device, writer, device_channels) {
            Ok(listening) => Ok(listening),
            Err(cause) => {
                self.desk.remove(&decl.name)?;
                error(cause)
            }
        }
    }

    // Claude: an app strip's own virtual device is not a source or a destination
    // anyone should pick; played into, it would feed program back into that strip.
    fn app_devices(&self) -> Vec<&str> {
        self.sources
            .values()
            .filter_map(|source| match source {
                Source::App { link, .. } => Some(link.device_uid.as_str()),
                _ => None,
            })
            .collect()
    }

    fn playing_apps(&self) -> Result<Vec<String>> {
        let attached: Vec<&str> = self
            .sources
            .values()
            .filter_map(|source| match source {
                Source::App { app, .. } => Some(app.as_str()),
                _ => None,
            })
            .collect();
        Ok(playing_apps()?
            .into_iter()
            .filter(|name| !attached.contains(&name.as_str()))
            .collect())
    }

    fn remove(&mut self, name: &str) -> Result<()> {
        let outputs = self.desk.remove(name)?;
        if let Some(Source::Generated { .. }) = self.sources.remove(name) {
            self.generator.remove(name);
        }
        for output in outputs {
            if let Some(Output::Clock(id)) = self.outputs.remove(&output) {
                self.driver.remove(id);
            }
        }
        Ok(())
    }

    fn change_source(&mut self, channel: &str, change: &SourceChange) -> Result<()> {
        match self.sources.get(channel) {
            None => error(format!("no channel named {channel}")),
            Some(Source::Device { device: from, .. } | Source::App { app: from, .. }) => {
                error(format!("{channel} plays from {from}, not a generator"))
            }
            Some(Source::Generated { .. }) => {
                self.generator.with(channel, |feed| match change {
                    SourceChange::Stop => feed.stop(),
                    SourceChange::Start => feed.start(),
                    SourceChange::Drift(ppm) => feed.set_drift(*ppm),
                    SourceChange::Burst(length) => feed.burst(*length),
                });
                Ok(())
            }
        }
    }

    fn play(&mut self, decl: &PlayDecl) -> Result<()> {
        if decl.rate.is_some() || decl.drift_ppm != 0.0 || decl.period.is_some() {
            return error("rate, drift and period only apply to simulated devices");
        }
        let name = decl.output.as_str();
        match self.outputs.get(name) {
            None => return error(format!("no output named {name}")),
            Some(Output::Idle(_)) => {}
            Some(Output::Lost) => return error(format!("{name} was lost when it last stopped")),
            Some(_) => return error(format!("{name} is already playing")),
        }
        let device = devices::find(&self.host, decl.device.as_deref(), Direction::Output)?;
        let Some(Output::Idle(reader)) = self.outputs.remove(name) else {
            unreachable!("checked above");
        };
        let (output, outcome) = if self.driver.is(&device) {
            match self.driver.add(reader) {
                Ok(id) => (Output::Clock(id), Ok(())),
                Err(reader) => (
                    Output::Idle(reader),
                    error(format!(
                        "{} has no room for more outputs",
                        self.driver.name()
                    )),
                ),
            }
        } else {
            let latency = decl.latency.unwrap_or(DEVICE_LATENCY);
            match stream::play(&device, reader, latency) {
                Ok(playing) => (
                    Output::Device {
                        playing,
                        device: devices::name(&device),
                    },
                    Ok(()),
                ),
                Err((reader, cause)) => (Output::Idle(reader), error(cause)),
            }
        };
        self.outputs.insert(name.to_string(), output);
        outcome
    }

    fn stop(&mut self, name: &str) -> Result<()> {
        match self.outputs.get(name) {
            None => return error(format!("no output named {name}")),
            Some(Output::Idle(_) | Output::Lost) => return error(format!("{name} is not playing")),
            Some(_) => {}
        }
        let reader = match self.outputs.remove(name) {
            Some(Output::Clock(id)) => self.driver.take(id),
            Some(Output::Device { playing, .. }) => playing.stop(),
            _ => unreachable!("checked above"),
        };
        let Some(reader) = reader else {
            self.outputs.insert(name.to_string(), Output::Lost);
            return error(format!("{name} did not come back from its device"));
        };
        self.outputs.insert(name.to_string(), Output::Idle(reader));
        Ok(())
    }

    fn measure(&mut self, expectation: &Expectation) -> Result<f64> {
        let target = expectation.target.as_str();
        let Some(output) = self.outputs.get(target) else {
            return error(format!("no output named {target}"));
        };
        match (expectation.metric, output) {
            (Metric::Peak, _) => {
                let peak = self.desk.output_peak_dbfs(target)?;
                Ok(report::pick(expectation.side, peak) as f64)
            }
            (Metric::Rms | Metric::Tone(_), _) => error(format!(
                "{} is only measured in the simulator",
                expectation.metric
            )),
            (metric, Output::Device { playing, .. }) => {
                Ok(report::retime_metric(metric, &playing.status.status()))
            }
            (_, Output::Clock(_)) => error(format!(
                "{target} plays on the clock device, so it is not retimed"
            )),
            (_, Output::Idle(_) | Output::Lost) => {
                error(format!("{target} is not played on a device"))
            }
        }
    }

    fn view(&mut self) -> Result<View> {
        let mut channels = Vec::new();
        for name in self.desk.channel_names() {
            channels.push(ChannelView {
                source: self
                    .sources
                    .get(&name)
                    .map_or_else(String::new, |source| source.label().to_string()),
                settings: self.desk.channel_settings(&name)?,
                peak_dbfs: self.desk.channel_peak_dbfs(&name)?,
                input: self.desk.input_status(&name)?,
                name,
            });
        }
        let mut outputs = Vec::new();
        for name in self.desk.output_names() {
            let (device, retime) = match self.outputs.get(&name) {
                Some(Output::Clock(_)) => (Some(self.driver.name().to_string()), None),
                Some(Output::Device { playing, device }) => {
                    (Some(device.clone()), Some(playing.status.status()))
                }
                _ => (None, None),
            };
            outputs.push(OutputView {
                settings: self.desk.output_settings(&name)?,
                peak_dbfs: self.desk.output_peak_dbfs(&name)?,
                device,
                retime,
                name,
            });
        }
        Ok(View {
            clock: self.driver.name().to_string(),
            rate: self.rate,
            channels,
            outputs,
            loudness: self.desk.loudness(),
        })
    }

    fn meter(&mut self, name: Option<&str>) -> Result<String> {
        let mut text = format!(
            "t={:.3} s  clock {} at {} Hz",
            self.started.elapsed().as_secs_f64(),
            self.driver.name(),
            self.rate
        );
        let (channels, outputs) = match name {
            Some(name) if self.desk.has_channel(name) => (vec![name.to_string()], Vec::new()),
            Some(name) if self.outputs.contains_key(name) => (Vec::new(), vec![name.to_string()]),
            Some(name) => return error(format!("no channel or output named {name}")),
            None => (self.desk.channel_names(), self.desk.output_names()),
        };
        for name in channels {
            let _ = write!(text, "\n{}", report::channel_line(&mut self.desk, &name)?);
            if let Some(source) = self.sources.get(&name) {
                let _ = write!(text, "  from {}", source.label());
            }
            if let Some(line) = report::insert_line(&mut self.desk, &name)? {
                let _ = write!(text, "\n{line}");
            }
        }
        for name in outputs {
            let peak = self.desk.output_peak_dbfs(&name)?;
            let place = match &self.outputs[&name] {
                Output::Idle(_) => "not playing".to_string(),
                Output::Lost => "lost".to_string(),
                Output::Clock(_) => format!("on {}", self.driver.name()),
                Output::Device { device, .. } => format!("on {device}"),
            };
            let _ = write!(
                text,
                "\n{name:<14} peak {:>6} dBFS  {place}",
                report::show(peak[0].max(peak[1]) as f64),
            );
            if let Output::Device { playing, .. } = &self.outputs[&name] {
                let _ = write!(
                    text,
                    "\n{:<14} played {}",
                    "",
                    report::retime_line(&playing.status.status())
                );
            }
            if name == PROGRAM {
                let _ = write!(text, "\n{}", report::loudness_line(&mut self.desk));
            }
        }
        Ok(text)
    }
}

impl Source {
    fn label(&self) -> &str {
        match self {
            Source::Device { device, .. } => device,
            Source::App { app, .. } => app,
            Source::Generated { label } => label,
        }
    }
}

fn only_generators_drift(decl: &ChannelDecl) -> Result<()> {
    if decl.rate.is_some() || decl.drift_ppm != 0.0 || decl.packet.is_some() {
        return error("rate, drift and packet only apply to generated sources");
    }
    Ok(())
}

fn generator_label(signal: &Signal) -> String {
    match signal {
        Signal::Tone { hz, .. } => format!("{hz} Hz"),
        Signal::Wav(path) => path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
        _ => "silence".to_string(),
    }
}

// Claude: an app often plays from several processes with the same name, such as a
// browser's helpers, so every one that is playing gets tapped into the strip.
fn find_app(wanted: &str) -> Result<(String, Vec<u32>)> {
    let mut apps = spaghetti::apps()?;
    apps.retain(|app| app.pid != std::process::id());
    let mut names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
    names.sort();
    names.dedup();
    let lowered = wanted.to_lowercase();
    let matching: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| name.to_lowercase().contains(&lowered))
        .collect();
    let name = match (names.contains(&wanted), matching.as_slice()) {
        (true, _) => wanted,
        (false, [name]) => name,
        (false, []) => return error(format!("no app called \"{wanted}\" is known to Spaghetti")),
        (false, several) => {
            return error(format!("\"{wanted}\" matches {}", several.join(", ")));
        }
    };
    let pids: Vec<u32> = apps
        .iter()
        .filter(|app| app.name == name)
        .map(|app| app.pid)
        .collect();
    let playing = processes::playing_pids();
    let sounding: Vec<u32> = pids
        .iter()
        .copied()
        .filter(|pid| playing.contains(pid))
        .collect();
    Ok((
        name.to_string(),
        if sounding.is_empty() { pids } else { sounding },
    ))
}

pub fn playing_apps() -> Result<Vec<String>> {
    let playing = processes::playing_pids();
    let mut names: Vec<String> = spaghetti::apps()?
        .into_iter()
        .filter(|app| playing.contains(&app.pid) && app.pid != std::process::id())
        .map(|app| app.name)
        .filter(|name| name != SPAGHETTI_DAEMON)
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}
