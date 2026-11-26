use crate::{
    ChannelDecl, Command, Comparison, EngineSettings, Expectation, Metric, PlayDecl, Side, Signal,
    SourceChange,
};
use mixer_desk::{Layout, Tap};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError(String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

type Result<T> = std::result::Result<T, ParseError>;

fn error<T>(message: impl Into<String>) -> Result<T> {
    Err(ParseError(message.into()))
}

pub fn parse_line(line: &str) -> Result<Option<Command>> {
    let line = line.split('#').next().unwrap_or("").trim();
    if let Some(text) = line.strip_prefix("echo")
        && (text.is_empty() || text.starts_with(char::is_whitespace))
    {
        return Ok(Some(Command::Echo(text.trim().to_string())));
    }
    let words = split_words(line)?;
    if words.is_empty() {
        return Ok(None);
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    parse_words(&words).map(Some)
}

fn split_words(line: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        let (word, after) = if let Some(quoted) = rest.strip_prefix('"') {
            let Some(end) = quoted.find('"') else {
                return error("a quoted name is missing its closing quote");
            };
            (&quoted[..end], &quoted[end + 1..])
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        };
        words.push(word.to_string());
        rest = after.trim_start();
    }
    Ok(words)
}

fn parse_words(words: &[&str]) -> Result<Command> {
    Ok(match words {
        ["engine", settings @ ..] => Command::Engine(engine_settings(settings)?),
        ["channel", name, layout, rest @ ..] => Command::Channel(channel(name, layout, rest)?),
        ["aux", name] => Command::Aux(name.to_string()),
        ["mixminus", channel] => Command::MixMinus {
            channel: channel.to_string(),
            name: format!("minus-{channel}"),
        },
        ["mixminus", channel, name] => Command::MixMinus {
            channel: channel.to_string(),
            name: name.to_string(),
        },
        ["remove", name] => Command::Remove(name.to_string()),
        ["trim", channel, db] => Command::Trim {
            channel: channel.to_string(),
            db: number(db)?,
        },
        ["fader", target, db] => Command::Fader {
            target: target.to_string(),
            db: number(db)?,
        },
        ["mute", target, state] => Command::Mute {
            target: target.to_string(),
            muted: on_off(state)?,
        },
        ["pan", channel, pan] => Command::Pan {
            channel: channel.to_string(),
            pan: number(pan)?,
        },
        ["program", channel, state] => Command::Program {
            channel: channel.to_string(),
            assigned: on_off(state)?,
        },
        ["send", channel, aux, db, tap] => Command::Send {
            channel: channel.to_string(),
            aux: aux.to_string(),
            db: number(db)?,
            tap: match *tap {
                "pre" => Tap::PreFader,
                "post" => Tap::PostFader,
                other => return error(format!("expected pre or post, got `{other}`")),
            },
        },
        ["insert", channel, name, plugin] => Command::Insert {
            channel: channel.to_string(),
            name: name.to_string(),
            plugin: plugin.to_string(),
        },
        ["param", insert, param, value] => Command::Param {
            insert: insert.to_string(),
            param: param.to_string(),
            value: value.to_string(),
        },
        ["source", channel, change @ ..] => Command::Source {
            channel: channel.to_string(),
            change: match change {
                ["stop"] => SourceChange::Stop,
                ["start"] => SourceChange::Start,
                ["drift", ppm] => SourceChange::Drift(number(ppm)?),
                ["burst", length] => SourceChange::Burst(duration(length)?),
                _ => return error("expected `stop`, `start`, `drift <ppm>` or `burst <duration>`"),
            },
        },
        ["play", output, rest @ ..] => Command::Play(play(output, rest)?),
        ["stop", output] => Command::Stop(output.to_string()),
        ["run", length] => Command::Run(duration(length)?),
        ["record", output, path] => Command::Record {
            output: output.to_string(),
            path: PathBuf::from(path),
        },
        ["save", path] => Command::Save(PathBuf::from(path)),
        ["recall", path] => Command::Recall(PathBuf::from(path)),
        ["meter"] => Command::Meter(None),
        ["meter", name] => Command::Meter(Some(name.to_string())),
        ["expect", target, rest @ ..] => Command::Expect(expectation(target, rest)?),
        _ => return error(format!("cannot read `{}`", words.join(" "))),
    })
}

fn engine_settings(words: &[&str]) -> Result<EngineSettings> {
    let mut settings = EngineSettings::default();
    for pair in words.chunks(2) {
        match pair {
            ["rate", value] => settings.rate = Some(number(value)?),
            ["block", value] => settings.block = Some(number(value)?),
            ["channels", value] => settings.channels = Some(number(value)?),
            ["buses", value] => settings.buses = Some(number(value)?),
            ["period", length] => settings.period = Some(duration(length)?),
            ["clock", device] => settings.clock = Some(device.to_string()),
            _ => {
                return error(format!(
                    "expected `rate`, `block`, `channels`, `buses`, `period` or `clock` with a value, got `{}`",
                    pair.join(" ")
                ));
            }
        }
    }
    Ok(settings)
}

fn channel(name: &str, layout: &str, words: &[&str]) -> Result<ChannelDecl> {
    let layout = match layout {
        "mono" => Layout::Mono,
        "stereo" => Layout::Stereo,
        other => return error(format!("expected mono or stereo, got `{other}`")),
    };
    let (signal, options) = match words {
        ["tone", hz, dbfs, rest @ ..] => (
            Signal::Tone {
                hz: number(hz)?,
                dbfs: number(dbfs)?,
            },
            rest,
        ),
        ["wav", path, rest @ ..] => (Signal::Wav(PathBuf::from(path)), rest),
        ["silence", rest @ ..] => (Signal::Silence, rest),
        ["device", device, rest @ ..] => (Signal::Device(device.to_string()), rest),
        ["app", app, rest @ ..] => (Signal::App(app.to_string()), rest),
        _ => {
            return error(
                "expected `tone <hz> <dbfs>`, `wav <path>`, `silence`, `device <name>` or `app <name>`",
            );
        }
    };
    let mut decl = ChannelDecl {
        name: name.to_string(),
        layout,
        signal,
        rate: None,
        drift_ppm: 0.0,
        latency: None,
        packet: None,
    };
    for pair in options.chunks(2) {
        match pair {
            ["rate", hz] => decl.rate = Some(number(hz)?),
            ["drift", ppm] => decl.drift_ppm = number(ppm)?,
            ["latency", length] => decl.latency = Some(duration(length)?),
            ["packet", length] => decl.packet = Some(duration(length)?),
            _ => {
                return error(format!(
                    "expected `rate`, `drift`, `latency` or `packet` with a value, got `{}`",
                    pair.join(" ")
                ));
            }
        }
    }
    Ok(decl)
}

fn play(output: &str, words: &[&str]) -> Result<PlayDecl> {
    let (device, options) = match words {
        [first, rest @ ..] if !PLAY_OPTIONS.contains(first) => (Some(first.to_string()), rest),
        _ => (None, words),
    };
    let mut decl = PlayDecl {
        output: output.to_string(),
        device,
        rate: None,
        drift_ppm: 0.0,
        period: None,
        latency: None,
    };
    for pair in options.chunks(2) {
        match pair {
            ["rate", hz] => decl.rate = Some(number(hz)?),
            ["drift", ppm] => decl.drift_ppm = number(ppm)?,
            ["period", length] => decl.period = Some(duration(length)?),
            ["latency", length] => decl.latency = Some(duration(length)?),
            _ => {
                return error(format!(
                    "expected `rate`, `drift`, `period` or `latency` with a value, got `{}`",
                    pair.join(" ")
                ));
            }
        }
    }
    Ok(decl)
}

const PLAY_OPTIONS: [&str; 4] = ["rate", "drift", "period", "latency"];

fn expectation(target: &str, words: &[&str]) -> Result<Expectation> {
    let (target, side) = match target.rsplit_once('.') {
        Some((name, "left")) => (name, Side::Left),
        Some((name, "right")) => (name, Side::Right),
        _ => (target, Side::Both),
    };
    let (metric, rest) = match words {
        ["tone", hz, rest @ ..] => (Metric::Tone(number(hz)?), rest),
        [metric, rest @ ..] => (
            match *metric {
                "peak" => Metric::Peak,
                "rms" => Metric::Rms,
                "momentary" => Metric::Momentary,
                "short-term" => Metric::ShortTerm,
                "integrated" => Metric::Integrated,
                "true-peak" => Metric::TruePeak,
                "input-peak" => Metric::InputPeak,
                "correction" => Metric::Correction,
                "buffered" => Metric::Buffered,
                "underruns" => Metric::Underruns,
                "resyncs" => Metric::Resyncs,
                "dropped" => Metric::Dropped,
                other => return error(format!("unknown metric `{other}`")),
            },
            rest,
        ),
        [] => return error("expected a metric"),
    };
    let comparison = match rest {
        ["<", value] => Comparison::Less(number(value)?),
        ["<=", value] => Comparison::AtMost(number(value)?),
        [">", value] => Comparison::Greater(number(value)?),
        [">=", value] => Comparison::AtLeast(number(value)?),
        ["==", value] => Comparison::Equal(number(value)?),
        ["~", value, "within", tolerance] => Comparison::Near {
            value: number(value)?,
            tolerance: number(tolerance)?,
        },
        _ => {
            return error(
                "expected `< <= > >= == <value>` or `~ <value> within <tolerance>` after the metric",
            );
        }
    };
    Ok(Expectation {
        target: target.to_string(),
        side,
        metric,
        comparison,
    })
}

fn number<T: FromStr>(word: &str) -> Result<T> {
    word.parse()
        .or_else(|_| error(format!("`{word}` is not a number")))
}

fn on_off(word: &str) -> Result<bool> {
    match word {
        "on" => Ok(true),
        "off" => Ok(false),
        other => error(format!("expected on or off, got `{other}`")),
    }
}

fn duration(word: &str) -> Result<Duration> {
    let (value, scale) = if let Some(ms) = word.strip_suffix("ms") {
        (ms, 0.001)
    } else if let Some(seconds) = word.strip_suffix('s') {
        (seconds, 1.0)
    } else {
        return error(format!("`{word}` needs a unit, like 2s or 250ms"));
    };
    let value: f64 = number(value)?;
    if !(value.is_finite() && value >= 0.0) {
        return error(format!("`{word}` is not a duration"));
    }
    Ok(Duration::from_secs_f64(value * scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Command {
        parse_line(line).unwrap().unwrap()
    }

    #[test]
    fn skips_blank_lines_and_comments() {
        assert_eq!(parse_line("   ").unwrap(), None);
        assert_eq!(parse_line("# a note").unwrap(), None);
        assert_eq!(
            parse("run 2s # then check"),
            Command::Run(Duration::from_secs(2))
        );
    }

    #[test]
    fn reads_scene_files() {
        assert_eq!(
            parse("save \"shows/late night.json\""),
            Command::Save(PathBuf::from("shows/late night.json"))
        );
        assert_eq!(
            parse("recall show.json"),
            Command::Recall(PathBuf::from("show.json"))
        );
    }

    #[test]
    fn reads_a_channel_with_options() {
        assert_eq!(
            parse("channel guest mono tone 330 -12 rate 44100 drift 120 packet 20ms latency 40ms"),
            Command::Channel(ChannelDecl {
                name: "guest".into(),
                layout: Layout::Mono,
                signal: Signal::Tone {
                    hz: 330.0,
                    dbfs: -12.0
                },
                rate: Some(44_100),
                drift_ppm: 120.0,
                latency: Some(Duration::from_millis(40)),
                packet: Some(Duration::from_millis(20)),
            })
        );
    }

    #[test]
    fn reads_a_play_with_a_quoted_device_or_simulated_clock() {
        assert_eq!(
            parse(r#"play program "MacBook Pro Speakers" latency 30ms"#),
            Command::Play(PlayDecl {
                output: "program".into(),
                device: Some("MacBook Pro Speakers".into()),
                rate: None,
                drift_ppm: 0.0,
                period: None,
                latency: Some(Duration::from_millis(30)),
            })
        );
        assert_eq!(
            parse("play monitor rate 44100 drift -80 period 10ms"),
            Command::Play(PlayDecl {
                output: "monitor".into(),
                device: None,
                rate: Some(44_100),
                drift_ppm: -80.0,
                period: Some(Duration::from_millis(10)),
                latency: None,
            })
        );
        assert!(parse_line(r#"play program "Speakers"#).is_err());
    }

    #[test]
    fn reads_device_sources_and_the_engine_clock() {
        let Command::Channel(decl) = parse(r#"channel mic mono device "MacBook Pro Microphone""#)
        else {
            panic!("not a channel");
        };
        assert_eq!(decl.signal, Signal::Device("MacBook Pro Microphone".into()));
        let Command::Channel(decl) = parse(r#"channel music stereo app "Spotify""#) else {
            panic!("not a channel");
        };
        assert_eq!(decl.signal, Signal::App("Spotify".into()));
        let Command::Engine(settings) = parse(r#"engine clock "MacBook Pro Speakers" rate 48000"#)
        else {
            panic!("not engine settings");
        };
        assert_eq!(settings.clock.as_deref(), Some("MacBook Pro Speakers"));
        assert_eq!(settings.rate, Some(48_000));
    }

    #[test]
    fn names_mix_minus_after_its_channel_by_default() {
        assert_eq!(
            parse("mixminus guest"),
            Command::MixMinus {
                channel: "guest".into(),
                name: "minus-guest".into()
            }
        );
    }

    #[test]
    fn reads_expectations_with_sides_and_tolerances() {
        let Command::Expect(expectation) = parse("expect program.left tone 220 ~ -12.7 within 0.2")
        else {
            panic!("not an expectation");
        };
        assert_eq!(expectation.target, "program");
        assert_eq!(expectation.side, Side::Left);
        assert_eq!(expectation.metric, Metric::Tone(220.0));
        assert_eq!(
            expectation.to_string(),
            "program.left tone 220 ~ -12.7 within 0.2"
        );
        assert_eq!(
            parse("expect minus-guest tone 330 < -90"),
            Command::Expect(Expectation {
                target: "minus-guest".into(),
                side: Side::Both,
                metric: Metric::Tone(330.0),
                comparison: Comparison::Less(-90.0),
            })
        );
    }

    #[test]
    fn reads_inserts_and_parameters_with_quoted_names() {
        assert_eq!(
            parse(r#"insert mic voice "Voice Modulator""#),
            Command::Insert {
                channel: "mic".into(),
                name: "voice".into(),
                plugin: "Voice Modulator".into(),
            }
        );
        assert_eq!(
            parse("param voice Pitch -5"),
            Command::Param {
                insert: "voice".into(),
                param: "Pitch".into(),
                value: "-5".into(),
            }
        );
        assert_eq!(
            parse(r#"param voice "Robot" "85 %""#),
            Command::Param {
                insert: "voice".into(),
                param: "Robot".into(),
                value: "85 %".into(),
            }
        );
        assert!(parse_line("insert mic voice").is_err());
        assert!(parse_line("param voice Pitch").is_err());
    }

    #[test]
    fn accepts_negative_infinity_for_levels() {
        assert_eq!(
            parse("fader guest -inf"),
            Command::Fader {
                target: "guest".into(),
                db: f32::NEG_INFINITY
            }
        );
    }

    #[test]
    fn keeps_echo_text_as_written() {
        assert_eq!(
            parse("echo  guest   leaves"),
            Command::Echo("guest   leaves".into())
        );
        assert!(parse_line("echoes").is_err());
    }

    #[test]
    fn durations_need_a_unit() {
        assert_eq!(parse("run 250ms"), Command::Run(Duration::from_millis(250)));
        assert_eq!(parse("run 1.5s"), Command::Run(Duration::from_millis(1500)));
        assert!(parse_line("run 2").is_err());
        assert!(parse_line("run -1s").is_err());
    }

    #[test]
    fn reports_what_it_could_not_read() {
        assert_eq!(
            parse_line("fader host loud").unwrap_err().to_string(),
            "`loud` is not a number"
        );
        assert_eq!(
            parse_line("expect program loudness < 0")
                .unwrap_err()
                .to_string(),
            "unknown metric `loudness`"
        );
    }
}
