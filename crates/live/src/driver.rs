use crate::clock;
use crate::stream::{SCRATCH_FRAMES, write_stereo};
use cpal::traits::{DeviceTrait, StreamTrait};
use mixer_engine::{Engine, Reader};
use rtrb::{Consumer, Producer, RingBuffer};
use std::time::{Duration, Instant};

const MAX_DIRECT: usize = 16;
pub(crate) const HANDBACK_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) struct Driver {
    _stream: cpal::Stream,
    changes: Producer<Change>,
    retired: Consumer<Direct>,
    stopped: Consumer<Engine>,
    id: Option<cpal::DeviceId>,
    name: String,
    next_id: u64,
}

enum Change {
    Add(Direct),
    Remove(u64),
    Stop,
}

struct Direct {
    id: u64,
    reader: Reader,
}

struct Render {
    engine: Option<Engine>,
    block: u64,
    rate: u32,
    channels: usize,
    produced: u64,
    consumed: u64,
    outputs: Vec<Direct>,
    changes: Consumer<Change>,
    retire: Producer<Direct>,
    stop: Producer<Engine>,
    stereo: Vec<f32>,
}

impl Driver {
    pub fn start(
        device: &cpal::Device,
        engine: Engine,
        rate: u32,
        period: Option<Duration>,
    ) -> Result<Self, String> {
        let channels = device
            .default_output_config()
            .map_err(|error| error.to_string())?
            .channels();
        let config = cpal::StreamConfig {
            channels,
            sample_rate: rate,
            buffer_size: match period {
                Some(period) => cpal::BufferSize::Fixed(
                    (period.as_secs_f64() * rate as f64).round().max(1.0) as u32,
                ),
                None => cpal::BufferSize::Default,
            },
        };
        let (changes, incoming) = RingBuffer::new(MAX_DIRECT * 2);
        let (retire, retired) = RingBuffer::new(MAX_DIRECT * 2);
        let (stop, stopped) = RingBuffer::new(1);
        let mut render = Render {
            block: engine.block_size() as u64,
            engine: Some(engine),
            rate,
            channels: channels as usize,
            produced: 0,
            consumed: 0,
            outputs: Vec::with_capacity(MAX_DIRECT),
            changes: incoming,
            retire,
            stop,
            stereo: vec![0.0; SCRATCH_FRAMES * 2],
        };
        let name = crate::devices::name(device);
        let reported = name.clone();
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    render.run(data, clock::instant(info.timestamp().playback));
                },
                move |error| eprintln!("{reported}: {error}"),
                None,
            )
            .map_err(|error| format!("cannot clock from {name}: {error}"))?;
        stream
            .play()
            .map_err(|error| format!("cannot start {name}: {error}"))?;
        Ok(Self {
            _stream: stream,
            changes,
            retired,
            stopped,
            id: device.id().ok(),
            name,
            next_id: 0,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is(&self, device: &cpal::Device) -> bool {
        self.id.is_some() && device.id().ok() == self.id
    }

    pub fn add(&mut self, reader: Reader) -> Result<u64, Reader> {
        self.reclaim();
        self.next_id += 1;
        let id = self.next_id;
        self.changes
            .push(Change::Add(Direct { id, reader }))
            .map(|()| id)
            .map_err(|rtrb::PushError::Full(change)| match change {
                Change::Add(direct) => direct.reader,
                Change::Remove(_) | Change::Stop => unreachable!("only an addition was pushed"),
            })
    }

    pub fn remove(&mut self, id: u64) {
        self.reclaim();
        let _ = self.changes.push(Change::Remove(id));
    }

    pub fn take(&mut self, id: u64) -> Option<Reader> {
        self.reclaim();
        self.changes.push(Change::Remove(id)).ok()?;
        let deadline = Instant::now() + HANDBACK_TIMEOUT;
        while Instant::now() < deadline {
            while let Ok(direct) = self.retired.pop() {
                if direct.id == id {
                    return Some(direct.reader);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    // Claude: the engine comes back here so whoever stops the mixer can drop it on
    // this thread, instead of wherever the audio device lets go of its callback.
    pub fn stop(&mut self) -> Option<Engine> {
        self.changes.push(Change::Stop).ok()?;
        let deadline = Instant::now() + HANDBACK_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(engine) = self.stopped.pop() {
                return Some(engine);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    fn reclaim(&mut self) {
        while self.retired.pop().is_ok() {}
    }
}

impl Render {
    fn run(&mut self, data: &mut [f32], playback: Duration) {
        self.apply_changes();
        let Some(engine) = &mut self.engine else {
            data.fill(0.0);
            return;
        };
        let frames = data.len() / self.channels;
        while self.produced < self.consumed + frames as u64 {
            let ahead = (self.produced - self.consumed) as usize;
            engine.process(clock::after(playback, ahead, self.rate));
            self.produced += self.block;
        }
        self.consumed += frames as u64;

        data.fill(0.0);
        for output in &mut self.outputs {
            let mut done = 0;
            while done < frames {
                let count = (frames - done).min(SCRATCH_FRAMES);
                let stereo = &mut self.stereo[..count * 2];
                let read = output.reader.read(stereo);
                stereo[read * 2..].fill(0.0);
                let span = &mut data[done * self.channels..(done + count) * self.channels];
                write_stereo(span, stereo, self.channels, true);
                done += count;
            }
        }
    }

    // Claude: a bus nobody reads keeps filling its ring, so a direct output skips what
    // piled up and keeps only the engine's lead over this device.
    fn apply_changes(&mut self) {
        while let Ok(change) = self.changes.pop() {
            match change {
                Change::Add(mut direct) => {
                    let lead = (self.produced - self.consumed) as usize;
                    let stale = direct.reader.available_frames().saturating_sub(lead);
                    direct.reader.skip(stale);
                    if self.outputs.len() < self.outputs.capacity() {
                        self.outputs.push(direct);
                    } else {
                        let _ = self.retire.push(direct);
                    }
                }
                Change::Remove(id) => {
                    if let Some(index) = self.outputs.iter().position(|output| output.id == id) {
                        let _ = self.retire.push(self.outputs.swap_remove(index));
                    }
                }
                Change::Stop => {
                    if let Some(engine) = self.engine.take()
                        && let Err(rtrb::PushError::Full(engine)) = self.stop.push(engine)
                    {
                        self.engine = Some(engine);
                    }
                }
            }
        }
    }
}
