use clap::{Parser, Subcommand};
use mixer_live::{LiveSession, MAINTENANCE_INTERVAL};
use mixer_script::{Command, parse_line};
use mixer_script::{Report, ScriptError};
use mixer_sim::Session;
use std::fmt::Display;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;

const SCRIPT_REFERENCE: &str = "\
Script commands:
  engine [rate <hz>] [block <frames>] [channels <n>] [buses <n>] [period <time>] [clock <device>]
  channel <name> mono|stereo <source> [rate <hz>] [drift <ppm>] [latency <time>] [packet <time>]
          source: tone <hz> <dbfs> | wav <path> | silence | device <device> | app <app>
  aux <name>
  mixminus <channel> [<name>]
  remove <name>
  trim <channel> <db>
  fader <name> <db>
  mute <name> on|off
  pan <channel> <-1..1>
  program <channel> on|off
  send <channel> <aux> <db> pre|post
  insert <channel> <name> <plugin>
  param <insert> <parameter> <value>
  source <channel> stop | start | drift <ppm> | burst <time>
  play <output> [<device>] [latency <time>]
  play <output> [rate <hz>] [drift <ppm>] [period <time>] [latency <time>]
  stop <output>
  run <time>
  record <output> <path>
  meter [<name>]
  expect <name>[.left|.right] <metric> <|<=|>|>=|== <value>
  expect <name>[.left|.right] <metric> ~ <value> within <tolerance>
          outputs:  peak rms tone <hz> dropped
          program:  momentary short-term integrated true-peak
          channels and played outputs: correction buffered underruns resyncs
          channels: input-peak
  echo <text>

Times take a unit (2s, 250ms). Levels in dB accept -inf.
Outputs are program, auxes and mix-minus buses. Window metrics cover the last run.
The simulator plays outputs on simulated devices and has no device sources or clock;
rms, tone and record need the simulator. Live, the engine runs on the clock device,
the default output unless given, and play without a device uses the default output.
Devices, apps and plugins are named in full or by a unique part, quoted when the name has spaces.
An insert runs a CLAP plugin from the standard CLAP folders or CLAP_PATH on a channel, after
trim and before mute, pan and fader. The plugin reads param values in its own units, like -5 or 85%.
An app plays into the mixer through Spaghetti and is silent elsewhere while it is a channel.";

#[derive(Parser)]
#[command(name = "mixer", version, about = "Mix audio from scripts")]
#[command(arg_required_else_help = true, after_long_help = SCRIPT_REFERENCE)]
struct Cli {
    #[command(subcommand)]
    mode: Mode,
}

#[derive(Subcommand)]
enum Mode {
    /// Simulate a script
    Sim {
        /// Script to run, or - to read commands from stdin
        script: PathBuf,
    },
    /// Mix on this machine's audio devices, reading commands from stdin
    Live {
        /// Script to run first
        script: Option<PathBuf>,
    },
    /// Open the mixer window
    Ui {
        /// Script to run first
        script: Option<PathBuf>,
    },
    /// List audio devices and the apps playing now
    Devices,
}

#[derive(Default)]
struct Tally {
    passed: usize,
    failed: usize,
}

trait Host {
    fn execute(&mut self, command: &Command) -> Result<Option<Report>, ScriptError>;

    fn maintain(&mut self) -> Vec<String>;
}

impl Host for Session {
    fn execute(&mut self, command: &Command) -> Result<Option<Report>, ScriptError> {
        Session::execute(self, command)
    }

    fn maintain(&mut self) -> Vec<String> {
        Session::maintain(self)
    }
}

impl Host for LiveSession {
    fn execute(&mut self, command: &Command) -> Result<Option<Report>, ScriptError> {
        LiveSession::execute(self, command)
    }

    fn maintain(&mut self) -> Vec<String> {
        LiveSession::maintain(self)
    }
}

enum Lines<'a> {
    Reading(io::Lines<Box<dyn BufRead + 'a>>),
    Waiting(Receiver<io::Result<String>>),
}

impl<'a> Lines<'a> {
    fn reading(input: Box<dyn BufRead + 'a>) -> Self {
        Lines::Reading(input.lines())
    }

