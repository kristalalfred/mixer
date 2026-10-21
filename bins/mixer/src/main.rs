use mixer_desk::Report;
use mixer_script::parse_line;
use mixer_sim::Session;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::process::ExitCode;

const USAGE: &str = "\
usage: mixer <script>    run a script
       mixer -           read commands from stdin

engine [rate <hz>] [block <frames>] [channels <n>] [buses <n>] [period <time>]
channel <name> mono|stereo <source> [rate <hz>] [drift <ppm>] [latency <time>] [packet <time>]
        source: tone <hz> <dbfs> | wav <path> | silence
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
play <output> [rate <hz>] [drift <ppm>] [period <time>] [latency <time>]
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
Outputs are program, auxes and mix-minus buses. Window metrics cover the last run.";

struct Tally {
    passed: usize,
    failed: usize,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let source = match args.as_slice() {
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [source] => source.clone(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    let interactive = source == "-" && io::stdin().is_terminal();
    let input: Box<dyn BufRead> = if source == "-" {
        Box::new(io::stdin().lock())
    } else {
        match File::open(&source) {
            Ok(file) => Box::new(BufReader::new(file)),
            Err(error) => {
                eprintln!("error: {source}: {error}");
                return ExitCode::from(2);
            }
        }
    };

    let mut session = Session::new();
    let mut tally = Tally {
        passed: 0,
        failed: 0,
    };
    let aborted = run(&mut session, input, &source, interactive, &mut tally);

    match session.finish() {
        Ok(paths) => paths
            .iter()
            .for_each(|path| println!("wrote {}", path.display())),
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    }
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
    session: &mut Session,
    input: Box<dyn BufRead>,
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
                Some(command) => session.execute(&command).map_err(|error| error.to_string()),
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
