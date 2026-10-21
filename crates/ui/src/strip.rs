use crate::taper::{self, MARKS};
use eframe::egui::{Align2, Color32, FontId, Painter, Rect, Sense, Stroke, Ui, pos2, vec2};
use std::time::{Duration, Instant};

const GOOD: Color32 = Color32::from_rgb(0x0c, 0xa3, 0x0c);
const WARNING: Color32 = Color32::from_rgb(0xfa, 0xb2, 0x19);
const CRITICAL: Color32 = Color32::from_rgb(0xd0, 0x3b, 0x3b);
const WARNING_DB: f32 = -18.0;
const CRITICAL_DB: f32 = -6.0;
const HOLD: Duration = Duration::from_millis(1500);
const WIDTH: f32 = 76.0;
const SCROLL_TRAVEL: f32 = 0.0008;

#[derive(Clone, Copy, Default)]
pub struct Hold {
    level: [f32; 2],
    since: [Option<Instant>; 2],
}

impl Hold {
    pub fn update(&mut self, peaks: [f32; 2], now: Instant) {
        for ((level, since), peak) in self.level.iter_mut().zip(&mut self.since).zip(peaks) {
            let stale = since.is_none_or(|since| now.duration_since(since) > HOLD);
            if stale || peak >= *level {
                *level = peak;
                *since = Some(now);
            }
        }
    }
}

pub fn fader(ui: &mut Ui, db: f32, peaks: [f32; 2], hold: &Hold, height: f32) -> Option<f32> {
    let (rect, response) = ui.allocate_exact_size(vec2(WIDTH, height), Sense::click_and_drag());
    let top = rect.top() + 8.0;
    let bottom = rect.bottom() - 8.0;
    let y = |position: f32| bottom - position * (bottom - top);
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    let weak = visuals.weak_text_color();
    let track_x = rect.left() + 13.0;

    painter.line_segment(
        [pos2(track_x, top), pos2(track_x, bottom)],
        Stroke::new(4.0, visuals.extreme_bg_color),
    );
    for mark in MARKS {
        let mark_y = y(taper::position_of(mark));
        painter.line_segment(
            [pos2(track_x + 9.0, mark_y), pos2(track_x + 13.0, mark_y)],
            Stroke::new(1.0, weak),
        );
        painter.text(
            pos2(track_x + 16.0, mark_y),
            Align2::LEFT_CENTER,
            mark_label(mark),
            FontId::proportional(9.0),
            weak,
        );
    }
    for (side, (peak, held)) in peaks.into_iter().zip(hold.level).enumerate() {
        let x = rect.right() - 17.0 + side as f32 * 8.0;
        meter(
            &painter,
            visuals.extreme_bg_color,
            x,
            top,
            bottom,
            peak,
            held,
        );
    }

    let position = taper::position_of(db);
    let thumb = Rect::from_center_size(pos2(track_x, y(position)), vec2(24.0, 12.0));
    let thumb_style = if response.dragged() || response.hovered() {
        visuals.widgets.hovered
    } else {
        visuals.widgets.inactive
    };
    painter.rect_filled(thumb, 3.0, thumb_style.weak_bg_fill);
    painter.rect_stroke(
        thumb,
        3.0,
        thumb_style.bg_stroke,
        eframe::egui::StrokeKind::Inside,
    );
    painter.line_segment(
        [
            pos2(thumb.left() + 4.0, thumb.center().y),
            pos2(thumb.right() - 4.0, thumb.center().y),
        ],
        Stroke::new(1.5, thumb_style.fg_stroke.color),
    );

    if response.double_clicked() {
        return Some(0.0);
    }
    if response.dragged() {
        let moved = response.drag_delta().y;
        if moved != 0.0 {
            return Some(rounded(taper::db_at(position - moved / (bottom - top))));
        }
    }
    if response.hovered() {
        let scrolled = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.y));
        if scrolled != 0.0 {
            return Some(rounded(taper::db_at(position + scrolled * SCROLL_TRAVEL)));
        }
    }
    None
}

pub fn level_label(db: f32) -> String {
    if db == f32::NEG_INFINITY {
        "−∞".to_string()
    } else {
        format!("{db:+.1}").replace('-', "−")
    }
}

fn meter(painter: &Painter, back: Color32, x: f32, top: f32, bottom: f32, level: f32, hold: f32) {
    const BAR: f32 = 6.0;
    let y = |position: f32| bottom - position * (bottom - top);
    painter.rect_filled(
        Rect::from_min_max(pos2(x, top), pos2(x + BAR, bottom)),
        1.0,
        back,
    );
    let lit = taper::position_of(level);
    let warning = taper::position_of(WARNING_DB);
    let critical = taper::position_of(CRITICAL_DB);
    for (from, to, color) in [
        (0.0, warning, GOOD),
        (warning, critical, WARNING),
        (critical, 1.0, CRITICAL),
    ] {
        let to = f32::min(to, lit);
        if to > from {
            painter.rect_filled(
                Rect::from_min_max(pos2(x, y(to)), pos2(x + BAR, y(from))),
                0.0,
                color,
            );
        }
    }
    let held = taper::position_of(hold);
    if held > 0.0 {
        painter.line_segment(
            [pos2(x, y(held)), pos2(x + BAR, y(held))],
            Stroke::new(2.0, zone(hold)),
        );
    }
}

fn zone(db: f32) -> Color32 {
    if db >= CRITICAL_DB {
        CRITICAL
    } else if db >= WARNING_DB {
        WARNING
    } else {
        GOOD
    }
}

fn mark_label(db: f32) -> String {
    if db == f32::NEG_INFINITY {
        "−∞".to_string()
    } else if db > 0.0 {
        format!("+{db}")
    } else {
        format!("{db}").replace('-', "−")
    }
}

fn rounded(db: f32) -> f32 {
    if db.is_finite() {
        (db * 10.0).round() / 10.0
    } else {
        db
    }
}