    // Claude: plugins need the main thread now and then even while nobody types,
    // so stdin is read elsewhere and the host idles between lines.
    fn waiting_on_stdin() -> Self {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for line in io::stdin().lines() {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Lines::Waiting(receiver)
    }

    fn next(&mut self, host: &mut dyn Host, errors: &mut dyn Write) -> Option<io::Result<String>> {
        match self {
            Lines::Reading(lines) => lines.next(),
            Lines::Waiting(receiver) => loop {
                match receiver.recv_timeout(MAINTENANCE_INTERVAL) {
                    Ok(line) => return Some(line),
                    Err(RecvTimeoutError::Timeout) => maintain(host, errors),
                    Err(RecvTimeoutError::Disconnected) => return None,
                }
            },
        }
    }
}

fn main() -> ExitCode {
    let outcome = match Cli::parse().mode {
        Mode::Sim { script } => simulate(&script),
        Mode::Live { script } => live(script.as_deref()),
        Mode::Ui { script } => ui(script.as_deref()),
        Mode::Devices => devices(),
    };
    match outcome {
        Ok(code) => code,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            show_error(format_args!("stdout: {error}"));
            ExitCode::from(2)
        }
    }
}

fn devices() -> io::Result<ExitCode> {
    let mut out = io::stdout();
    match mixer_live::list_devices() {
        Ok(text) => {
            write!(out, "{text}")?;
            match mixer_live::playing_apps() {
                Ok(apps) => writeln!(out, "apps playing:\n    {}", apps.join("\n    "))?,
                Err(error) => writeln!(out, "apps playing: {error}")?,
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            show_error(error);
            Ok(ExitCode::from(2))
        }
    }
}

fn simulate(source: &Path) -> io::Result<ExitCode> {
    let from_stdin = source == Path::new("-");
    let interactive = from_stdin && io::stdin().is_terminal();
    let input: Box<dyn BufRead> = if from_stdin {
        Box::new(io::stdin().lock())
    } else {
        match open(source) {
            Some(input) => input,
            None => return Ok(ExitCode::from(2)),
        }
    };

    let mut session = Session::new();
    let mut tally = Tally::default();
    let aborted = run(
        &mut session,
        Lines::reading(input),
        source.display(),
        interactive,
        &mut tally,
        &mut io::stderr(),
    )?;

    match session.finish() {
        Ok(paths) => {
            for path in paths {
                writeln!(io::stdout(), "wrote {}", path.display())?;
            }
        }
        Err(error) => {
            show_error(error);
            return Ok(ExitCode::from(2));
        }
    }
    conclude(&tally, aborted)
}

fn live(script: Option<&Path>) -> io::Result<ExitCode> {
    let mut session = LiveSession::new();
    let mut tally = Tally::default();
    let mut aborted = false;
    if let Some(script) = script {
        let Some(input) = open(script) else {
            return Ok(ExitCode::from(2));
        };
        aborted = run(
            &mut session,
            Lines::reading(input),
            script.display(),
            false,
            &mut tally,
            &mut io::stderr(),
        )?;
    }
    if !aborted {
        let interactive = io::stdin().is_terminal();
        aborted = run(
            &mut session,
            Lines::waiting_on_stdin(),
            "stdin",
            interactive,
            &mut tally,
            &mut io::stderr(),
        )?;
    }
    session.finish();
    conclude(&tally, aborted)
}

fn ui(script: Option<&Path>) -> io::Result<ExitCode> {
    let mut session = LiveSession::new();
    if let Some(script) = script {
        let Some(input) = open(script) else {
            return Ok(ExitCode::from(2));
        };
        let mut tally = Tally::default();
        if run(
            &mut session,
            Lines::reading(input),
            script.display(),
            false,
            &mut tally,
            &mut io::stderr(),
        )? {
            session.finish();
            return Ok(ExitCode::from(2));
        }
    }
    match mixer_ui::run(session) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(error) => {
            show_error(error);
            Ok(ExitCode::from(2))
        }
    }
}

fn open(path: &Path) -> Option<Box<dyn BufRead>> {
    match File::open(path) {
        Ok(file) => Some(Box::new(BufReader::new(file))),
        Err(error) => {
            show_error(format_args!("{}: {error}", path.display()));
            None
        }
    }
}

