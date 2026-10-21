use crate::clock;
use crate::driver::HANDBACK_TIMEOUT;
use cpal::traits::{DeviceTrait, StreamTrait};
use mixer_engine::{Reader, RetimeSpec, Retimer, StatusHandle, Writer};
use rtrb::{Consumer, RingBuffer};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const SCRATCH_FRAMES: usize = 4096;
const RETIME_BLOCK: usize = 64;

pub(crate) struct Listening {
    _stream: cpal::Stream,
}

pub(crate) struct Playing {
    _stream: cpal::Stream,
    pub status: StatusHandle,
    leave: Arc<AtomicBool>,
    departure: Consumer<Retimer>,
}

impl Playing {
    pub fn stop(mut self) -> Option<Reader> {
        self.leave.store(true, Ordering::Release);
        let deadline = Instant::now() + HANDBACK_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(retimer) = self.departure.pop() {
                return Some(retimer.into_reader());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }
}

pub(crate) fn input_config(device: &cpal::Device) -> Result<(u32, usize), String> {
    let config = device
        .default_input_config()
        .map_err(|error| error.to_string())?;
    Ok((config.sample_rate(), config.channels() as usize))
}

pub(crate) fn listen(
    device: &cpal::Device,
    mut writer: Writer,
    device_channels: usize,
) -> Result<Listening, String> {
    let rate = writer.rate();
    let channels = writer.channels();
    let config = cpal::StreamConfig {
        channels: device_channels as u16,
        sample_rate: rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let mut scratch = vec![0.0f32; SCRATCH_FRAMES * channels];
    let name = crate::devices::name(device);
    let reported = name.clone();
    let stream = device
        .build_input_stream(
            config,
            move |data: &[f32], info: &cpal::InputCallbackInfo| {
                let capture = clock::instant(info.timestamp().capture);
                let frames = data.len() / device_channels;
                let mut done = 0;
                while done < frames {
                    let count = (frames - done).min(SCRATCH_FRAMES);
                    let span = &data[done * device_channels..(done + count) * device_channels];
                    for (frame, out) in span
                        .chunks_exact(device_channels)
                        .zip(scratch.chunks_exact_mut(channels))
                    {
                        out[0] = frame[0];
                        if channels == 2 {
                            out[1] = frame[device_channels.min(2) - 1];
                        }
                    }
                    writer.push(
                        &scratch[..count * channels],
                        clock::after(capture, done, rate),
                    );
                    done += count;
                }
            },
            move |error| eprintln!("{reported}: {error}"),
            None,
        )
        .map_err(|error| format!("cannot listen to {name}: {error}"))?;
    stream
        .play()
        .map_err(|error| format!("cannot start {name}: {error}"))?;
    Ok(Listening { _stream: stream })
}

pub(crate) fn play(
    device: &cpal::Device,
    reader: Reader,
    latency: Duration,
) -> Result<Playing, (Reader, String)> {
    let name = crate::devices::name(device);
    let config = match device.default_output_config() {
        Ok(config) => config,
        Err(error) => return Err((reader, format!("cannot play on {name}: {error}"))),
    };
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    let spec = RetimeSpec {
        read_rate: rate,
        block_size: RETIME_BLOCK,
        latency,
    };
    let retimer = reader
        .retime(&spec)
        .map_err(|(reader, error)| (reader, error.to_string()))?;
    let status = retimer.status_handle();

    // Claude: the retimer reaches the callback through a queue so that a stream which
    // fails to build hands it back, and the bus can still be played elsewhere.
    let (mut handoff, mut arrival) = RingBuffer::<Retimer>::new(1);
    let (mut handback, departure) = RingBuffer::<Retimer>::new(1);
    let leave = Arc::new(AtomicBool::new(false));
    let leaving = Arc::clone(&leave);
    let mut retimer_in_callback: Option<Retimer> = None;
    let mut stereo = vec![0.0f32; SCRATCH_FRAMES * 2];
    let reported = name.clone();
    let stream = device.build_output_stream(
        cpal::StreamConfig {
            channels: channels as u16,
            sample_rate: rate,
            buffer_size: cpal::BufferSize::Default,
        },
        move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
            if retimer_in_callback.is_none() {
                retimer_in_callback = arrival.pop().ok();
            }
            if leaving.load(Ordering::Acquire) {
                if let Some(retimer) = retimer_in_callback.take() {
                    let _ = handback.push(retimer);
                }
                data.fill(0.0);
                return;
            }
            let Some(retimer) = &mut retimer_in_callback else {
                data.fill(0.0);
                return;
            };
            let playback = clock::instant(info.timestamp().playback);
            let frames = data.len() / channels;
            let mut done = 0;
            while done < frames {
                let count = (frames - done).min(SCRATCH_FRAMES);
                let chunk = &mut stereo[..count * 2];
                retimer.read(chunk, clock::after(playback, done, rate));
                let span = &mut data[done * channels..(done + count) * channels];
                write_stereo(span, chunk, channels, false);
                done += count;
            }
        },
        move |error| eprintln!("{reported}: {error}"),
        None,
    );
    let started = match stream {
        Ok(stream) => stream
            .play()
            .map(|()| stream)
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    let stream = match started {
        Ok(stream) => stream,
        Err(error) => {
            return Err((
                retimer.into_reader(),
                format!("cannot play on {name}: {error}"),
            ));
        }
    };
    if handoff.push(retimer).is_err() {
        unreachable!("the handoff queue starts empty");
    }
    Ok(Playing {
        _stream: stream,
        status,
        leave,
        departure,
    })
}

pub(crate) fn write_stereo(device: &mut [f32], stereo: &[f32], channels: usize, add: bool) {
    for (frame, [left, right]) in device
        .chunks_exact_mut(channels)
        .zip(stereo.as_chunks::<2>().0)
    {
        let values: [f32; 2] = if channels == 1 {
            [(left + right) * 0.5, 0.0]
        } else {
            [*left, *right]
        };
        for (sample, value) in frame.iter_mut().zip(values) {
            if add {
                *sample += value;
            } else {
                *sample = value;
            }
        }
        if !add {
            frame.iter_mut().skip(2).for_each(|sample| *sample = 0.0);
        }
    }
}
