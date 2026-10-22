use crate::capture::{Capture, Device, Recording};
use mixer_desk::{Desk, DeskError, PROGRAM, Report, Result, error};
use mixer_engine::{ChannelSpec, Engine};
use mixer_script::{
    ChannelDecl, Command, EngineSettings, Expectation, Layout, Metric, PlayDecl, Side, SourceChange,
};
use mixer_signal::{Feed, at, wav};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

const DEVICE_PERIOD: Duration = Duration::from_millis(10);
const DEVICE_LATENCY: Duration = Duration::from_millis(30);

#[derive(Default)]
pub struct Session {
    settings: EngineSettings,
    mixer: Option<Mixer>,
    finished: Vec<Recording>,
}

struct Mixer {
    engine: Engine,
    desk: Desk,
    rate: u32,
    block: usize,
    period_frames: u64,
    now_frames: u64,
    ticks: u64,
    produced: u64,
    feeds: BTreeMap<String, Feed>,
    captures: BTreeMap<String, Capture>,
    notices: Vec<String>,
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
                if let Some(device) = &settings.clock {
                    return error(format!(
                        "the simulator has no devices, so it cannot clock from \"{device}\""
                    ));
                }
                mixer_desk::merge(&mut self.settings, settings);
            }
            Command::Echo(text) => return Ok(Some(Report::Text(text.clone()))),
            Command::Channel(decl) => self.mixer()?.add_channel(decl)?,
            Command::Aux(name) => {
                let mixer = self.mixer()?;
                let reader = mixer.desk.add_aux(name)?;
                mixer.captures.insert(name.clone(), Capture::new(reader));
            }
            Command::MixMinus { channel, name } => {
                let mixer = self.mixer()?;
                let reader = mixer.desk.add_mix_minus(channel, name)?;
                mixer.captures.insert(name.clone(), Capture::new(reader));
            }
            Command::Remove(name) => {
                let mixer = self.mixer()?;
                let outputs = mixer.desk.remove(name)?;
                mixer.feeds.remove(name);
                let recordings: Vec<Recording> = outputs
                    .iter()
                    .filter_map(|output| mixer.captures.remove(output)?.take_recording())
                    .collect();
                self.finished.extend(recordings);
            }
            Command::Trim { channel, db } => self.mixer()?.desk.trim(channel, *db)?,
            Command::Fader { target, db } => self.mixer()?.desk.fader(target, *db)?,
            Command::Mute { target, muted } => self.mixer()?.desk.mute(target, *muted)?,
            Command::Pan { channel, pan } => self.mixer()?.desk.pan(channel, *pan)?,
            Command::Program { channel, assigned } => {
                self.mixer()?.desk.program(channel, *assigned)?
            }
            Command::Send {
                channel,
                aux,
                db,
                tap,
            } => self.mixer()?.desk.send(channel, aux, *db, *tap)?,
            Command::Insert {
                channel,
                name,
                plugin,
            } => self.mixer()?.desk.add_insert(channel, name, plugin)?,
            Command::Param {
                insert,
                param,
                value,
            } => self.mixer()?.desk.set_param(insert, param, value)?,
            Command::Source { channel, change } => {
                let feed = self.mixer()?.feed(channel)?;
                match change {
                    SourceChange::Stop => feed.stop(),
                    SourceChange::Start => feed.start(),
                    SourceChange::Drift(ppm) => feed.set_drift(*ppm),
                    SourceChange::Burst(length) => feed.burst(*length),
                }
            }
            Command::Play(decl) => self.mixer()?.play(decl)?,
            Command::Stop(output) => {
                let recording = self.mixer()?.stop(output)?;
                self.finished.extend(recording);
            }
            Command::Run(length) => self.mixer()?.run(*length),
            Command::Record { output, path } => {
                let replaced = self.mixer()?.capture(output)?.record(path.clone());
                self.finished.extend(replaced);
            }
            Command::Meter(name) => {
                return self
                    .mixer()?
                    .meter(name.as_deref())
                    .map(|text| Some(Report::Text(text)));
            }
            Command::Expect(expectation) => {
                let mixer = self.mixer()?;
                let actual = match mixer.desk.measure(expectation)? {
                    Some(actual) => actual,
                    None => mixer.measure(expectation)?,
                };
                return Ok(Some(mixer_desk::check(expectation, actual)));
            }
        }
        Ok(None)
    }

    pub fn finish(&mut self) -> Result<Vec<PathBuf>> {
        let mut recordings = std::mem::take(&mut self.finished);
        if let Some(mixer) = &mut self.mixer {
            recordings.extend(
                mixer
                    .captures
                    .values_mut()
                    .filter_map(|capture| capture.take_recording()),
            );
        }
        let mut written = Vec::new();
        for recording in recordings {
            wav::write_stereo(&recording.path, recording.rate, &recording.samples)?;
            written.push(recording.path);
        }
        Ok(written)
    }

    pub fn maintain(&mut self) -> Vec<String> {
        self.mixer
            .as_mut()
            .map(|mixer| std::mem::take(&mut mixer.notices))
            .unwrap_or_default()
    }

    fn mixer(&mut self) -> Result<&mut Mixer> {
        if self.mixer.is_none() {
            self.mixer = Some(Mixer::new(&self.settings)?);
        }
        Ok(self.mixer.as_mut().expect("created above"))
    }
}

