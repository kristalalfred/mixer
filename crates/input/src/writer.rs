use rtrb::Producer;

pub struct InputWriter {
    producer: Producer<f32>,
    channels: usize,
    dropped_frames: u64,
}

impl InputWriter {
    pub(crate) fn new(producer: Producer<f32>, channels: usize) -> Self {
        Self {
            producer,
            channels,
            dropped_frames: 0,
        }
    }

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
