use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct Expectation {
    pub target: String,
    pub side: Side,
    pub metric: Metric,
    pub comparison: Comparison,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Both,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Metric {
    Peak,
    Rms,
    Tone(f64),
    Momentary,
    ShortTerm,
    Integrated,
    TruePeak,
    InputPeak,
    Correction,
    Buffered,
    Underruns,
    Resyncs,
    Dropped,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Comparison {
    Less(f64),
    AtMost(f64),
    Greater(f64),
    AtLeast(f64),
    Equal(f64),
    Near { value: f64, tolerance: f64 },
}

impl Comparison {
    pub fn holds(&self, actual: f64) -> bool {
        match *self {
            Comparison::Less(value) => actual < value,
            Comparison::AtMost(value) => actual <= value,
            Comparison::Greater(value) => actual > value,
            Comparison::AtLeast(value) => actual >= value,
            Comparison::Equal(value) => actual == value,
            Comparison::Near { value, tolerance } => (actual - value).abs() <= tolerance,
        }
    }
}

impl fmt::Display for Expectation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.target)?;
        match self.side {
            Side::Both => {}
            Side::Left => write!(f, ".left")?,
            Side::Right => write!(f, ".right")?,
        }
        write!(f, " {} {}", self.metric, self.comparison)
    }
}

impl fmt::Display for Metric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Metric::Peak => write!(f, "peak"),
            Metric::Rms => write!(f, "rms"),
            Metric::Tone(hz) => write!(f, "tone {hz}"),
            Metric::Momentary => write!(f, "momentary"),
            Metric::ShortTerm => write!(f, "short-term"),
            Metric::Integrated => write!(f, "integrated"),
            Metric::TruePeak => write!(f, "true-peak"),
            Metric::InputPeak => write!(f, "input-peak"),
            Metric::Correction => write!(f, "correction"),
            Metric::Buffered => write!(f, "buffered"),
            Metric::Underruns => write!(f, "underruns"),
            Metric::Resyncs => write!(f, "resyncs"),
            Metric::Dropped => write!(f, "dropped"),
        }
    }
}

impl fmt::Display for Comparison {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Comparison::Less(value) => write!(f, "< {value}"),
            Comparison::AtMost(value) => write!(f, "<= {value}"),
            Comparison::Greater(value) => write!(f, "> {value}"),
            Comparison::AtLeast(value) => write!(f, ">= {value}"),
            Comparison::Equal(value) => write!(f, "== {value}"),
            Comparison::Near { value, tolerance } => write!(f, "~ {value} within {tolerance}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparisons_hold_as_written() {
        assert!(Comparison::Less(-90.0).holds(f64::NEG_INFINITY));
        assert!(!Comparison::Less(-90.0).holds(-90.0));
        assert!(Comparison::AtMost(-90.0).holds(-90.0));
        assert!(Comparison::Greater(0.0).holds(1.0));
        assert!(Comparison::AtLeast(1.0).holds(1.0));
        assert!(Comparison::Equal(0.0).holds(0.0));
        let near = Comparison::Near {
            value: -12.7,
            tolerance: 0.2,
        };
        assert!(near.holds(-12.6) && !near.holds(-12.4));
    }
}
