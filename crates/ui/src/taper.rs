const POINTS: [(f32, f32); 7] = [
    (0.02, -80.0),
    (0.08, -60.0),
    (0.20, -40.0),
    (0.38, -20.0),
    (0.52, -10.0),
    (0.75, 0.0),
    (1.00, 10.0),
];

pub const MARKS: [f32; 8] = [
    10.0,
    0.0,
    -6.0,
    -10.0,
    -20.0,
    -40.0,
    -60.0,
    f32::NEG_INFINITY,
];

pub fn db_at(position: f32) -> f32 {
    let position = position.clamp(0.0, 1.0);
    if position < POINTS[0].0 {
        return f32::NEG_INFINITY;
    }
    for pair in POINTS.windows(2) {
        let [(low_position, low_db), (high_position, high_db)] = [pair[0], pair[1]];
        if position <= high_position {
            let fraction = (position - low_position) / (high_position - low_position);
            return low_db + fraction * (high_db - low_db);
        }
    }
    POINTS[POINTS.len() - 1].1
}

pub fn position_of(db: f32) -> f32 {
    let (first_position, first_db) = POINTS[0];
    if db.is_nan() || db < first_db {
        return 0.0;
    }
    if db == first_db {
        return first_position;
    }
    for pair in POINTS.windows(2) {
        let [(low_position, low_db), (high_position, high_db)] = [pair[0], pair[1]];
        if db <= high_db {
            let fraction = (db - low_db) / (high_db - low_db);
            return low_position + fraction * (high_position - low_position);
        }
    }
    1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_and_levels_round_trip() {
        for db in [-79.0, -60.0, -33.3, -6.0, 0.0, 4.5, 10.0] {
            assert!((db_at(position_of(db)) - db).abs() < 1e-3, "{db}");
        }
    }

    #[test]
    fn the_bottom_of_the_travel_is_silence() {
        assert_eq!(db_at(0.0), f32::NEG_INFINITY);
        assert_eq!(position_of(f32::NEG_INFINITY), 0.0);
        assert_eq!(db_at(0.75), 0.0);
        assert_eq!(db_at(2.0), 10.0);
    }
}
