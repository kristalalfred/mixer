use crate::EngineConfig;
use crate::chain::InsertChain;
use crate::input::Input;
use mixer_dsp::Ramp;
use mixer_meter::PeakMeter;
use mixer_strip::{Layout, Strip};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Tap {
    #[serde(rename = "pre")]
    PreFader,
    #[serde(rename = "post")]
    PostFader,
}

pub(crate) struct Send {
    gain: Ramp,
    tap: Tap,
}

impl Send {
    fn off(ramp_samples: u32) -> Self {
        Self {
            gain: Ramp::new(0.0, ramp_samples),
            tap: Tap::PostFader,
        }
    }

    pub fn set(&mut self, gain: f32, tap: Tap) {
        self.gain.set(gain);
        self.tap = tap;
    }
}

pub(crate) struct Channel {
    input: Input,
    trim: Ramp,
    inserts: InsertChain,
    strip: Strip,
    program: Ramp,
    sends: Vec<Send>,
    input_block: Vec<f32>,
    pre: Vec<f32>,
    post: Vec<f32>,
    contribution: Vec<f32>,
    peak: PeakMeter,
    ramp_samples: u32,
    started: bool,
    removing: bool,
}

impl Channel {
    pub fn new(input: Input, layout: Layout, config: &EngineConfig) -> Self {
        let ramp_samples = config.ramp_samples();
        let stereo_block = config.block_size * 2;
        Self {
            input,
            trim: Ramp::new(1.0, ramp_samples),
            inserts: InsertChain::new(layout, config),
            strip: Strip::new(layout, ramp_samples),
            program: Ramp::new(1.0, ramp_samples),
            sends: (0..config.max_buses)
                .map(|_| Send::off(ramp_samples))
                .collect(),
            input_block: vec![0.0; config.block_size * layout.channels()],
            pre: vec![0.0; stereo_block],
            post: vec![0.0; stereo_block],
            contribution: vec![0.0; stereo_block],
            peak: PeakMeter::new(config.sample_rate, config.block_size),
            ramp_samples,
            started: false,
            removing: false,
        }
    }

    pub fn set_trim(&mut self, gain: f32) {
        self.trim.set(gain);
    }

    pub fn inserts_mut(&mut self) -> &mut InsertChain {
        &mut self.inserts
    }

    pub fn strip_mut(&mut self) -> &mut Strip {
        &mut self.strip
    }

    pub fn set_program(&mut self, assigned: bool) {
        self.program.set(if assigned { 1.0 } else { 0.0 });
    }

    pub fn send_mut(&mut self, bus_slot: usize) -> &mut Send {
        &mut self.sends[bus_slot]
    }

    pub fn clear_send(&mut self, bus_slot: usize) {
        self.sends[bus_slot] = Send::off(self.ramp_samples);
    }

    pub fn remove(&mut self) {
        self.removing = true;
        self.strip.fade_out();
    }

    pub fn is_removed(&self) -> bool {
        self.removing && self.strip.is_faded_out()
    }

    pub fn contribution(&self) -> &[f32] {
        &self.contribution
    }

    pub fn peak(&self) -> [f32; 2] {
        self.peak.value()
    }

    pub fn input(&self) -> &Input {
        &self.input
    }

    // Claude: settings given before the first block take hold at once; only the
    // fade-in that every new channel gets still ramps.
    pub fn process(&mut self, time: Duration) {
        if !self.started {
            self.started = true;
            self.trim.settle();
            self.strip.settle();
            self.program.settle();
            for send in &mut self.sends {
                send.gain.settle();
            }
        }
        self.input.read(&mut self.input_block, time);
        self.trim
            .apply(&mut self.input_block, self.strip.layout().channels());
        self.inserts.process(&mut self.input_block);
        let peak = self
            .strip
            .process(&self.input_block, &mut self.pre, &mut self.post);
        self.peak.update(peak);
        let contributions = self.contribution.as_chunks_mut::<2>().0;
        for (contribution, [left, right]) in
            contributions.iter_mut().zip(self.post.as_chunks::<2>().0)
        {
            let gain = self.program.advance();
            *contribution = [left * gain, right * gain];
        }
    }

    pub fn add_send(&mut self, bus_slot: usize, bus: &mut [f32]) {
        let send = &mut self.sends[bus_slot];
        if send.gain.is_silent() {
            return;
        }
        let source = match send.tap {
            Tap::PreFader => &self.pre,
            Tap::PostFader => &self.post,
        };
        for ([out_left, out_right], [left, right]) in bus
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(source.as_chunks::<2>().0)
        {
            let gain = send.gain.advance();
            *out_left += left * gain;
            *out_right += right * gain;
        }
    }
}
