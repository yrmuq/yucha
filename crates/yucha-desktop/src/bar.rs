// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{chrome, motion, palette::Palette};
use egui::{
    Align2, Color32 as C, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use yucha_core::player::clock;

pub const HEIGHT: f32 = 57.0;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum Control {
    #[default]
    None,
    Play,
    Seek,
    Volume,
    Tracks,
    Quality,
    Room,
}
#[derive(Clone, Copy)]
pub struct Media {
    pub youtube: bool,
    pub audio_count: usize,
    pub subtitle_count: usize,
}
impl Media {
    pub fn tracks(self) -> bool {
        self.subtitle_count > 0 || self.audio_count > 1
    }
    #[cfg(test)]
    pub fn buttons(self) -> usize {
        3 + usize::from(self.tracks()) + usize::from(self.youtube)
    }
}
pub struct State<'a> {
    pub lang: &'a yucha_core::i18n::Catalog,
    pub colors: Palette,
    pub alpha: f32,
    pub media: Media,
    pub position: u32,
    pub duration: u32,
    pub paused: bool,
    pub muted: bool,
    pub room: bool,
    pub quality: u32,
    pub popup: Control,
}
#[derive(Default)]
pub struct Response {
    pub hovered: Control,
    pub action: Control,
    pub seek_to: Option<u32>,
    pub complete: bool,
    pub popup_position: Option<Pos2>,
}
fn line(p: &Painter, c: Pos2, a: (f32, f32), b: (f32, f32), w: f32, color: C) {
    p.line_segment(
        [c + vec2(a.0, a.1), c + vec2(b.0, b.1)],
        Stroke::new(w, color),
    );
}
fn speaker(p: &Painter, c: Pos2, color: C, muted: bool) {
    let seg = |a, b| line(p, c, a, b, 1.65, color);
    for pair in [
        (-9., -3.),
        (-5.4, -3.),
        (-0.5, -7.2),
        (-0.5, 7.2),
        (-5.4, 3.),
        (-9., 3.),
        (-9., -3.),
    ]
    .windows(2)
    {
        seg(pair[0], pair[1])
    }
    if muted {
        seg((3., -3.), (9., 3.));
        seg((9., -3.), (3., 3.));
    } else {
        for r in [5.0, 9.0] {
            let at = |i: f32| {
                let a = i * 0.19;
                (r * a.cos(), r * a.sin())
            };
            for i in -4..4 {
                seg(at(i as f32), at((i + 1) as f32))
            }
        }
    }
}
fn icon(p: &Painter, c: Pos2, id: Control, state: &State<'_>, on: bool) {
    let col = if on {
        state.colors.accent
    } else {
        state.colors.text
    };
    let frame = |w, h| {
        p.rect_stroke(
            Rect::from_center_size(c, vec2(w, h)),
            3,
            Stroke::new(1.6, col),
            StrokeKind::Middle,
        );
    };
    let seg = |x1, y1, x2, y2| line(p, c, (x1, y1), (x2, y2), 1.6, col);
    match id {
        Control::Play => {
            p.circle_filled(c, 18., state.colors.accent);
            if state.paused {
                p.add(Shape::convex_polygon(
                    vec![c + vec2(-4.5, -7.), c + vec2(7.5, 0.), c + vec2(-4.5, 7.)],
                    state.colors.on_accent,
                    Stroke::NONE,
                ));
            } else {
                for x in [-3.6, 3.6] {
                    p.rect_filled(
                        Rect::from_center_size(c + vec2(x, 0.), vec2(4.5, 13.)),
                        1,
                        state.colors.on_accent,
                    );
                }
            }
        }
        Control::Room => {
            frame(17., 16.);
            seg(2.5, -7., 2.5, 7.);
            if on {
                p.rect_filled(
                    Rect::from_center_size(c + vec2(5.3, 0.), vec2(4.4, 14.)),
                    1,
                    col.gamma_multiply(0.55),
                );
            }
        }
        Control::Quality => {
            let label = match state.quality {
                2160 => "4K".to_owned(),
                1440 => "2K".to_owned(),
                v => format!("{v}p"),
            };
            p.text(
                c,
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(13.),
                state.colors.accent,
            );
        }
        Control::Volume => speaker(p, c, col, state.muted),
        Control::Tracks => {
            frame(18., 14.);
            seg(-5., -1., -2., -1.);
            seg(1., -1., 5., -1.);
            seg(-5., 2.5, 1., 2.5);
            seg(4., 2.5, 5., 2.5);
        }
        _ => (),
    }
}
fn button(ui: &Ui, id: Control, rect: Rect, state: &State<'_>, out: &mut Response) {
    let active = if id == Control::Room {
        state.room
    } else {
        state.popup == id
    };
    let response = ui.interact(rect, ui.scope_id().with(id as u8), Sense::click());
    if state.popup == id || response.clicked() {
        out.popup_position = Some(rect.center_top());
    }
    if response.hovered() {
        out.hovered = id;
    }
    if response.clicked() {
        out.action = id;
    }
    let p = ui.painter();
    let highlight = motion::hot(&response);
    let selected = motion::ease(
        ui.ctx(),
        response.id.with("active"),
        active || id == Control::Quality,
        0.15,
    );
    let label = state.lang.tr(match id {
        Control::Play if state.paused => 102,
        Control::Play => 9131,
        Control::Volume => 9207,
        Control::Tracks => 9208,
        Control::Quality => 120,
        Control::Room => 16,
        _ => 164,
    });
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), &label));
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if state.popup != id {
        chrome::hint(response, &label);
    }
    if id == Control::Play {
        p.circle_filled(
            rect.center(),
            18. + 3. * highlight,
            state.colors.accent.gamma_multiply(highlight * 0.30),
        );
    } else {
        let color = state
            .colors
            .accent
            .gamma_multiply(0.17 * selected)
            .lerp_to_gamma(state.colors.raised, highlight);
        p.rect_filled(
            rect.shrink2(vec2(1., if id == Control::Quality { 5. } else { 2. })),
            8,
            color,
        );
    }
    icon(p, rect.center(), id, state, active);
}
/// Call once per frame in a 57-point-high strip, at least 500 points wide.
pub fn show(ui: &mut Ui, state: &State<'_>, buffered: &[(f64, f64)]) -> Response {
    let mut out = Response::default();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::click());
    let p = ui.painter();
    p.rect_filled(
        rect.shrink(0.5),
        15,
        state.colors.surface.gamma_multiply(state.alpha),
    );
    p.rect_stroke(
        rect.shrink(0.5),
        15,
        Stroke::new(1., state.colors.border),
        StrokeKind::Middle,
    );
    let at = |x| pos2(x, rect.center().y);
    let hit = |x, w| Rect::from_center_size(at(x), vec2(w, 38.));
    button(
        ui,
        Control::Play,
        hit(rect.left() + 30., 40.),
        state,
        &mut out,
    );
    let mut right = rect.right() - 12.;
    for (id, visible, w) in [
        (Control::Room, true, 38.),
        (Control::Quality, state.media.youtube, 56.),
        (Control::Tracks, state.media.tracks(), 38.),
        (Control::Volume, true, 38.),
    ] {
        if !visible {
            continue;
        }
        button(ui, id, hit(right - w / 2., w), state, &mut out);
        right -= w + 4.;
    }
    let elapsed = state.position.min(state.duration);
    let time_width = if state.duration >= 3600 { 68. } else { 50. };
    let elapsed_x = rect.left() + 57. + time_width * 0.5;
    let total_x = right - 3. - time_width * 0.5;
    for (x, time) in [(elapsed_x, elapsed), (total_x, state.duration)] {
        p.text(
            at(x),
            Align2::CENTER_CENTER,
            clock(time as f64),
            FontId::proportional(14.),
            state.colors.text,
        );
    }
    let x0 = elapsed_x + time_width * 0.5 + 10.;
    let x1 = (total_x - time_width * 0.5 - 10.).max(x0 + 1.);
    let seek = hit((x0 + x1) / 2., x1 - x0 + 12.);
    let response = ui.interact(seek, ui.scope_id().with("seek"), Sense::click_and_drag());

    if response.hovered() || response.dragged() {
        out.hovered = Control::Seek;
    }
    if state.duration > 0
        && (response.clicked() || response.dragged() || response.drag_stopped())
        && let Some(pt) = response.interact_pointer_pos()
    {
        out.action = Control::Seek;
        out.complete = response.clicked() || response.drag_stopped();
        out.seek_to =
            Some((((pt.x - x0) / (x1 - x0)).clamp(0., 1.) * state.duration as f32).round() as u32);
    }
    let active = motion::hot(&response);
    if state.duration > 0
        && let Some(at) = response.hover_pos()
    {
        let fraction = ((at.x - x0) / (x1 - x0)).clamp(0., 1.);
        response.on_hover_text_at_pointer(chrome::hint_text(&clock(
            fraction as f64 * state.duration as f64,
        )));
    }
    let thumb =
        x0 + (x1 - x0) * out.seek_to.unwrap_or(elapsed) as f32 / state.duration.max(1) as f32;
    let track = |l, r, col| {
        p.rect_filled(hit((l + r) * 0.5, r - l).shrink2(vec2(0., 16.5)), 3, col);
    };
    track(x0, x1, state.colors.border);
    if state.media.youtube && state.duration > 0 {
        let project = |t: f64| x0 + (x1 - x0) * (t as f32 / state.duration as f32).clamp(0., 1.);
        for &(start, end) in buffered {
            let from = project(start);
            let to = project(end);
            if to > from {
                track(from, to, egui::Color32::from_gray(154));
            }
        }
    }
    if thumb > x0 {
        track(x0, thumb, state.colors.accent)
    }
    p.circle_filled(at(thumb), 6. + 1.5 * active, state.colors.accent);
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modern_counts() {
        for (youtube, audio_count, subtitle_count, expected) in [
            (false, 1, 0, 3),
            (false, 0, 0, 3),
            (false, 2, 0, 4),
            (false, 1, 1, 4),
            (true, 1, 0, 4),
            (true, 1, 1, 5),
            (true, 2, 0, 5),
        ] {
            assert_eq!(
                Media {
                    youtube,
                    audio_count,
                    subtitle_count
                }
                .buttons(),
                expected
            );
        }
    }
}
