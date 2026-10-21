use mixer_desk::{DeskError, Report};
use mixer_live::LiveSession;
use mixer_script::{Command, parse_line};
use mixer_sim::Session;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::process::ExitCode;

const USAGE: &str = "\
usage: mixer <script>          simulate a script
       mixer -                 simulate commands from stdin
       mixer live [<script>]   run a script on this machine's audio devices, then read commands
       mixer ui [<script>]     open the mixer window, after running a script if given
       mixer devices           list audio devices and the apps playing now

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

#[derive(Default)]
struct Tally {
    passed: usize,
    failed: usize,
}

type Execute<'a> = dyn FnMut(&Command) -> Result<Option<Report>, DeskError> + 'a;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        [command] if command == "devices" => match mixer_live::list_devices() {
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
        },
        [command, script @ ..] if command == "live" && script.len() <= 1 => live(script.first()),
        [command, script @ ..] if command == "ui" && script.len() <= 1 => ui(script.first()),
        [source] => simulate(source),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn simulate(source: &str) -> ExitCode {
    let interactive = source == "-" && io::stdin().is_terminal();
    let input: Box<dyn BufRead> = if source == "-" {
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
        source,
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

fn live(script: Option<&String>) -> ExitCode {
    let mut session = LiveSession::new();
    let mut tally = Tally::default();
    let mut execute = |command: &Command| session.execute(command);
    let mut aborted = false;
    if let Some(script) = script {
        let Some(input) = open(script) else {
            return ExitCode::from(2);
        };
        aborted = run(&mut execute, input, script, false, &mut tally);
    }
    if !aborted {
        let interactive = io::stdin().is_terminal();
        let input = Box::new(io::stdin().lock());
        aborted = run(&mut execute, input, "stdin", interactive, &mut tally);
    }
    session.finish();
    conclude(&tally, aborted)
}

fn ui(script: Option<&String>) -> ExitCode {
    let mut session = LiveSession::new();
    if let Some(script) = script {
        let Some(input) = open(script) else {
            return ExitCode::from(2);
        };
        let mut tally = Tally::default();
        if run(
            &mut |command| session.execute(command),
            input,
            script,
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

fn open(path: &str) -> Option<Box<dyn BufRead>> {
    match File::open(path) {
        Ok(file) => Some(Box::new(BufReader::new(file))),
        Err(error) => {
            eprintln!("error: {path}: {error}");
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
    source: &str,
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
