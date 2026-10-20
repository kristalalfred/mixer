use crate::drift::{DriftController, MAX_CORRECTION};
use crate::{InputError, InputSpec, InputStatus};
use mixer_dsp::Ramp;
use rtrb::{Consumer, Producer, RingBuffer};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Adjustable, Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};

const FADE_MS: u32 = 10;

pub struct InputStage {
    consumer: Consumer<f32>,
    resampler: Async<f32>,
    controller: DriftController,
    scratch: Vec<f32>,
    fade: Ramp,
    channels: usize,
    block_size: usize,
    source_rate: u32,
    target_frames: usize,
    resync_frames: usize,
    running: bool,
    underruns: u32,
    resyncs: u32,
}

pub(crate) fn build(spec: &InputSpec) -> Result<(Producer<f32>, InputStage), InputError> {
    let parameters = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: None,
        oversampling_factor: 128,
        interpolation: SincInterpolationType::Cubic,
        window: WindowFunction::BlackmanHarris2,
    };
    let resampler = Async::<f32>::new_sinc(
        spec.engine_rate as f64 / spec.source_rate as f64,
        1.0 + 2.0 * MAX_CORRECTION,
        &parameters,
        spec.block_size,
        spec.channels,
        FixedAsync::Output,
    )
    .map_err(InputError::Resampler)?;

    let input_max = resampler.input_frames_max();
    let latency_frames = (spec.latency.as_secs_f64() * spec.source_rate as f64) as usize;
    let target_frames = latency_frames.max(2 * input_max);
    let capacity_frames = (4 * target_frames).max(spec.source_rate as usize);
    let (producer, consumer) = RingBuffer::new(capacity_frames * spec.channels);
    let block_seconds = spec.block_size as f64 / spec.engine_rate as f64;

    let stage = InputStage {
        consumer,
        resampler,
        controller: DriftController::new(spec.source_rate as f64, block_seconds),
        scratch: vec![0.0; input_max * spec.channels],
        fade: Ramp::new(0.0, spec.engine_rate * FADE_MS / 1000),
        channels: spec.channels,
        block_size: spec.block_size,
        source_rate: spec.source_rate,
        target_frames,
        resync_frames: 2 * target_frames + input_max,
        running: false,
        underruns: 0,
        resyncs: 0,
    };
    Ok((producer, stage))
}

impl InputStage {
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn status(&self) -> InputStatus {
        InputStatus {
            running: self.running,
            buffered_ms: self.buffered_frames() as f32 * 1000.0 / self.source_rate as f32,
            correction_ppm: (self.controller.correction() * 1e6) as f32,
            underruns: self.underruns,
            resyncs: self.resyncs,
        }
    }

    pub fn read(&mut self, out: &mut [f32]) {
        debug_assert_eq!(out.len(), self.block_size * self.channels);
        if !self.running && !self.try_start() {
            out.fill(0.0);
            return;
        }

        let needed = self.resampler.input_frames_next();
        let buffered = self.buffered_frames();
        if buffered < needed {
            self.resample(buffered, out);
            self.fade_out_within(out);
            self.running = false;
            self.underruns += 1;
            return;
        }

        self.resample(needed, out);
        self.apply_fade(out);

        let buffered = self.buffered_frames();
        if buffered > self.resync_frames {
            self.skip(buffered - self.target_frames);
            self.controller.start();
            self.resyncs += 1;
        }
        let correction = self.controller.update(self.buffered_frames() as f64);
        let _ = self
            .resampler
            .set_resample_ratio_relative(1.0 / (1.0 + correction), true);
    }

    fn try_start(&mut self) -> bool {
        let buffered = self.buffered_frames();
        if buffered < self.target_frames {
            return false;
        }
        self.skip(buffered - self.target_frames);
        self.resampler.reset();
        self.controller.start();
        self.fade.jump(0.0);
        self.fade.set(1.0);
        self.running = true;
        true
    }

    fn buffered_frames(&self) -> usize {
        self.consumer.slots() / self.channels
    }

    fn skip(&mut self, frames: usize) {
        if let Ok(chunk) = self.consumer.read_chunk(frames * self.channels) {
            chunk.commit_all();
        }
    }

    fn resample(&mut self, available: usize, out: &mut [f32]) {
        let needed = self.resampler.input_frames_next();
        let frames = available.min(needed);
        let samples = frames * self.channels;
        if let Ok(chunk) = self.consumer.read_chunk(samples) {
            let (first, second) = chunk.as_slices();
            self.scratch[..first.len()].copy_from_slice(first);
            self.scratch[first.len()..samples].copy_from_slice(second);
            chunk.commit_all();
        }

        let input = InterleavedSlice::new(&self.scratch[..], self.channels, needed)
            .expect("scratch holds input_frames_max frames");
        let mut output = InterleavedSlice::new_mut(out, self.channels, self.block_size)
            .expect("out holds one block");
        let indexing = Indexing::new().partial_len(frames);
        let indexing = (frames < needed).then_some(&indexing);
        if self
            .resampler
            .process_into_buffer(&input, &mut output, indexing)
            .is_err()
        {
            out.fill(0.0);
        }
    }

    fn fade_out_within(&mut self, out: &mut [f32]) {
        let start = self.fade.current();
        let frames = self.block_size as f32;
        for (index, frame) in out.chunks_exact_mut(self.channels).enumerate() {
            let gain = start * (1.0 - (index + 1) as f32 / frames);
            frame.iter_mut().for_each(|sample| *sample *= gain);
        }
        self.fade.jump(0.0);
    }

    fn apply_fade(&mut self, out: &mut [f32]) {
        if self.fade.is_settled() && self.fade.current() == 1.0 {
            return;
        }
        for frame in out.chunks_exact_mut(self.channels) {
            let gain = self.fade.advance();
            frame.iter_mut().for_each(|sample| *sample *= gain);
        }
    }
}
