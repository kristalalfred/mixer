use std::f32::consts::FRAC_PI_4;

pub fn db_to_gain(db: f32) -> f32 {
    if db == f32::NEG_INFINITY {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

pub fn gain_to_db(gain: f32) -> f32 {
    if gain <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * gain.log10()
    }
}

pub fn constant_power_pan(pan: f32) -> (f32, f32) {
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
    (angle.cos(), angle.sin())
}

pub fn stereo_balance(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_round_trip() {
        assert!((db_to_gain(-6.0) - 0.501_187).abs() < 1e-6);
        assert!((gain_to_db(db_to_gain(-12.5)) + 12.5).abs() < 1e-4);
        assert_eq!(db_to_gain(f32::NEG_INFINITY), 0.0);
        assert_eq!(gain_to_db(0.0), f32::NEG_INFINITY);
    }

    #[test]
    fn centred_mono_pan_is_minus_3_db_per_side() {
        let (l, r) = constant_power_pan(0.0);
        assert!((gain_to_db(l) + 3.0103).abs() < 1e-3);
        assert!((l - r).abs() < 1e-6);
        assert!((l * l + r * r - 1.0).abs() < 1e-6);
    }

    #[test]
    fn hard_pans_silence_the_other_side() {
        let (l, r) = constant_power_pan(-1.0);
        assert!((l - 1.0).abs() < 1e-6 && r.abs() < 1e-6);
        let (l, r) = constant_power_pan(1.0);
        assert!(l.abs() < 1e-6 && (r - 1.0).abs() < 1e-6);
    }

    #[test]
    fn centred_stereo_balance_is_unity() {
        assert_eq!(stereo_balance(0.0), (1.0, 1.0));
        assert_eq!(stereo_balance(0.5), (0.5, 1.0));
        assert_eq!(stereo_balance(-1.0), (1.0, 0.0));
    }
}
