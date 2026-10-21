use crate::retimer::{self, Retimer};
use crate::{BridgeError, RetimeSpec};
use rtrb::{Consumer, Producer, RingBuffer};

pub fn ring(channels: usize, capacity_frames: usize) -> (Writer, Reader) {
    assert!(channels > 0, "a ring needs at least one channel");
    let (producer, consumer) = RingBuffer::new(capacity_frames * channels);
    (
        Writer {
            producer,
            channels,
            dropped_frames: 0,
        },
        Reader { consumer, channels },
    )
}

pub struct Writer {
    producer: Producer<f32>,
    channels: usize,
    dropped_frames: u64,
}

impl Writer {
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn push(&mut self, interleaved: &[f32]) -> usize {
        let frames = interleaved.len() / self.channels;
        let accepted = frames.min(self.producer.slots() / self.channels);
        if accepted > 0 {
            self.producer
                .push_entire_slice(&interleaved[..accepted * self.channels])
                .expect("slots were checked above and only this writer pushes");
        }
        self.dropped_frames += (frames - accepted) as u64;
        accepted
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }
}

pub struct Reader {
    consumer: Consumer<f32>,
    channels: usize,
}

impl Reader {
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn available_frames(&self) -> usize {
        self.consumer.slots() / self.channels
    }

    pub fn capacity_frames(&self) -> usize {
        self.consumer.buffer().capacity() / self.channels
    }

    pub fn read(&mut self, interleaved: &mut [f32]) -> usize {
        let frames = (interleaved.len() / self.channels).min(self.available_frames());
        let samples = frames * self.channels;
        if let Ok(chunk) = self.consumer.read_chunk(samples) {
            let (first, second) = chunk.as_slices();
            interleaved[..first.len()].copy_from_slice(first);
            interleaved[first.len()..samples].copy_from_slice(second);
            chunk.commit_all();
        }
        frames
    }

    pub fn retime(self, spec: &RetimeSpec) -> Result<Retimer, BridgeError> {
        retimer::build(self, spec)
    }

    pub(crate) fn skip(&mut self, frames: usize) {
        if let Ok(chunk) = self.consumer.read_chunk(frames * self.channels) {
            chunk.commit_all();
        }
    }
}
