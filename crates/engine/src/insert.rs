use crate::Layout;

// Claude: the engine calls process on its audio thread with exactly one block of
// the channel's audio, interleaved in the layout the insert was built for, so it
// must not allocate, lock or block. It is built on the control thread and dropped
// there by Control, or wherever the engine is dropped if Control went first.
// retire runs exactly once after the last process call, on the audio thread or on
// the thread dropping the engine, before the engine hands the insert back to
// Control; has_insert stays true until Control has dropped it.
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
