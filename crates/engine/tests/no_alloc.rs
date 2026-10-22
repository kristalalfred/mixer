use assert_no_alloc::{AllocDisabler, assert_no_alloc, violation_count};
use mixer_engine::{
    ChannelId, ChannelSpec, Control, ControlError, EngineConfig, Insert, InsertId, InsertSpec,
    Layout, Reader, Tap, Writer,
};
use std::time::Duration;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const BLOCK: usize = 48;

fn feed(writers: &mut [Writer], frames: usize, time: Duration) {
    for writer in writers {
        let samples = vec![0.25; frames * writer.channels()];
        writer.push(&samples, time);
    }
}

struct Echo {
    line: Vec<f32>,
    position: usize,
}

impl Insert for Echo {
    fn process(&mut self, audio: &mut [f32]) {
        for sample in audio {
            let delayed = self.line[self.position];
            self.line[self.position] = *sample;
            *sample = 0.5 * (*sample + delayed);
            self.position = (self.position + 1) % self.line.len();
        }
    }

    fn latency(&self) -> u32 {
        RATE / 100
    }
}

fn add_echo(control: &mut Control, channel: ChannelId) -> InsertId {
    control
        .add_insert(channel, |spec: &InsertSpec| {
            Ok::<_, ControlError>(Echo {
                line: vec![0.0; RATE as usize / 100 * spec.layout.channels()],
                position: 0,
            })
        })
        .unwrap()
}

fn drain(readers: &mut [Reader]) {
    let mut block = [0.0; BLOCK * 2];
    for reader in readers {
        while reader.read(&mut block) > 0 {}
    }
}

#[test]
fn processing_never_allocates() {
    let (mut engine, mut control, program) = mixer_engine::new(EngineConfig::default()).unwrap();
    let (host, host_writer) = control
        .add_channel(ChannelSpec::new(Layout::Mono, RATE))
        .unwrap();
    let (guest, guest_writer) = control
        .add_channel(ChannelSpec::new(Layout::Stereo, 44_100))
        .unwrap();
    let (aux, aux_reader) = control.add_aux().unwrap();
    let (_, minus_reader) = control.add_mix_minus(guest).unwrap();
    control.set_send(host, aux, -6.0, Tap::PreFader).unwrap();

    let mut writers = vec![host_writer, guest_writer];
    let mut readers = vec![program, aux_reader, minus_reader];
    feed(&mut writers, RATE as usize / 25, Duration::ZERO);
    let host_echo = add_echo(&mut control, host);
    add_echo(&mut control, host);
    add_echo(&mut control, guest);

    for block in 0..3_000 {
        match block {
            300 => {
                control.remove_insert(host_echo).unwrap();
                let fleeting = add_echo(&mut control, host);
                control.remove_insert(fleeting).unwrap();
            }
            500 => {
                control.set_fader(host, -10.0).unwrap();
                control.set_pan(guest, 0.3).unwrap();
                control.set_mute(guest, true).unwrap();
            }
            1_000 => {
                let (late, writer) = control
                    .add_channel(ChannelSpec::new(Layout::Mono, RATE))
                    .unwrap();
                add_echo(&mut control, late);
                writers.push(writer);
                let (_, reader) = control.add_aux().unwrap();
                readers.push(reader);
            }
            1_500 => {
                control.remove_channel(guest).unwrap();
                control.remove_bus(aux).unwrap();
            }
            _ => {}
        }
        let time = Duration::from_secs_f64((block * BLOCK) as f64 / RATE as f64);
        feed(&mut writers, BLOCK, time);
        assert_no_alloc(|| engine.process(time));
        drain(&mut readers);
        control.program_meter();
    }

    assert_eq!(violation_count(), 0);
}
