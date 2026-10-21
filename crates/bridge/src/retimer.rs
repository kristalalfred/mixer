use crate::drift::{DriftController, MAX_CORRECTION};
use crate::ring::Reader;
use crate::{BridgeError, RetimeSpec, RetimeStatus};
use mixer_dsp::Ramp;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Adjustable, Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};
use std::time::Duration;

const FADE_MS: u32 = 10;

pub struct Retimer {
    reader: Reader,
    resampler: Async<f32>,
    controller: DriftController,
    scratch: Vec<f32>,
    fade: Ramp,
    channels: usize,
    block_size: usize,
    write_rate: u32,
    target_frames: usize,
    resync_frames: usize,
    running: bool,
    underruns: u32,
    resyncs: u32,
}

pub(crate) fn build(reader: Reader, spec: &RetimeSpec) -> Result<Retimer, BridgeError> {
    if spec.read_rate == 0 {
        return Err(BridgeError::InvalidSpec("sample rates must be positive"));
    }
    if spec.block_size == 0 {
        return Err(BridgeError::InvalidSpec("block size must be positive"));
    }
    let channels = reader.channels();
    let write_rate = reader.rate();
    let parameters = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: None,
        oversampling_factor: 128,
        interpolation: SincInterpolationType::Cubic,
        window: WindowFunction::BlackmanHarris2,
    };
    let resampler = Async::<f32>::new_sinc(
        spec.read_rate as f64 / write_rate as f64,
        1.0 + 2.0 * MAX_CORRECTION,
        &parameters,
        spec.block_size,
        channels,
        FixedAsync::Output,
    )
    .map_err(BridgeError::Resampler)?;

    let input_max = resampler.input_frames_max();
    let latency_frames = (spec.latency.as_secs_f64() * write_rate as f64) as usize;
    let target_frames = latency_frames.max(2 * input_max);
    if reader.capacity_frames() < 4 * target_frames {
        return Err(BridgeError::InvalidSpec(
            "the ring is too small for this latency",
        ));
    }
    let block_seconds = spec.block_size as f64 / spec.read_rate as f64;

    Ok(Retimer {
        reader,
        resampler,
        controller: DriftController::new(write_rate as f64, block_seconds),
        scratch: vec![0.0; input_max * channels],
        fade: Ramp::new(0.0, spec.read_rate * FADE_MS / 1000),
        channels,
        block_size: spec.block_size,
        write_rate,
        target_frames,
        resync_frames: 2 * target_frames + input_max,
        running: false,
        underruns: 0,
        resyncs: 0,
    })
}

impl Retimer {
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn status(&self) -> RetimeStatus {
        RetimeStatus {
            running: self.running,
            buffered_ms: self.buffered_frames() as f32 * 1000.0 / self.write_rate as f32,
            correction_ppm: (self.controller.correction() * 1e6) as f32,
            underruns: self.underruns,
            resyncs: self.resyncs,
        }
    }

    pub fn read(&mut self, out: &mut [f32], time: Duration) {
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
        let correction = self.controller.update(self.reader.fill_at(time));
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
        self.reader.available_frames()
    }

    fn skip(&mut self, frames: usize) {
        self.reader.skip(frames);
    }

    fn resample(&mut self, available: usize, out: &mut [f32]) {
        let needed = self.resampler.input_frames_next();
        let frames = available.min(needed);
        self.reader
            .read(&mut self.scratch[..frames * self.channels]);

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
