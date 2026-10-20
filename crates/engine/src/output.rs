use rtrb::{Consumer, Producer, RingBuffer};

pub(crate) fn output(capacity_frames: usize) -> (OutputWriter, OutputReader) {
    let (producer, consumer) = RingBuffer::new(capacity_frames * 2);
    (
        OutputWriter {
            producer,
            dropped_frames: 0,
        },
        OutputReader { consumer },
    )
}

pub struct OutputReader {
    consumer: Consumer<f32>,
}

impl OutputReader {
    pub fn available_frames(&self) -> usize {
        self.consumer.slots() / 2
    }

    pub fn read(&mut self, interleaved_stereo: &mut [f32]) -> usize {
        let frames = (interleaved_stereo.len() / 2).min(self.available_frames());
        let samples = frames * 2;
        if let Ok(chunk) = self.consumer.read_chunk(samples) {
            let (first, second) = chunk.as_slices();
            interleaved_stereo[..first.len()].copy_from_slice(first);
            interleaved_stereo[first.len()..samples].copy_from_slice(second);
            chunk.commit_all();
        }
        frames
    }
}

pub(crate) struct OutputWriter {
    producer: Producer<f32>,
    dropped_frames: u64,
}

impl OutputWriter {
    pub fn write(&mut self, interleaved_stereo: &[f32]) {
        if self.producer.push_entire_slice(interleaved_stereo).is_err() {
            self.dropped_frames += (interleaved_stereo.len() / 2) as u64;
        }
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }
}
