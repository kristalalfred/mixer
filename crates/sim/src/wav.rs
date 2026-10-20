use std::path::Path;

pub(crate) struct WavFile {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

pub(crate) fn read(path: &Path) -> Result<WavFile, String> {
    let describe = |error: hound::Error| format!("{}: {error}", path.display());
    let mut reader = hound::WavReader::open(path).map_err(describe)?;
    let spec = reader.spec();
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(describe)?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 * scale))
                .collect::<Result<_, _>>()
                .map_err(describe)?
        }
    };
    Ok(WavFile {
        rate: spec.sample_rate,
        channels: spec.channels,
        samples,
    })
}

pub(crate) fn write_stereo(path: &Path, rate: u32, samples: &[f32]) -> Result<(), String> {
    let describe = |error: hound::Error| format!("{}: {error}", path.display());
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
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
