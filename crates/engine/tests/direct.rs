use mixer_engine::{ChannelSpec, EngineConfig, Layout};
use std::f32::consts::FRAC_1_SQRT_2;
use std::time::Duration;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;

fn config() -> EngineConfig {
    EngineConfig {
        sample_rate: RATE,
        block_size: BLOCK,
        ..EngineConfig::default()
    }
}

fn time(block: usize) -> Duration {
    Duration::from_secs_f64((block * BLOCK) as f64 / RATE as f64)
}

#[test]
fn a_direct_input_plays_in_the_block_it_was_pushed() {
    let (mut engine, mut control, mut program) = mixer_engine::new(config()).unwrap();
    let (_, mut writer) = control
        .add_channel(ChannelSpec::direct(Layout::Mono))
        .unwrap();
    let mut out = vec![0.0; 2 * BLOCK];
    for block in 0..10 {
        writer.push(&[0.0; BLOCK], time(block));
        engine.process(time(block));
        program.read(&mut out);
    }
    let mut impulse = [0.0; BLOCK];
    impulse[7] = 1.0;
    writer.push(&impulse, time(10));
    engine.process(time(10));
    assert_eq!(program.read(&mut out), BLOCK);
    let loudest = (0..BLOCK)
        .max_by(|&a, &b| out[2 * a].total_cmp(&out[2 * b]))
        .unwrap();
    assert_eq!(loudest, 7);
    assert!((out[2 * 7] - FRAC_1_SQRT_2).abs() < 1e-6);
}

#[test]
fn a_missed_block_is_an_underrun_and_a_backlog_is_dropped() {
    let (mut engine, mut control, _program) = mixer_engine::new(config()).unwrap();
    let (id, mut writer) = control
        .add_channel(ChannelSpec::direct(Layout::Mono))
        .unwrap();
    for block in 0..3 {
        writer.push(&[0.5; BLOCK], time(block));
        engine.process(time(block));
    }
    engine.process(time(3));
    let status = control.channel_meter(id).unwrap().input;
    assert!(!status.running);
    assert_eq!((status.underruns, status.resyncs), (1, 0));

    writer.push(&[0.5; 10 * BLOCK], time(4));
    engine.process(time(4));
    let status = control.channel_meter(id).unwrap().input;
    assert!(status.running);
    assert_eq!((status.resyncs, status.buffered_ms), (1, 0.0));
}

#[test]
fn settings_given_before_the_first_block_hold_from_its_first_sample() {
    let (mut engine, mut control, mut program) = mixer_engine::new(config()).unwrap();
    let (closed, mut closed_input) = control
        .add_channel(ChannelSpec::direct(Layout::Mono))
        .unwrap();
    control.set_fader(closed, f32::NEG_INFINITY).unwrap();
    let (bus, mut aux) = control.add_aux().unwrap();
    control.set_bus_mute(bus, true).unwrap();
    control
        .set_send(closed, bus, 0.0, mixer_engine::Tap::PreFader)
        .unwrap();

    closed_input.push(&[1.0; BLOCK], time(0));
    engine.process(time(0));
    let mut out = vec![0.0; 2 * BLOCK];
    assert_eq!(program.read(&mut out), BLOCK);
    assert!(out.iter().all(|sample| *sample == 0.0));
    assert_eq!(aux.read(&mut out), BLOCK);
    assert!(out.iter().all(|sample| *sample == 0.0));
}
