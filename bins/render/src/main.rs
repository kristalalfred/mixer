mod scenario;
mod source;

use mixer_engine::{
    BusId, ChannelId, ChannelSpec, Control, ControlError, EngineConfig, OutputReader,
};
use scenario::{Action, BusDef, Scenario};
use source::Source;
use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;

struct Output {
    name: String,
    reader: OutputReader,
    samples: Vec<f32>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [scenario, out_dir] = args.as_slice() else {
        eprintln!("usage: mixer-render <scenario> <output-dir>");
        return ExitCode::from(2);
    };
    match render(Path::new(scenario), Path::new(out_dir)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn render(scenario_path: &Path, out_dir: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(scenario_path)
        .map_err(|error| format!("{}: {error}", scenario_path.display()))?;
    let scenario = scenario::parse(&text, scenario_path.parent().unwrap_or(Path::new(".")))?;

    let (mut engine, mut control, program) = mixer_engine::new(EngineConfig {
        sample_rate: scenario.rate,
        block_size: scenario.block,
        max_channels: scenario.channels.len().max(1),
        max_buses: scenario.buses.len().max(1),
    })
    .map_err(|error| error.to_string())?;

    let mut channels = HashMap::new();
    let mut sources = Vec::new();
    for def in &scenario.channels {
        let source_rate = Source::source_rate(def, scenario.rate)?;
        let (id, writer) = control
            .add_channel(ChannelSpec::new(def.layout, source_rate))
            .map_err(|error| error.to_string())?;
        sources.push(Source::new(def, writer, source_rate, scenario.rate)?);
        channels.insert(def.name.clone(), id);
    }

    let mut outputs = vec![Output {
        name: "program".into(),
        reader: program,
        samples: Vec::new(),
    }];
    let mut buses = HashMap::new();
    for def in &scenario.buses {
        let (id, reader) = match def {
            BusDef::Aux(_) => control.add_aux(),
            BusDef::MixMinus(channel) => control.add_mix_minus(channels[channel]),
        }
        .map_err(|error| error.to_string())?;
        buses.insert(def.name(), id);
        outputs.push(Output {
            name: def.name(),
            reader,
            samples: Vec::new(),
        });
    }

    let blocks = (scenario.duration * scenario.rate as f64 / scenario.block as f64).ceil() as usize;
    let mut events = scenario.events.iter().peekable();
    let mut block = vec![0.0; scenario.block * 2];
    for index in 0..blocks {
        let now = (index * scenario.block) as f64 / scenario.rate as f64;
        while let Some(event) = events.next_if(|event| event.at <= now) {
            apply(&mut control, &channels, &buses, &event.action)
                .map_err(|error| error.to_string())?;
        }
        for source in &mut sources {
            source.feed(scenario.block);
        }
        engine.process();
        for output in &mut outputs {
            let frames = output.reader.read(&mut block);
            output.samples.extend_from_slice(&block[..frames * 2]);
        }
    }

    std::fs::create_dir_all(out_dir).map_err(|error| format!("{}: {error}", out_dir.display()))?;
    for output in &outputs {
        write_wav(
            &out_dir.join(format!("{}.wav", output.name)),
            scenario.rate,
            &output.samples,
        )?;
    }
    report(&scenario, &mut control, &channels, &outputs, out_dir)
}

fn apply(
    control: &mut Control,
    channels: &HashMap<String, ChannelId>,
    buses: &HashMap<String, BusId>,
    action: &Action,
) -> Result<(), ControlError> {
    match action {
        Action::Trim(channel, db) => control.set_trim(channels[channel], *db),
        Action::Fader(channel, db) => control.set_fader(channels[channel], *db),
        Action::Mute(channel, muted) => control.set_mute(channels[channel], *muted),
        Action::Pan(channel, pan) => control.set_pan(channels[channel], *pan),
        Action::Program(channel, assigned) => control.set_program(channels[channel], *assigned),
        Action::Send {
            channel,
            bus,
            db,
            tap,
        } => control.set_send(channels[channel], buses[bus], *db, *tap),
        Action::BusFader(bus, db) => control.set_bus_fader(buses[bus], *db),
        Action::BusMute(bus, muted) => control.set_bus_mute(buses[bus], *muted),
        Action::ProgramFader(db) => control.set_program_fader(*db),
        Action::ProgramMute(muted) => control.set_program_mute(*muted),
    }
}

fn write_wav(path: &Path, rate: u32, samples: &[f32]) -> Result<(), String> {
    let describe = |error: hound::Error| format!("{}: {error}", path.display());
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(describe)?;
    for sample in samples {
        writer.write_sample(*sample).map_err(describe)?;
    }
    writer.finalize().map_err(describe)
}

fn report(
    scenario: &Scenario,
    control: &mut Control,
    channels: &HashMap<String, ChannelId>,
    outputs: &[Output],
    out_dir: &Path,
) -> Result<(), String> {
    println!(
        "rendered {:.1} s at {} Hz in {}-frame blocks",
        scenario.duration, scenario.rate, scenario.block
    );
    let loudness = control.program_meter().loudness;
    println!(
        "{:<10} integrated {:6.1} LUFS   max true peak {:6.1} dBTP",
        "program", loudness.integrated_lufs, loudness.max_true_peak_dbtp
    );
    for def in &scenario.channels {
        let input = control
            .channel_meter(channels[&def.name])
            .map_err(|error| error.to_string())?
            .input;
        println!(
            "{:<10} correction {:+7.1} ppm   buffered {:5.1} ms   underruns {}   resyncs {}",
            def.name, input.correction_ppm, input.buffered_ms, input.underruns, input.resyncs
        );
    }
    for output in outputs {
        println!(
            "wrote {}",
            out_dir.join(format!("{}.wav", output.name)).display()
        );
    }
    Ok(())
}
