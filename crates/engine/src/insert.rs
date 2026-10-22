use crate::Layout;

// Claude: the engine calls process on its audio thread with exactly one block of
// the channel's audio, interleaved in the layout the insert was built for, so it
// must not allocate, lock or block. It is built and dropped on the control thread.
// retire runs once on the audio thread after the last process call when the engine
// removes the insert or its channel, but not when the engine itself is dropped.
pub trait Insert: Send {
    fn process(&mut self, audio: &mut [f32]);

    fn latency(&self) -> u32 {
        0
    }

    fn retire(&mut self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InsertSpec {
    pub sample_rate: u32,
    pub block_size: usize,
    pub layout: Layout,
}
