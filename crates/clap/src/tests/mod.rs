mod activation;
mod callbacks;
mod failure;
mod fixture;
mod lifecycle;
mod raw;
mod realtime;
mod threaded;

use assert_no_alloc::AllocDisabler;
use mixer_engine::{InsertSpec, Layout};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const BLOCK: usize = 32;

fn spec(layout: Layout) -> InsertSpec {
    InsertSpec {
        sample_rate: RATE,
        block_size: BLOCK,
        layout,
    }
}

fn sample(channel: usize, frame: usize) -> f32 {
    (0.1 + (frame % 40) as f32 * 0.01) * (channel + 1) as f32
}

fn block(layout: Layout, first_frame: usize) -> Vec<f32> {
    let channels = layout.channels();
    (0..BLOCK * channels)
        .map(|index| sample(index % channels, first_frame + index / channels))
        .collect()
}

fn assert_scaled(
    output: &[f32],
    layout: Layout,
    first_frame: usize,
    factor: impl Fn(usize) -> f32,
) {
    let channels = layout.channels();
    for (index, actual) in output.iter().enumerate() {
        let channel = index % channels;
        let expected = sample(channel, first_frame + index / channels) * factor(channel);
        assert!(
            (actual - expected).abs() < 1e-5,
            "sample {index} (channel {channel}) is {actual}, expected {expected}"
        );
    }
}
