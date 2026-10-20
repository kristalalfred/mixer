const FALL_DB: f32 = 20.0;
const FALL_SECONDS: f32 = 1.7;

pub fn block_peak(interleaved_stereo: &[f32]) -> [f32; 2] {
    interleaved_stereo.as_chunks::<2>().0.iter().fold(
        [0.0f32; 2],
        |[left_peak, right_peak], [left, right]| {
            [left_peak.max(left.abs()), right_peak.max(right.abs())]
        },
    )
}

#[derive(Clone, Debug)]
pub struct PeakMeter {
    value: [f32; 2],
    fall_per_block: f32,
}

impl PeakMeter {
    pub fn new(sample_rate: u32, block_size: usize) -> Self {
        let block_seconds = block_size as f32 / sample_rate as f32;
        let fall_db = FALL_DB * block_seconds / FALL_SECONDS;
        Self {
            value: [0.0; 2],
            fall_per_block: 10f32.powf(-fall_db / 20.0),
        }
    }

    pub fn update(&mut self, block_peak: [f32; 2]) {
        for (value, peak) in self.value.iter_mut().zip(block_peak) {
            *value = peak.max(*value * self.fall_per_block);
        }
    }

    pub fn value(&self) -> [f32; 2] {
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_peak_tracks_each_side() {
        assert_eq!(block_peak(&[0.1, -0.5, -0.3, 0.2]), [0.3, 0.5]);
    }

    #[test]
    fn rises_instantly_and_falls_20_db_in_1_7_seconds() {
        let mut meter = PeakMeter::new(48_000, 48);
        meter.update([1.0, 0.5]);
        assert_eq!(meter.value(), [1.0, 0.5]);
        for _ in 0..1_700 {
            meter.update([0.0, 0.0]);
        }
        assert!((meter.value()[0] - 0.1).abs() < 1e-3);
    }
}
