use mixer_engine::{Layout, Tap};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct Scenario {
    pub rate: u32,
    pub block: usize,
    pub duration: f64,
    pub channels: Vec<ChannelDef>,
    pub buses: Vec<BusDef>,
    pub events: Vec<Event>,
}

pub struct ChannelDef {
    pub name: String,
    pub layout: Layout,
    pub source: SourceDef,
    pub drift_ppm: f64,
}

pub enum SourceDef {
    Tone { hz: f64, dbfs: f32 },
    Wav(PathBuf),
}

pub enum BusDef {
    Aux(String),
    MixMinus(String),
}

impl BusDef {
    pub fn name(&self) -> String {
        match self {
            BusDef::Aux(name) => name.clone(),
            BusDef::MixMinus(channel) => format!("minus-{channel}"),
        }
    }
}

pub struct Event {
    pub at: f64,
    pub action: Action,
}

pub enum Action {
    Trim(String, f32),
    Fader(String, f32),
    Mute(String, bool),
    Pan(String, f32),
    Program(String, bool),
    Send {
        channel: String,
        bus: String,
        db: f32,
        tap: Tap,
    },
    BusFader(String, f32),
    BusMute(String, bool),
    ProgramFader(f32),
    ProgramMute(bool),
}

pub fn parse(text: &str, base: &Path) -> Result<Scenario, String> {
    let mut scenario = Scenario {
        rate: 48_000,
        block: 48,
        duration: 10.0,
        channels: Vec::new(),
        buses: Vec::new(),
        events: Vec::new(),
    };
    for (index, line) in text.lines().enumerate() {
        let words: Vec<&str> = line
            .split('#')
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect();
        if words.is_empty() {
            continue;
        }
        parse_line(&mut scenario, &words, base)
            .map_err(|error| format!("line {}: {error}", index + 1))?;
    }
    validate(&scenario)?;
    scenario.events.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(scenario)
}

fn parse_line(scenario: &mut Scenario, words: &[&str], base: &Path) -> Result<(), String> {
    match words {
        ["rate", rate] => scenario.rate = number(rate)?,
        ["block", block] => scenario.block = number(block)?,
        ["duration", seconds] => scenario.duration = number(seconds)?,
        ["channel", name, layout, rest @ ..] => {
            let layout = match *layout {
                "mono" => Layout::Mono,
                "stereo" => Layout::Stereo,
                other => return Err(format!("expected mono or stereo, got {other}")),
            };
            let (source, rest) = match rest {
                ["tone", hz, dbfs, rest @ ..] => (
                    SourceDef::Tone {
                        hz: number(hz)?,
                        dbfs: number(dbfs)?,
                    },
                    rest,
                ),
                ["wav", path, rest @ ..] => (SourceDef::Wav(base.join(path)), rest),
                _ => return Err("expected `tone <hz> <dbfs>` or `wav <path>`".into()),
            };
            let drift_ppm = match rest {
                [] => 0.0,
                ["drift", ppm] => number(ppm)?,
                _ => return Err("expected `drift <ppm>` or nothing after the source".into()),
            };
            scenario.channels.push(ChannelDef {
                name: name.to_string(),
                layout,
                source,
                drift_ppm,
            });
        }
        ["aux", name] => scenario.buses.push(BusDef::Aux(name.to_string())),
        ["mixminus", channel] => scenario.buses.push(BusDef::MixMinus(channel.to_string())),
        ["at", seconds, action @ ..] => scenario.events.push(Event {
            at: number(seconds)?,
            action: parse_action(action)?,
        }),
        _ => return Err(format!("cannot read `{}`", words.join(" "))),
    }
    Ok(())
}

fn parse_action(words: &[&str]) -> Result<Action, String> {
    Ok(match words {
        ["trim", channel, db] => Action::Trim(channel.to_string(), number(db)?),
        ["fader", channel, db] => Action::Fader(channel.to_string(), number(db)?),
        ["mute", channel, state] => Action::Mute(channel.to_string(), on_off(state)?),
        ["pan", channel, pan] => Action::Pan(channel.to_string(), number(pan)?),
        ["program", channel, state] => Action::Program(channel.to_string(), on_off(state)?),
        ["send", channel, bus, db, tap] => Action::Send {
            channel: channel.to_string(),
            bus: bus.to_string(),
            db: number(db)?,
            tap: match *tap {
                "pre" => Tap::PreFader,
                "post" => Tap::PostFader,
                other => return Err(format!("expected pre or post, got {other}")),
            },
        },
        ["busfader", bus, db] => Action::BusFader(bus.to_string(), number(db)?),
        ["busmute", bus, state] => Action::BusMute(bus.to_string(), on_off(state)?),
        ["programfader", db] => Action::ProgramFader(number(db)?),
        ["programmute", state] => Action::ProgramMute(on_off(state)?),
        _ => return Err(format!("unknown action `{}`", words.join(" "))),
    })
}

fn validate(scenario: &Scenario) -> Result<(), String> {
    let channels: HashSet<&str> = scenario.channels.iter().map(|c| c.name.as_str()).collect();
    let buses: Vec<String> = scenario.buses.iter().map(BusDef::name).collect();
    let known_channel = |name: &str| {
        channels
            .contains(name)
            .then_some(())
            .ok_or(format!("unknown channel {name}"))
    };
    let known_bus = |name: &str| {
        buses
            .iter()
            .any(|bus| bus == name)
            .then_some(())
            .ok_or(format!("unknown bus {name}"))
    };
    for bus in &scenario.buses {
        if let BusDef::MixMinus(channel) = bus {
            known_channel(channel)?;
        }
    }
    for event in &scenario.events {
        match &event.action {
            Action::Trim(channel, _)
            | Action::Fader(channel, _)
            | Action::Mute(channel, _)
            | Action::Pan(channel, _)
            | Action::Program(channel, _) => known_channel(channel)?,
            Action::Send { channel, bus, .. } => {
                known_channel(channel)?;
                known_bus(bus)?;
            }
            Action::BusFader(bus, _) | Action::BusMute(bus, _) => known_bus(bus)?,
            Action::ProgramFader(_) | Action::ProgramMute(_) => {}
        }
    }
    Ok(())
}

fn number<T: std::str::FromStr>(word: &str) -> Result<T, String> {
    word.parse()
        .map_err(|_| format!("`{word}` is not a number"))
}

fn on_off(word: &str) -> Result<bool, String> {
    match word {
        "on" => Ok(true),
        "off" => Ok(false),
        other => Err(format!("expected on or off, got {other}")),
    }
}
