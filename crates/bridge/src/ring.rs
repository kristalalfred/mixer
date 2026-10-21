use crate::retimer::{self, Retimer};
use crate::{BridgeError, RetimeSpec};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub fn ring(channels: usize, rate: u32, capacity_frames: usize) -> (Writer, Reader) {
    assert!(channels > 0, "a ring needs at least one channel");
    assert!(rate > 0, "a ring needs a sample rate");
    let (producer, consumer) = RingBuffer::new(capacity_frames * channels);
    let written_until = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
    (
        Writer {
            producer,
            channels,
            rate,
            written_until: Arc::clone(&written_until),
            dropped_frames: 0,
        },
        Reader {
            consumer,
            channels,
            rate,
            written_until,
        },
    )
}

#[derive(Debug)]
pub struct Writer {
    producer: Producer<f32>,
    channels: usize,
    rate: u32,
    written_until: Arc<AtomicU64>,
    dropped_frames: u64,
}

impl Writer {
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn push(&mut self, interleaved: &[f32], time: Duration) -> usize {
        let frames = interleaved.len() / self.channels;
        let accepted = frames.min(self.producer.slots() / self.channels);
        if accepted > 0 {
            self.producer
                .push_entire_slice(&interleaved[..accepted * self.channels])
                .expect("slots were checked above and only this writer pushes");
            let end = time.as_secs_f64() + accepted as f64 / self.rate as f64;
            self.written_until.store(end.to_bits(), Ordering::Release);
        }
        self.dropped_frames += (frames - accepted) as u64;
        accepted
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }
}

#[derive(Debug)]
pub struct Reader {
    consumer: Consumer<f32>,
    channels: usize,
    rate: u32,
    written_until: Arc<AtomicU64>,
}

impl Reader {
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn rate(&self) -> u32 {
        self.rate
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

    pub fn retime(self, spec: &RetimeSpec) -> Result<Retimer, (Reader, BridgeError)> {
        retimer::build(self, spec)
    }

    pub(crate) fn skip(&mut self, frames: usize) {
        if let Ok(chunk) = self.consumer.read_chunk(frames * self.channels) {
            chunk.commit_all();
        }
    }

    // Claude: the fill a reader sees jumps by a whole push whenever the writer pushes,
    // and when both sides work in similar bursts those jumps beat against each other
    // for minutes at a time. Extrapolating the writer from the time its data ends
    // gives a fill that only moves with the clocks themselves.
    pub(crate) fn fill_at(&self, time: Duration) -> f64 {
        let written_until = f64::from_bits(self.written_until.load(Ordering::Acquire));
        let buffered = self.available_frames() as f64;
        if written_until.is_nan() {
            return buffered;
        }
        buffered + (time.as_secs_f64() - written_until) * self.rate as f64
    }
}
