use mixer_bridge::{Reader, RetimeStatus, Retimer};
use std::time::Duration;

const DIRECT_BACKLOG_BLOCKS: usize = 4;

pub(crate) enum Input {
    Retimed(Box<Retimer>),
    Direct(Direct),
}

impl Input {
    pub fn read(&mut self, out: &mut [f32], time: Duration) {
        match self {
            Input::Retimed(retimer) => retimer.read(out, time),
            Input::Direct(direct) => direct.read(out),
        }
    }

    pub fn status(&self) -> RetimeStatus {
        match self {
            Input::Retimed(retimer) => retimer.status(),
            Input::Direct(direct) => direct.status(),
        }
    }
}

// Claude: a host that pushes each block on the engine's own clock right before
// processing it needs no resampling, so the block is read as it was written. A
// backlog only builds up if the host pushes more than it processes, and dropping
// it keeps the delay from growing.
pub(crate) struct Direct {
    reader: Reader,
    block_frames: usize,
    running: bool,
    underruns: u32,
    resyncs: u32,
}

impl Direct {
    pub fn new(reader: Reader, block_frames: usize) -> Self {
        Self {
            reader,
            block_frames,
            running: false,
            underruns: 0,
            resyncs: 0,
        }
    }

    fn read(&mut self, out: &mut [f32]) {
        let channels = self.reader.channels();
        let wanted = out.len() / channels;
        let frames = self.reader.read(out);
        if frames < wanted {
            out[frames * channels..].fill(0.0);
            if self.running {
                self.underruns += 1;
            }
            self.running = false;
        } else {
            self.running = true;
        }
        let backlog = self.reader.available_frames();
        if backlog > DIRECT_BACKLOG_BLOCKS * self.block_frames {
            self.reader.skip(backlog);
            self.resyncs += 1;
        }
    }

    fn status(&self) -> RetimeStatus {
        RetimeStatus {
            running: self.running,
            buffered_ms: self.reader.available_frames() as f32 * 1000.0 / self.reader.rate() as f32,
            correction_ppm: 0.0,
            underruns: self.underruns,
            resyncs: self.resyncs,
        }
    }
}
