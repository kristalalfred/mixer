use mixer_clap::Plugin;
use mixer_engine::{Insert, InsertSpec, Layout};
use std::f32::consts::TAU;
use std::thread;

const RATE: u32 = 48_000;
const BLOCK: usize = 48;
const FRAMES: usize = 2 * RATE as usize;
const SETTLED: usize = RATE as usize;

fn tone(hz: f32, frame: usize) -> f32 {
    0.25 * (TAU * hz * frame as f32 / RATE as f32).sin()
}

fn amplitude_at(audio: &[f32], hz: f32) -> f32 {
    let (mut real, mut imaginary) = (0.0, 0.0);
    for (frame, sample) in audio.iter().enumerate() {
        let phase = TAU * hz * frame as f32 / RATE as f32;
        real += sample * phase.cos();
        imaginary += sample * phase.sin();
    }
    2.0 * f32::hypot(real, imaginary) / audio.len() as f32
}

fn render(layout: Layout, tones: Vec<f32>, pitch: &str) -> Vec<Vec<f32>> {
    let mut plugin = Plugin::open("Voice Modulator").unwrap();
    assert_eq!(plugin.name(), "Voice Modulator");
    let spec = InsertSpec {
        sample_rate: RATE,
        block_size: BLOCK,
        layout,
    };
    let mut processor = plugin.activate(&spec).unwrap();
    println!(
        "{layout:?} at {RATE} Hz in {BLOCK}-frame blocks, latency {} frames",
        processor.latency()
    );
    plugin.set("Pitch", pitch).unwrap();
    let channels = layout.channels();
    let (processor, rendered) = thread::spawn(move || {
        let mut rendered = vec![Vec::with_capacity(FRAMES); channels];
        let mut audio = vec![0.0; BLOCK * channels];
        for start in (0..FRAMES).step_by(BLOCK) {
            for (index, sample) in audio.iter_mut().enumerate() {
                *sample = tone(tones[index % channels], start + index / channels);
            }
            processor.process(&mut audio);
            for (index, sample) in audio.iter().enumerate() {
                rendered[index % channels].push(*sample);
            }
        }
        processor.retire();
        (processor, rendered)
    })
    .join()
    .unwrap();
    plugin.poll();
    assert_eq!(plugin.failure(), None);
    drop(processor);
    drop(plugin);
    rendered
}

fn assert_shifted(channel: &[f32], original: f32, semitones: f32) {
    let expected = original * 2f32.powf(semitones / 12.0);
    let settled = &channel[SETTLED..];
    let (peak, shifted) = (-30..=30)
        .map(|step| expected * (1.0 + step as f32 * 0.0005))
        .map(|hz| (hz, amplitude_at(settled, hz)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    let cents = 1200.0 * (peak / expected).log2();
    let leakage = amplitude_at(settled, original);
    println!(
        "  {original} Hz shifted {semitones} st: peak {peak:.2} Hz (expected {expected:.2}, {cents:+.1} cents), \
         amplitude {shifted:.4}, amplitude left at {original} Hz {leakage:.4}"
    );
    assert!(cents.abs() < 20.0, "peak {peak} Hz is {cents} cents off");
    assert!(shifted > 0.05, "amplitude {shifted} at {expected} Hz");
    if semitones != 0.0 {
        assert!(
            leakage < shifted * 0.1,
            "{leakage} left at {original} Hz against {shifted}"
        );
    }
}

#[test]
#[ignore = "needs the installed Voice Modulator"]
fn mono_pitch_shift_moves_a_tone() {
    for (pitch, semitones) in [("12", 12.0), ("7", 7.0), ("0", 0.0)] {
        let rendered = render(Layout::Mono, vec![440.0], pitch);
        assert_shifted(&rendered[0], 440.0, semitones);
    }
}

fn assert_absent(channel: &[f32], hz: f32) {
    let amplitude = amplitude_at(&channel[SETTLED..], hz);
    assert!(amplitude < 0.01, "{amplitude} at {hz} Hz");
}

fn assert_silent(channel: &[f32]) {
    let settled = &channel[SETTLED..];
    let rms =
        (settled.iter().map(|sample| sample * sample).sum::<f32>() / settled.len() as f32).sqrt();
    println!("  silent side: rms {rms:.6}");
    assert!(rms < 1e-3, "rms {rms}");
}

#[test]
#[ignore = "needs the installed Voice Modulator"]
fn stereo_keeps_different_tones_apart_and_shifts_each_side() {
    let rendered = render(Layout::Stereo, vec![440.0, 330.0], "0");
    assert_shifted(&rendered[0], 440.0, 0.0);
    assert_shifted(&rendered[1], 330.0, 0.0);
    assert_absent(&rendered[0], 330.0);
    assert_absent(&rendered[1], 440.0);
    for (pitch, semitones) in [("12", 12.0), ("7", 7.0)] {
        let rendered = render(Layout::Stereo, vec![440.0, 0.0], pitch);
        assert_shifted(&rendered[0], 440.0, semitones);
        assert_silent(&rendered[1]);
        let rendered = render(Layout::Stereo, vec![0.0, 330.0], pitch);
        assert_silent(&rendered[0]);
        assert_shifted(&rendered[1], 330.0, semitones);
    }
}