impl Mixer {
    fn new(settings: &EngineSettings) -> Result<Self> {
        let config = mixer_desk::engine_config(settings);
        let rate = config.sample_rate;
        let block = config.block_size;
        let period_frames = match settings.period {
            Some(period) => (period.as_secs_f64() * rate as f64).round() as u64,
            None => block as u64,
        };
        if period_frames == 0 {
            return error("the engine period has to be at least one frame");
        }
        let (engine, control, program) = mixer_engine::new(config)?;
        Ok(Self {
            engine,
            desk: Desk::new(control),
            rate,
            block,
            period_frames,
            now_frames: 0,
            ticks: 0,
            produced: 0,
            feeds: BTreeMap::new(),
            captures: BTreeMap::from([(PROGRAM.to_string(), Capture::new(program))]),
            notices: Vec::new(),
        })
    }

    fn add_channel(&mut self, decl: &ChannelDecl) -> Result<()> {
        self.desk.claim(&decl.name)?;
        if let mixer_script::Signal::Device(device) | mixer_script::Signal::App(device) =
            &decl.signal
        {
            return error(format!(
                "the simulator has no devices, so {} cannot play from \"{device}\"",
                decl.name
            ));
        }
        let (signal, source_rate) = mixer_signal::from_decl(decl, self.rate)?;
        let layout = match decl.layout {
            Layout::Mono => mixer_engine::Layout::Mono,
            Layout::Stereo => mixer_engine::Layout::Stereo,
        };
        let mut spec = ChannelSpec::new(layout, source_rate);
        if let Some(latency) = decl.latency {
            spec.latency = latency;
        }
        let writer = self.desk.add_channel(&decl.name, spec)?;
        let now = self.seconds(self.now_frames);
        let feed = Feed::new(writer, signal, decl.drift_ppm, decl.packet, now);
        self.feeds.insert(decl.name.clone(), feed);
        Ok(())
    }

    fn play(&mut self, decl: &PlayDecl) -> Result<()> {
        if let Some(device) = &decl.device {
            return error(format!(
                "the simulator plays on simulated devices, so leave out \"{device}\""
            ));
        }
        let rate = decl.rate.unwrap_or(self.rate);
        let period = decl.period.unwrap_or(DEVICE_PERIOD);
        let period_frames = (period.as_secs_f64() * rate as f64).round() as usize;
        if period_frames == 0 {
            return error("a device period has to be at least one frame");
        }
        let device = Device {
            rate,
            drift_ppm: decl.drift_ppm,
            period_frames,
            latency: decl.latency.unwrap_or(DEVICE_LATENCY),
            start: self.seconds(self.now_frames),
        };
        let name = decl.output.as_str();
        if self.capture(name)?.is_played() {
            return error(format!("{name} is already playing"));
        }
        let capture = self.captures.remove(name).expect("checked above");
        let (capture, outcome) = match capture.play(device, self.block) {
            Ok(capture) => (capture, Ok(())),
            Err(refused) => {
                let (capture, cause) = *refused;
                (capture, error(format!("cannot play {name}: {cause}")))
            }
        };
        self.captures.insert(name.to_string(), capture);
        outcome
    }

    // Claude: a recording follows the device's rate, so it ends with the device.
    fn stop(&mut self, name: &str) -> Result<Option<Recording>> {
        if !self.capture(name)?.is_played() {
            return error(format!("{name} is not playing"));
        }
        let capture = self.captures.remove(name).expect("checked above");
        let (capture, recording) = capture.stop();
        self.captures.insert(name.to_string(), capture);
        Ok(recording)
    }

