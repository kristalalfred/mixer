#[derive(Clone, Debug)]
pub struct Ramp {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
    length: u32,
}

impl Ramp {
    pub fn new(value: f32, length: u32) -> Self {
        Self {
            current: value,
            target: value,
            step: 0.0,
            remaining: 0,
            length: length.max(1),
        }
    }

    pub fn set(&mut self, target: f32) {
        if target == self.target {
            return;
        }
        self.target = target;
        self.remaining = self.length;
        self.step = (target - self.current) / self.length as f32;
    }

    pub fn jump(&mut self, value: f32) {
        self.current = value;
        self.target = value;
        self.remaining = 0;
    }

    pub fn settle(&mut self) {
        self.jump(self.target);
    }

    pub fn advance(&mut self) -> f32 {
        if self.remaining > 0 {
            self.remaining -= 1;
            self.current = if self.remaining == 0 {
                self.target
            } else {
                self.current + self.step
            };
        }
        self.current
    }

    pub fn apply(&mut self, interleaved: &mut [f32], channels: usize) {
        for frame in interleaved.chunks_exact_mut(channels) {
            let gain = self.advance();
            for sample in frame {
                *sample *= gain;
            }
        }
    }

    pub fn current(&self) -> f32 {
        self.current
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn is_settled(&self) -> bool {
        self.remaining == 0
    }

    pub fn is_silent(&self) -> bool {
        self.remaining == 0 && self.current == 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_target_exactly_after_length_samples() {
        let mut ramp = Ramp::new(1.0, 4);
        ramp.set(0.0);
        let values: Vec<f32> = (0..5).map(|_| ramp.advance()).collect();
        assert_eq!(values, [0.75, 0.5, 0.25, 0.0, 0.0]);
        assert!(ramp.is_silent());
    }

    #[test]
    fn retargeting_mid_ramp_starts_from_current_value() {
        let mut ramp = Ramp::new(0.0, 4);
        ramp.set(1.0);
        ramp.advance();
        ramp.advance();
        ramp.set(0.0);
        assert_eq!(ramp.advance(), 0.375);
    }

    #[test]
    fn apply_advances_once_per_frame_across_its_channels() {
        let mut ramp = Ramp::new(1.0, 4);
        ramp.set(0.0);
        let mut stereo = [1.0, 2.0, 1.0, 2.0, 1.0, 2.0];
        ramp.apply(&mut stereo, 2);
        assert_eq!(stereo, [0.75, 1.5, 0.5, 1.0, 0.25, 0.5]);
    }

    #[test]
    fn jump_skips_the_ramp() {
        let mut ramp = Ramp::new(0.0, 100);
        ramp.jump(0.5);
        assert!(ramp.is_settled());
        assert_eq!(ramp.advance(), 0.5);
    }
}
