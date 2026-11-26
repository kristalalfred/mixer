use ebur128::{EbuR128, Mode, energy_to_loudness};

const WINDOW_MS: u32 = 100;
const MOMENTARY_WINDOWS: usize = 4;
const SHORT_TERM_WINDOWS: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Loudness {
    pub momentary_lufs: f64,
    pub short_term_lufs: f64,
    pub integrated_lufs: f64,
    pub true_peak_dbtp: f64,
    pub max_true_peak_dbtp: f64,
}

impl Default for Loudness {
    fn default() -> Self {
        Self {
            momentary_lufs: f64::NEG_INFINITY,
            short_term_lufs: f64::NEG_INFINITY,
            integrated_lufs: f64::NEG_INFINITY,
            true_peak_dbtp: f64::NEG_INFINITY,
            max_true_peak_dbtp: f64::NEG_INFINITY,
        }
    }
}

pub struct LoudnessMeter {
    r128: EbuR128,
    window_frames: usize,
    frames_until_window: usize,
    window_energies: [f64; SHORT_TERM_WINDOWS],
    next_window: usize,
    window_true_peak: f64,
    reading: Loudness,
}

impl LoudnessMeter {
    pub fn new(sample_rate: u32) -> Self {
        let r128 = EbuR128::new(2, sample_rate, Mode::I | Mode::TRUE_PEAK | Mode::HISTOGRAM)
            .expect("stereo at any supported sample rate is a valid ebur128 configuration");
        let window_frames = (sample_rate * WINDOW_MS / 1000) as usize;
        Self {
            r128,
            window_frames,
            frames_until_window: window_frames,
            window_energies: [0.0; SHORT_TERM_WINDOWS],
            next_window: 0,
            window_true_peak: 0.0,
            reading: Loudness::default(),
        }
    }

    pub fn process(&mut self, interleaved_stereo: &[f32]) {
        let mut rest = interleaved_stereo;
        while !rest.is_empty() {
            let frames = (rest.len() / 2).min(self.frames_until_window);
            let (now, later) = rest.split_at(frames * 2);
            if self.r128.add_frames_f32(now).is_ok() {
                for channel in 0..2 {
                    if let Ok(peak) = self.r128.prev_true_peak(channel) {
                        self.window_true_peak = self.window_true_peak.max(peak);
                    }
                }
            }
            self.frames_until_window -= frames;
            if self.frames_until_window == 0 {
                self.close_window();
            }
            rest = later;
        }
    }

    pub fn reading(&self) -> Loudness {
        self.reading
    }

    // Claude: ebur128 recomputes momentary and short-term loudness by scanning up to
    // 3 s of audio on every read. Reading one 100 ms window per window and averaging
    // the window energies here keeps the work per block small and gives the same values.
    fn close_window(&mut self) {
        let energy = self
            .r128
            .loudness_window(WINDOW_MS)
            .map(loudness_to_energy)
            .unwrap_or(0.0);
        self.window_energies[self.next_window] = energy;
        self.next_window = (self.next_window + 1) % SHORT_TERM_WINDOWS;

        let momentary = (1..=MOMENTARY_WINDOWS)
            .map(|back| {
                self.window_energies
                    [(self.next_window + SHORT_TERM_WINDOWS - back) % SHORT_TERM_WINDOWS]
            })
            .sum::<f64>()
            / MOMENTARY_WINDOWS as f64;
        let short_term = self.window_energies.iter().sum::<f64>() / SHORT_TERM_WINDOWS as f64;
        let true_peak = linear_to_db(self.window_true_peak);

        self.reading = Loudness {
            momentary_lufs: energy_to_lufs(momentary),
            short_term_lufs: energy_to_lufs(short_term),
            integrated_lufs: self.r128.loudness_global().unwrap_or(f64::NEG_INFINITY),
            true_peak_dbtp: true_peak,
            max_true_peak_dbtp: self.reading.max_true_peak_dbtp.max(true_peak),
        };
        self.window_true_peak = 0.0;
        self.frames_until_window = self.window_frames;
    }
}

fn loudness_to_energy(lufs: f64) -> f64 {
    if lufs == f64::NEG_INFINITY {
        0.0
    } else {
        10f64.powf((lufs + 0.691) / 10.0)
    }
}

fn energy_to_lufs(energy: f64) -> f64 {
    if energy <= 0.0 {
        f64::NEG_INFINITY
    } else {
        energy_to_loudness(energy)
    }
}

fn linear_to_db(gain: f64) -> f64 {
    if gain <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * gain.log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATE: u32 = 48_000;

    fn stereo_sine(hz: f64, dbfs: f64, seconds: f64) -> Vec<f32> {
        let amplitude = 10f64.powf(dbfs / 20.0);
        let frames = (seconds * RATE as f64) as usize;
        (0..frames)
            .flat_map(|n| {
                let sample = (amplitude * (TAU * hz * n as f64 / RATE as f64).sin()) as f32;
                [sample, sample]
            })
            .collect()
    }

    #[test]
    fn ebu_tech_3341_case_1_reads_minus_23() {
        let mut meter = LoudnessMeter::new(RATE);
        for block in stereo_sine(1000.0, -23.0, 20.0).chunks(96) {
            meter.process(block);
        }
        let reading = meter.reading();
        assert!((reading.momentary_lufs + 23.0).abs() < 0.1, "{reading:?}");
        assert!((reading.short_term_lufs + 23.0).abs() < 0.1, "{reading:?}");
        assert!((reading.integrated_lufs + 23.0).abs() < 0.1, "{reading:?}");
        assert!((reading.true_peak_dbtp + 23.0).abs() < 0.2, "{reading:?}");
    }

    #[test]
    fn momentary_follows_a_level_change_within_400_ms() {
        let mut meter = LoudnessMeter::new(RATE);
        meter.process(&stereo_sine(1000.0, -40.0, 4.0));
        meter.process(&stereo_sine(1000.0, -20.0, 0.4));
        let reading = meter.reading();
        assert!((reading.momentary_lufs + 20.0).abs() < 0.1, "{reading:?}");
        assert!(reading.short_term_lufs < -25.0, "{reading:?}");
    }

    #[test]
    fn silence_reads_negative_infinity() {
        let mut meter = LoudnessMeter::new(RATE);
        meter.process(&vec![0.0; RATE as usize]);
        assert_eq!(meter.reading(), Loudness::default());
    }
}
