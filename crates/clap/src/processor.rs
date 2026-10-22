use crate::error::Failure;
use crate::host::Host;
use crate::params::Change;
use clack_host::events::Pckn;
use clack_host::events::event_types::ParamValueEvent;
use clack_host::prelude::{
    AudioPortBuffer, AudioPortBufferType, AudioPorts, InputChannel, InputEvents, OutputEvents,
    PluginAudioProcessor, StoppedPluginAudioProcessor,
};
use clack_host::utils::ClapId;
use mixer_engine::{Insert, InsertSpec};
use rtrb::Consumer;

const CHANGES_PER_BLOCK: usize = 64;
const NO_CHANGE: ParamValueEvent = ParamValueEvent::new(0, ClapId::new(0), Pckn::match_all(), 0.0);

pub struct Processor {
    audio: PluginAudioProcessor<Host>,
    channels: usize,
    block: usize,
    input: Box<[f32]>,
    output: Box<[f32]>,
    input_ports: AudioPorts,
    output_ports: AudioPorts,
    changes: Consumer<Change>,
    latency: u32,
}

impl Processor {
    pub(crate) fn new(
        audio: StoppedPluginAudioProcessor<Host>,
        spec: &InsertSpec,
        changes: Consumer<Change>,
        latency: u32,
    ) -> Processor {
        let channels = spec.layout.channels();
        Processor {
            audio: audio.into(),
            channels,
            block: spec.block_size,
            input: vec![0.0; channels * spec.block_size].into_boxed_slice(),
            output: vec![0.0; channels * spec.block_size].into_boxed_slice(),
            input_ports: AudioPorts::with_capacity(channels, 1),
            output_ports: AudioPorts::with_capacity(channels, 1),
            changes,
            latency,
        }
    }

    fn run(&mut self, audio: &mut [f32]) -> Result<(), Failure> {
        let started = self
            .audio
            .ensure_processing_started()
            .map_err(|_| Failure::StartRefused)?;

        let mut events = [NO_CHANGE; CHANGES_PER_BLOCK];
        let mut count = 0;
        while count < CHANGES_PER_BLOCK {
            let Ok(change) = self.changes.pop() else {
                break;
            };
            events[count] = change.event();
            count += 1;
        }
        let events = &events[..count];

        deinterleave(audio, &mut self.input, self.channels, self.block);
        let inputs = self.input_ports.with_input_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_input_only(
                self.input
                    .chunks_exact_mut(self.block)
                    .map(InputChannel::variable),
            ),
        }]);
        let mut outputs = self.output_ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(
                self.output.chunks_exact_mut(self.block),
            ),
        }]);
        started
            .process(
                &inputs,
                &mut outputs,
                &InputEvents::from_buffer(&events),
                &mut OutputEvents::void(),
                None,
                None,
            )
            .map_err(|_| Failure::ProcessFailed)?;
        // Claude: one NaN reaching the mix stays in the loudness meter's filters for good.
        if !self.output.iter().all(|sample| sample.is_finite()) {
            return Err(Failure::InvalidOutput);
        }
        interleave(&self.output, audio, self.channels, self.block);
        Ok(())
    }
}

impl Insert for Processor {
    fn process(&mut self, audio: &mut [f32]) {
        if self
            .audio
            .access_shared_handler(|shared| shared.failure())
            .is_some()
        {
            audio.fill(0.0);
            return;
        }
        if let Err(failure) = self.run(audio) {
            self.audio
                .access_shared_handler(|shared| shared.fail(failure));
            audio.fill(0.0);
        }
    }

    fn latency(&self) -> u32 {
        self.latency
    }

    fn retire(&mut self) {
        self.audio.ensure_processing_stopped();
    }
}

fn deinterleave(interleaved: &[f32], planar: &mut [f32], channels: usize, block: usize) {
    for (channel, plane) in planar.chunks_exact_mut(block).enumerate() {
        for (sample, frame) in plane.iter_mut().zip(interleaved.chunks_exact(channels)) {
            *sample = frame[channel];
        }
    }
}

fn interleave(planar: &[f32], interleaved: &mut [f32], channels: usize, block: usize) {
    for (channel, plane) in planar.chunks_exact(block).enumerate() {
        for (sample, frame) in plane.iter().zip(interleaved.chunks_exact_mut(channels)) {
            frame[channel] = *sample;
        }
    }
}
