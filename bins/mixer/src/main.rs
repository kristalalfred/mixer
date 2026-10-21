use clap::{Parser, Subcommand};
use mixer_desk::{DeskError, Report};
use mixer_live::LiveSession;
use mixer_script::{Command, parse_line};
use mixer_sim::Session;
use std::fmt::Display;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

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
Devices and apps are named in full or by a unique part, quoted when the name has spaces.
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

type Execute<'a> = dyn FnMut(&Command) -> Result<Option<Report>, DeskError> + 'a;

fn main() -> ExitCode {
    match Cli::parse().mode {
        Mode::Sim { script } => simulate(&script),
        Mode::Live { script } => live(script.as_deref()),
        Mode::Ui { script } => ui(script.as_deref()),
        Mode::Devices => devices(),
    }
}

fn devices() -> ExitCode {
    match mixer_live::list_devices() {
        Ok(text) => {
            print!("{text}");
            match mixer_live::playing_apps() {
                Ok(apps) => println!("apps playing:\n    {}", apps.join("\n    ")),
                Err(error) => println!("apps playing: {error}"),
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn simulate(source: &Path) -> ExitCode {
    let from_stdin = source == Path::new("-");
    let interactive = from_stdin && io::stdin().is_terminal();
    let input: Box<dyn BufRead> = if from_stdin {
        Box::new(io::stdin().lock())
    } else {
        match open(source) {
            Some(input) => input,
            None => return ExitCode::from(2),
        }
    };

    let mut session = Session::new();
    let mut tally = Tally::default();
    let aborted = run(
        &mut |command| session.execute(command),
        input,
        source.display(),
        interactive,
        &mut tally,
    );

    match session.finish() {
        Ok(paths) => paths
            .iter()
            .for_each(|path| println!("wrote {}", path.display())),
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    }
    conclude(&tally, aborted)
}

fn live(script: Option<&Path>) -> ExitCode {
    let mut session = LiveSession::new();
    let mut tally = Tally::default();
    let mut execute = |command: &Command| session.execute(command);
    let mut aborted = false;
    if let Some(script) = script {
        let Some(input) = open(script) else {
            return ExitCode::from(2);
        };
        aborted = run(&mut execute, input, script.display(), false, &mut tally);
    }
    if !aborted {
        let interactive = io::stdin().is_terminal();
        let input = Box::new(io::stdin().lock());
        aborted = run(&mut execute, input, "stdin", interactive, &mut tally);
    }
    session.finish();
    conclude(&tally, aborted)
}

fn ui(script: Option<&Path>) -> ExitCode {
    let mut session = LiveSession::new();
    if let Some(script) = script {
        let Some(input) = open(script) else {
            return ExitCode::from(2);
        };
        let mut tally = Tally::default();
        if run(
            &mut |command| session.execute(command),
            input,
            script.display(),
            false,
            &mut tally,
        ) {
            session.finish();
            return ExitCode::from(2);
        }
    }
    match mixer_ui::run(session) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn open(path: &Path) -> Option<Box<dyn BufRead>> {
    match File::open(path) {
        Ok(file) => Some(Box::new(BufReader::new(file))),
        Err(error) => {
            eprintln!("error: {}: {error}", path.display());
            None
        }
    }
}

fn conclude(tally: &Tally, aborted: bool) -> ExitCode {
    if tally.passed + tally.failed > 0 {
        println!("{} passed, {} failed", tally.passed, tally.failed);
    }
    if aborted {
        ExitCode::from(2)
    } else if tally.failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run(
    execute: &mut Execute,
    input: Box<dyn BufRead + '_>,
    source: impl Display,
    interactive: bool,
    tally: &mut Tally,
) -> bool {
    prompt(interactive);
    for (index, line) in input.lines().enumerate() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                eprintln!("error: {source}: {error}");
                return true;
            }
        };
        let outcome = parse_line(&line)
            .map_err(|error| error.to_string())
            .and_then(|command| match command {
                Some(command) => execute(&command).map_err(|error| error.to_string()),
                None => Ok(None),
            });
        match outcome {
            Ok(Some(Report::Text(text))) => println!("{text}"),
            Ok(Some(Report::Check { passed: true, text })) => {
                tally.passed += 1;
                println!("ok    {text}");
            }
            Ok(Some(Report::Check {
                passed: false,
                text,
            })) => {
                tally.failed += 1;
                println!("FAIL  {source}:{}: {text}", index + 1);
            }
            Ok(None) => {}
            Err(error) if interactive => eprintln!("error: {error}"),
            Err(error) => {
                eprintln!("error: {source}:{}: {error}", index + 1);
                return true;
            }
        }
        prompt(interactive);
    }
    false
}

fn prompt(interactive: bool) {
    if interactive {
        print!("> ");
        let _ = io::stdout().flush();
    }
}
