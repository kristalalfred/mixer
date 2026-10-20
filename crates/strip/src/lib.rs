use mixer_dsp::{Ramp, constant_power_pan, stereo_balance};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Mono,
    Stereo,
}

impl Layout {
    pub fn channels(self) -> usize {
        match self {
            Layout::Mono => 1,
            Layout::Stereo => 2,
        }
    }

    fn pan_gains(self, pan: f32) -> (f32, f32) {
        match self {
            Layout::Mono => constant_power_pan(pan),
            Layout::Stereo => stereo_balance(pan),
        }
    }
}

pub struct Strip {
    layout: Layout,
    trim: Ramp,
    on: Ramp,
    pan_left: Ramp,
    pan_right: Ramp,
    fader: Ramp,
    muted: bool,
    present: bool,
}

impl Strip {
    pub fn new(layout: Layout, ramp_samples: u32) -> Self {
        let (left, right) = layout.pan_gains(0.0);
        let mut on = Ramp::new(0.0, ramp_samples);
        on.set(1.0);
        Self {
            layout,
            trim: Ramp::new(1.0, ramp_samples),
            on,
            pan_left: Ramp::new(left, ramp_samples),
            pan_right: Ramp::new(right, ramp_samples),
            fader: Ramp::new(1.0, ramp_samples),
            muted: false,
            present: true,
        }
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    pub fn set_trim(&mut self, gain: f32) {
        self.trim.set(gain);
    }

    pub fn set_fader(&mut self, gain: f32) {
        self.fader.set(gain);
    }

    pub fn set_mute(&mut self, muted: bool) {
        self.muted = muted;
        self.update_on();
    }

    pub fn set_pan(&mut self, pan: f32) {
        let (left, right) = self.layout.pan_gains(pan);
        self.pan_left.set(left);
        self.pan_right.set(right);
    }

    pub fn fade_out(&mut self) {
        self.present = false;
        self.update_on();
    }

    pub fn is_faded_out(&self) -> bool {
        !self.present && self.on.is_silent()
    }

    fn update_on(&mut self) {
        let on = self.present && !self.muted;
        self.on.set(if on { 1.0 } else { 0.0 });
    }

    pub fn process(&mut self, input: &[f32], pre: &mut [f32], post: &mut [f32]) -> [f32; 2] {
        let frames = pre.len() / 2;
        debug_assert_eq!(input.len(), frames * self.layout.channels());
        debug_assert_eq!(post.len(), pre.len());

        let mut peak = [0.0f32; 2];
        for frame in 0..frames {
            let trim = self.trim.advance();
            let (left, right) = match self.layout {
                Layout::Mono => {
                    let sample = input[frame] * trim;
                    (sample, sample)
                }
                Layout::Stereo => (input[2 * frame] * trim, input[2 * frame + 1] * trim),
            };
            // Claude: metered before mute so an operator can see a source before opening it.
            peak[0] = peak[0].max(left.abs());
            peak[1] = peak[1].max(right.abs());

            let on = self.on.advance();
            let pre_left = left * on * self.pan_left.advance();
            let pre_right = right * on * self.pan_right.advance();
            pre[2 * frame] = pre_left;
            pre[2 * frame + 1] = pre_right;

            let fader = self.fader.advance();
            post[2 * frame] = pre_left * fader;
            post[2 * frame + 1] = pre_right * fader;
        }
        peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_1_SQRT_2;

    const RAMP: u32 = 48;
    const FRAMES: usize = 480;

    fn run(strip: &mut Strip, input: &[f32]) -> (Vec<f32>, Vec<f32>, [f32; 2]) {
        let frames = input.len() / strip.layout().channels();
        let mut pre = vec![0.0; frames * 2];
        let mut post = vec![0.0; frames * 2];
        let peak = strip.process(input, &mut pre, &mut post);
        (pre, post, peak)
    }

    fn settled(layout: Layout) -> Strip {
        let mut strip = Strip::new(layout, RAMP);
        run(&mut strip, &vec![0.0; FRAMES * layout.channels()]);
        strip
    }

    #[test]
    fn new_strip_fades_in() {
        let mut strip = Strip::new(Layout::Mono, RAMP);
        let (pre, _, _) = run(&mut strip, &[1.0; FRAMES]);
        assert!(pre[0] < 0.1);
        assert!((pre[2 * (FRAMES - 1)] - FRAC_1_SQRT_2).abs() < 1e-6);
    }

    #[test]
    fn fader_scales_post_but_not_pre() {
        let mut strip = settled(Layout::Mono);
        strip.set_fader(0.5);
        let (pre, post, _) = run(&mut strip, &[1.0; FRAMES]);
        let last = 2 * (FRAMES - 1);
        assert!((pre[last] - FRAC_1_SQRT_2).abs() < 1e-6);
        assert!((post[last] - FRAC_1_SQRT_2 / 2.0).abs() < 1e-6);
    }

    #[test]
    fn mute_ramps_instead_of_stepping() {
        let mut strip = settled(Layout::Stereo);
        strip.set_mute(true);
        let (_, post, peak) = run(&mut strip, &[1.0; FRAMES * 2]);
        let largest_step = post
            .chunks(2)
            .zip(post.chunks(2).skip(1))
            .map(|(a, b)| (a[0] - b[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(largest_step <= 1.0 / RAMP as f32 + 1e-6);
        assert_eq!(post[2 * (FRAMES - 1)], 0.0);
        assert_eq!(peak, [1.0, 1.0]);
    }

    #[test]
    fn mono_pans_with_constant_power_and_stereo_balances() {
        let mut mono = settled(Layout::Mono);
        mono.set_pan(-1.0);
        let (pre, _, _) = run(&mut mono, &[1.0; FRAMES]);
        assert!((pre[2 * (FRAMES - 1)] - 1.0).abs() < 1e-6);
        assert!(pre[2 * (FRAMES - 1) + 1].abs() < 1e-6);

        let mut stereo = settled(Layout::Stereo);
        stereo.set_pan(0.5);
        let (pre, _, _) = run(&mut stereo, &[1.0; FRAMES * 2]);
        assert!((pre[2 * (FRAMES - 1)] - 0.5).abs() < 1e-6);
        assert!((pre[2 * (FRAMES - 1) + 1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn fade_out_completes_after_one_ramp() {
        let mut strip = settled(Layout::Mono);
        strip.fade_out();
        assert!(!strip.is_faded_out());
        run(&mut strip, &[1.0; RAMP as usize]);
        assert!(strip.is_faded_out());
    }
}
