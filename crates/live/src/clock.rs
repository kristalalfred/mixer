use std::time::Duration;

// Claude: cpal stamps CoreAudio callbacks with mach host time converted to nanoseconds,
// so reading the same clock here puts generated sources on the devices' timeline.
pub(crate) fn now() -> Duration {
    let mut info: mach2::mach_time::mach_timebase_info = Default::default();
    let ticks = unsafe {
        mach2::mach_time::mach_timebase_info(&mut info);
        mach2::mach_time::mach_absolute_time()
    };
    Duration::from_nanos((ticks as u128 * info.numer as u128 / info.denom as u128) as u64)
}

pub(crate) fn instant(instant: cpal::StreamInstant) -> Duration {
    Duration::from_nanos(instant.as_nanos() as u64)
}

pub(crate) fn after(start: Duration, frames: usize, rate: u32) -> Duration {
    start + Duration::from_secs_f64(frames as f64 / rate as f64)
}
