use crate::EngineConfig;
use crate::message::BusChange;
use mixer_bridge::Writer;
use mixer_dsp::Ramp;
use mixer_meter::{PeakMeter, block_peak};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BusKind {
    Aux,
    MixMinus { channel_slot: usize },
}

pub(crate) struct Bus {
    pub kind: BusKind,
    pub mix: Vec<f32>,
    pub output: BusOutput,
}

impl Bus {
    pub fn new(kind: BusKind, writer: Writer, config: &EngineConfig) -> Self {
        Self {
            kind,
            mix: vec![0.0; config.block_size * 2],
            output: BusOutput::new(writer, config),
        }
    }
}

pub(crate) struct BusOutput {
    fader: Ramp,
    on: Ramp,
    peak: PeakMeter,
    writer: Writer,
    started: bool,
}

impl BusOutput {
    pub fn new(writer: Writer, config: &EngineConfig) -> Self {
        let ramp_samples = config.ramp_samples();
        Self {
            fader: Ramp::new(1.0, ramp_samples),
            on: Ramp::new(1.0, ramp_samples),
            peak: PeakMeter::new(config.sample_rate, config.block_size),
            writer,
            started: false,
        }
    }

    pub fn apply(&mut self, change: BusChange) {
        match change {
            BusChange::Fader(gain) => self.fader.set(gain),
            BusChange::Mute(muted) => self.on.set(if muted { 0.0 } else { 1.0 }),
        }
    }

    pub fn finish(&mut self, mix: &mut [f32], time: Duration) {
        if !self.started {
            self.started = true;
            self.fader.settle();
            self.on.settle();
        }
        for [left, right] in mix.as_chunks_mut::<2>().0 {
            let gain = self.fader.advance() * self.on.advance();
            *left *= gain;
            *right *= gain;
        }
        self.peak.update(block_peak(mix));
        self.writer.push(mix, time);
    }

    pub fn peak(&self) -> [f32; 2] {
        self.peak.value()
    }

    pub fn dropped_frames(&self) -> u64 {
        self.writer.dropped_frames()
    }
}