    fn run(&mut self, length: Duration) {
        let end = self.now_frames + (length.as_secs_f64() * self.rate as f64).round() as u64;
        let end_seconds = self.seconds(end);
        for capture in self.captures.values_mut() {
            capture.start_window();
        }
        loop {
            let master = self.ticks * self.period_frames;
            let device = self
                .captures
                .iter()
                .filter_map(|(name, capture)| Some((capture.next_tick()?, name)))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(time, name)| (time, name.clone()));
            match device {
                Some((time, name)) if time < end_seconds && time < self.seconds(master) => {
                    self.captures.get_mut(&name).expect("found above").tick();
                }
                _ if master < end => self.tick(),
                _ => break,
            }
        }
        for capture in self.captures.values_mut() {
            capture.end_window();
        }
        self.now_frames = end;
    }

    fn tick(&mut self) {
        let master = self.ticks * self.period_frames;
        let now = self.seconds(master);
        for feed in self.feeds.values_mut() {
            feed.advance_to(now);
        }
        while self.produced < master + self.period_frames {
            self.engine.process(at(self.seconds(self.produced)));
            self.produced += self.block as u64;
        }
        for capture in self.captures.values_mut() {
            capture.drain();
        }
        let notices = self.desk.maintain();
        self.notices.extend(notices);
        self.ticks += 1;
    }

    fn seconds(&self, frames: u64) -> f64 {
        frames as f64 / self.rate as f64
    }

    fn measure(&mut self, expectation: &Expectation) -> Result<f64> {
        let target = expectation.target.as_str();
        let capture = self.capture(target)?;
        Ok(match expectation.metric {
            Metric::Peak => capture.peak_dbfs(expectation.side),
            Metric::Rms => capture.rms_dbfs(expectation.side),
            Metric::Tone(hz) => capture.tone_dbfs(expectation.side, hz),
            metric => {
                let status = capture.retime_status().ok_or_else(|| {
                    DeskError::from(format!("{target} is not played on a device"))
                })?;
                mixer_desk::retime_metric(metric, &status)
            }
        })
    }

    fn meter(&mut self, name: Option<&str>) -> Result<String> {
        let mut text = format!("t={:.3} s", self.seconds(self.now_frames));
        let (channels, outputs) = match name {
            Some(name) if self.desk.has_channel(name) => (vec![name.to_string()], Vec::new()),
            Some(name) => {
                self.capture(name)?;
                (Vec::new(), vec![name.to_string()])
            }
            None => (self.desk.channel_names(), self.desk.output_names()),
        };
        for name in channels {
            let _ = write!(text, "\n{}", self.desk.channel_line(&name)?);
            if let Some(line) = self.desk.insert_line(&name)? {
                let _ = write!(text, "\n{line}");
            }
        }
        for name in outputs {
            let capture = &self.captures[&name];
            let _ = write!(
                text,
                "\n{name:<14} peak {:>6} dBFS  rms {:>6} dBFS  over the last {:.1} s",
                mixer_desk::show(capture.peak_dbfs(Side::Both)),
                mixer_desk::show(capture.rms_dbfs(Side::Both)),
                capture.window_seconds(),
            );
            if let Some(status) = capture.retime_status() {
                let _ = write!(
                    text,
                    "\n{:<14} played {}",
                    "",
                    mixer_desk::retime_line(&status)
                );
            }
            if name == PROGRAM {
                let _ = write!(text, "\n{}", self.desk.loudness_line());
            }
        }
        Ok(text)
    }

    fn feed(&mut self, name: &str) -> Result<&mut Feed> {
        self.feeds
            .get_mut(name)
            .ok_or_else(|| DeskError::from(format!("no channel named {name}")))
    }

    fn capture(&mut self, name: &str) -> Result<&mut Capture> {
        self.captures
            .get_mut(name)
            .ok_or_else(|| DeskError::from(format!("no output named {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn execute(session: &mut Session, line: &str) {
        let command = mixer_script::parse_line(line).unwrap().unwrap();
        session.execute(&command).unwrap();
    }

    fn loaded_plugins(session: &Session) -> usize {
        session.mixer.as_ref().unwrap().desk.loaded_plugins()
    }

    #[test]
    #[ignore = "needs the installed Voice Modulator"]
    fn a_removed_plugin_is_released_during_the_run_that_follows() {
        let mut session = Session::new();
        execute(&mut session, "channel host mono tone 440 -12");
        execute(&mut session, r#"insert host voice "Voice Modulator""#);
        execute(&mut session, "run 200ms");
        execute(&mut session, "remove voice");
        assert_eq!(loaded_plugins(&session), 1);
        execute(&mut session, "run 1s");
        assert_eq!(loaded_plugins(&session), 0);
    }
}
