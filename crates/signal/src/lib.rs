mod feed;
pub mod wav;

pub use feed::{Feed, Signal, at};

use mixer_script::{ChannelDecl, Layout};

pub fn from_decl(decl: &ChannelDecl, engine_rate: u32) -> Result<(Signal, u32), String> {
    let channels = match decl.layout {
        Layout::Mono => 1,
        Layout::Stereo => 2,
    };
    let generated_rate = decl.rate.unwrap_or(engine_rate);
    Ok(match &decl.signal {
        mixer_script::Signal::Tone { hz, dbfs } => (
            Signal::Tone {
                step: std::f64::consts::TAU * hz / generated_rate as f64,
                amplitude: 10f32.powf(dbfs / 20.0),
                phase: 0.0,
            },
            generated_rate,
        ),
        mixer_script::Signal::Silence => (Signal::Silence, generated_rate),
        mixer_script::Signal::Wav(_) if decl.rate.is_some() => {
            return Err("a wav source plays at the file's own rate".to_string());
        }
        mixer_script::Signal::Device(device) | mixer_script::Signal::App(device) => {
            return Err(format!(
                "{} plays from {device}, not a generator",
                decl.name
            ));
        }
        mixer_script::Signal::Wav(path) => {
            let file = wav::read(path)?;
            if file.channels as usize != channels {
                return Err(format!(
                    "{} has {} channels but {} is declared with {channels}",
                    path.display(),
                    file.channels,
                    decl.name
                ));
            }
            (
                Signal::Recording {
                    samples: file.samples,
                    position: 0,
                },
                file.rate,
            )
        }
    })
}
