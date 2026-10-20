use std::f64::consts::TAU;

const LOOP_BANDWIDTH_HZ: f64 = 0.05;
const DAMPING: f64 = 0.7;
const SMOOTHING_SECONDS: f64 = 0.5;
const SETTLE_SECONDS: f64 = 0.5;
pub(crate) const MAX_CORRECTION: f64 = 0.002;

pub(crate) struct DriftController {
    reference_frames: f64,
    settle_blocks: u32,
    settle_remaining: u32,
    settle_sum: f64,
    interval_seconds: f64,
    smoothing: f64,
    kp: f64,
    ki: f64,
    smoothed_error: f64,
    integral: f64,
    correction: f64,
}

impl DriftController {
    pub fn new(source_rate: f64, interval_seconds: f64) -> Self {
        // Claude: a correction of 0.0001 means consume 100 ppm faster than nominal.
        // The buffer fill integrates source_rate * (drift - correction), so a PI
        // controller with these gains places the closed-loop poles at LOOP_BANDWIDTH_HZ
        // with DAMPING. The smoothing keeps the packet-rate sawtooth in the fill out of the
        // ratio. Packet arrival is only seen at block granularity, which still leaves a
        // slow wobble of a few hundred ppm with 20 ms packets; removing it needs arrival
        // timestamps from the network side.
        // Settling adopts the average fill after a start as the reference: playback starts
        // just after a packet lands, so the average sits about half a packet lower, and
        // correcting towards the start level would detune the input for several seconds.
        let omega = TAU * LOOP_BANDWIDTH_HZ;
        let settle_blocks = (SETTLE_SECONDS / interval_seconds).ceil().max(1.0) as u32;
        Self {
            reference_frames: 0.0,
            settle_blocks,
            settle_remaining: settle_blocks,
            settle_sum: 0.0,
            interval_seconds,
            smoothing: interval_seconds / (SMOOTHING_SECONDS + interval_seconds),
            kp: 2.0 * DAMPING * omega / source_rate,
            ki: omega * omega / source_rate,
            smoothed_error: 0.0,
            integral: 0.0,
            correction: 0.0,
        }
    }

    pub fn start(&mut self) {
        self.settle_remaining = self.settle_blocks;
        self.settle_sum = 0.0;
        self.smoothed_error = 0.0;
        self.integral = 0.0;
        self.correction = 0.0;
    }

    pub fn update(&mut self, buffered_frames: f64) -> f64 {
        if self.settle_remaining > 0 {
            self.settle_sum += buffered_frames;
            self.settle_remaining -= 1;
            if self.settle_remaining == 0 {
                self.reference_frames = self.settle_sum / self.settle_blocks as f64;
            }
            return self.correction;
        }
        let error = buffered_frames - self.reference_frames;
        self.smoothed_error += self.smoothing * (error - self.smoothed_error);
        let integral_limit = MAX_CORRECTION / self.ki;
        self.integral = (self.integral + self.smoothed_error * self.interval_seconds)
            .clamp(-integral_limit, integral_limit);
        self.correction = (self.kp * self.smoothed_error + self.ki * self.integral)
            .clamp(-MAX_CORRECTION, MAX_CORRECTION);
        self.correction
    }

    pub fn correction(&self) -> f64 {
        self.correction
    }

    #[cfg(test)]
    fn reference_frames(&self) -> f64 {
        self.reference_frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;
    const BLOCK_SECONDS: f64 = 0.001;
    const PACKET_FRAMES: f64 = 960.0;
    const TARGET: f64 = 1920.0;

    struct Run {
        mean_correction_last_minute: f64,
        worst_error_after_settling: f64,
    }

    fn simulate(drift: f64, seconds: f64) -> Run {
        let mut controller = DriftController::new(RATE, BLOCK_SECONDS);
        controller.start();
        let mut produced = 0.0;
        let mut fill = TARGET;
        let mut worst = 0.0f64;
        let mut last_minute = Vec::new();
        let blocks = (seconds / BLOCK_SECONDS) as usize;
        for block in 0..blocks {
            produced += RATE * (1.0 + drift) * BLOCK_SECONDS;
            while produced >= PACKET_FRAMES {
                produced -= PACKET_FRAMES;
                fill += PACKET_FRAMES;
            }
            fill -= RATE * (1.0 + controller.correction()) * BLOCK_SECONDS;
            assert!(fill > 0.0, "buffer ran dry after {block} blocks");
            controller.update(fill);
            let elapsed = block as f64 * BLOCK_SECONDS;
            if elapsed > 120.0 {
                worst = worst.max((fill - controller.reference_frames()).abs());
            }
            if elapsed > seconds - 60.0 {
                last_minute.push(controller.correction());
            }
        }
        Run {
            mean_correction_last_minute: last_minute.iter().sum::<f64>() / last_minute.len() as f64,
            worst_error_after_settling: worst,
        }
    }

    #[test]
    fn tracks_a_fast_source_for_an_hour() {
        let run = simulate(100e-6, 3600.0);
        assert!((run.mean_correction_last_minute - 100e-6).abs() < 1e-6);
        assert!(run.worst_error_after_settling < PACKET_FRAMES);
    }

    #[test]
    fn tracks_a_slow_source() {
        let run = simulate(-1000e-6, 600.0);
        assert!((run.mean_correction_last_minute + 1000e-6).abs() < 1e-6);
        assert!(run.worst_error_after_settling < PACKET_FRAMES);
    }

    #[test]
    fn holds_still_while_settling() {
        let mut controller = DriftController::new(RATE, BLOCK_SECONDS);
        controller.start();
        for _ in 0..400 {
            assert_eq!(controller.update(TARGET - 480.0), 0.0);
        }
    }

    #[test]
    fn saturates_instead_of_running_away() {
        let mut controller = DriftController::new(RATE, BLOCK_SECONDS);
        controller.start();
        for _ in 0..1_000 {
            controller.update(TARGET);
        }
        for _ in 0..100_000 {
            controller.update(TARGET * 10.0);
        }
        assert_eq!(controller.correction(), MAX_CORRECTION);
    }
}