fn conclude(tally: &Tally, aborted: bool) -> io::Result<ExitCode> {
    if tally.passed + tally.failed > 0 {
        writeln!(
            io::stdout(),
            "{} passed, {} failed",
            tally.passed,
            tally.failed
        )?;
    }
    Ok(if aborted {
        ExitCode::from(2)
    } else if tally.failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn run(
    host: &mut dyn Host,
    mut lines: Lines,
    source: impl Display,
    interactive: bool,
    tally: &mut Tally,
    errors: &mut dyn Write,
) -> io::Result<bool> {
    let mut out = io::stdout();
    prompt(interactive)?;
    let mut index = 0;
    while let Some(line) = lines.next(host, errors) {
        index += 1;
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                tell(errors, format_args!("{source}: {error}"));
                return Ok(true);
            }
        };
        let outcome = parse_line(&line)
            .map_err(|error| error.to_string())
            .and_then(|command| match command {
                Some(command) => host.execute(&command).map_err(|error| error.to_string()),
                None => Ok(None),
            });
        maintain(host, errors);
        match outcome {
            Ok(Some(Report::Text(text))) => writeln!(out, "{text}")?,
            Ok(Some(Report::Check { passed: true, text })) => {
                tally.passed += 1;
                writeln!(out, "ok    {text}")?;
            }
            Ok(Some(Report::Check {
                passed: false,
                text,
            })) => {
                tally.failed += 1;
                writeln!(out, "FAIL  {source}:{index}: {text}")?;
            }
            Ok(None) => {}
            Err(error) if interactive => tell(errors, error),
            Err(error) => {
                tell(errors, format_args!("{source}:{index}: {error}"));
                return Ok(true);
            }
        }
        prompt(interactive)?;
    }
    Ok(false)
}

fn maintain(host: &mut dyn Host, errors: &mut dyn Write) {
    for notice in host.maintain() {
        tell(errors, notice);
    }
}

fn prompt(interactive: bool) -> io::Result<()> {
    if interactive {
        let mut out = io::stdout();
        write!(out, "> ")?;
        out.flush()?;
    }
    Ok(())
}

fn show_error(message: impl Display) {
    tell(&mut io::stderr(), message);
}

// Claude: eprintln! panics when stderr is a closed pipe, and then there is nowhere left to report to.
fn tell(errors: &mut dyn Write, message: impl Display) {
    let _ = writeln!(errors, "error: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Counting {
        executed: usize,
        maintained: usize,
        notices: VecDeque<Vec<String>>,
    }

    impl Host for Counting {
        fn execute(&mut self, _command: &Command) -> Result<Option<Report>, ScriptError> {
            self.executed += 1;
            Ok(None)
        }

        fn maintain(&mut self) -> Vec<String> {
            self.maintained += 1;
            self.notices.pop_front().unwrap_or_default()
        }
    }

    fn run_with(host: &mut Counting, lines: Lines) -> String {
        let mut errors = Vec::new();
        let aborted = run(
            host,
            lines,
            "test",
            false,
            &mut Tally::default(),
            &mut errors,
        )
        .unwrap();
        assert!(!aborted);
        String::from_utf8(errors).unwrap()
    }

    #[test]
    fn maintains_while_nobody_types() {
        let (sender, receiver) = mpsc::channel();
        let typist = thread::spawn(move || {
            thread::sleep(MAINTENANCE_INTERVAL * 10);
            sender.send(Ok("echo late".to_string())).unwrap();
        });
        let mut host = Counting::default();
        run_with(&mut host, Lines::Waiting(receiver));
        typist.join().unwrap();
        assert_eq!(host.executed, 1);
        assert!(host.maintained >= 5, "maintained {} times", host.maintained);
    }

    #[test]
    fn maintains_after_every_command_when_input_never_pauses() {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..500 {
            sender.send(Ok("echo busy".to_string())).unwrap();
        }
        drop(sender);
        let mut host = Counting::default();
        run_with(&mut host, Lines::Waiting(receiver));
        assert_eq!(host.executed, 500);
        assert!(
            host.maintained >= 500,
            "maintained {} times",
            host.maintained
        );
    }

    #[test]
    fn tells_notices_found_while_idle_once_each() {
        let (sender, receiver) = mpsc::channel();
        let typist = thread::spawn(move || {
            thread::sleep(MAINTENANCE_INTERVAL * 5);
            drop(sender);
        });
        let mut host = Counting {
            notices: VecDeque::from([
                Vec::new(),
                vec![
                    "voice on mic is silent".to_string(),
                    "echo on bed is silent".to_string(),
                ],
            ]),
            ..Counting::default()
        };
        let errors = run_with(&mut host, Lines::Waiting(receiver));
        typist.join().unwrap();
        assert_eq!(host.executed, 0);
        assert_eq!(
            errors,
            "error: voice on mic is silent\nerror: echo on bed is silent\n"
        );
    }

    #[test]
    fn tells_notices_found_by_a_command() {
        let script: Box<dyn BufRead> = Box::new(io::Cursor::new("echo one\necho two\n"));
        let mut host = Counting {
            notices: VecDeque::from([vec!["voice on mic is silent".to_string()]]),
            ..Counting::default()
        };
        let errors = run_with(&mut host, Lines::reading(script));
        assert_eq!((host.executed, host.maintained), (2, 2));
        assert_eq!(errors, "error: voice on mic is silent\n");
    }
}
