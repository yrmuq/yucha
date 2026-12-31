// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later
use crate::youtube::Chapter;
use crate::{chrome, motion, palette::Palette};
use egui::{
    Align2, Color32 as C, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2,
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
    pub chapters: &'a [Chapter],
    pub position: f64,
    pub duration: f64,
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
    pub seek_to: Option<f64>,
    pub complete: bool,
    pub popup_position: Option<Pos2>,
    pub volume_anchor: Pos2,
}
fn line(p: &Painter, c: Pos2, a: (f32, f32), b: (f32, f32), w: f32, color: C) {
    p.line_segment(
        [c + vec2(a.0, a.1), c + vec2(b.0, b.1)],
        Stroke::new(w, color),
    );
}
pub(crate) fn speaker(p: &Painter, c: Pos2, color: C, muted: bool) {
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
                crate::sidebar::medium(13.),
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
    if id == Control::Volume {
        out.volume_anchor = rect.center_top();
    }
    if response.clicked() || (state.popup == id && out.action == Control::None) {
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
pub(crate) struct Timeline<'a> {
    pub left: f32,
    pub right: f32,
    pub duration: f64,
    pub chapters: &'a [Chapter],
}

impl Timeline<'_> {
    fn marks(&self) -> impl Iterator<Item = (f32, f64)> {
        const GAP: f32 = 8.;
        let mut previous = self.left;
        self.chapters.iter().filter_map(move |chapter| {
            let time = chapter.start_ms as f64 / 1000.;
            let x = self.left + (self.right - self.left) * (time / self.duration) as f32;
            if x >= previous + GAP && x <= self.right - GAP {
                previous = x;
                Some((x, time))
            } else {
                None
            }
        })
    }

    pub fn paint(&self, painter: &Painter, y: f32, half_height: f32, surface: C) {
        for (x, _) in self.marks() {
            painter.vline(
                x,
                (y - half_height)..=(y + half_height),
                Stroke::new(2., surface),
            );
        }
    }

    pub fn seconds(&self, x: f32) -> f64 {
        let span = (self.right - self.left).max(1.);
        f64::from(((x - self.left) / span).clamp(0., 1.)) * self.duration
    }

    // Only the visible dividers are click targets. Never move a drag to a nearby chapter.
    pub fn target(&self, x: f32, click: bool, fallback: f64) -> f64 {
        if click && let Some((_, time)) = self.marks().find(|&(mark, _)| (mark - x).abs() <= 2.) {
            return time;
        }
        fallback
    }

    fn label(&self, seconds: f64) -> String {
        let mut label = clock(seconds);
        let end = self
            .chapters
            .partition_point(|c| c.start_ms as f64 / 1000. <= seconds);
        if let Some(chapter) = self.chapters[..end].last() {
            let title = chapter
                .title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !title.is_empty() {
                label.push_str(" — ");
                label.push_str(&title);
            }
        }
        label
    }

    pub fn hint(&self, response: egui::Response) {
        if self.duration > 0.
            && let Some(at) = response.hover_pos()
        {
            let seconds = self.target(at.x, !response.dragged(), self.seconds(at.x));
            response.on_hover_ui_at_pointer(|ui| {
                ui.set_max_width((ui.ctx().content_rect().width() - 36.).clamp(60., 320.));
                ui.add(
                    egui::Label::new(chrome::hint_text(&self.label(seconds)))
                        .truncate()
                        .show_tooltip_when_elided(false),
                );
            });
        }
    }
}

/// Call once per frame in a 57-point-high strip, with a compact timeline for portrait videos.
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
    let duration = state.duration.max(0.);
    let elapsed = state.position.clamp(0., duration);
    let time_width = if duration >= 3600. { 68. } else { 50. };
    let show_time = right - rect.left() >= 134. + time_width * 2.;
    let elapsed_x = rect.left() + 57. + time_width * 0.5;
    let total_x = right - 3. - time_width * 0.5;
    if show_time {
        for (x, time) in [(elapsed_x, elapsed), (total_x, duration)] {
            p.text(
                at(x),
                Align2::CENTER_CENTER,
                clock(time),
                crate::sidebar::medium(14.),
                state.colors.text,
            );
        }
    }
    let (x0, x1) = if show_time {
        (
            elapsed_x + time_width * 0.5 + 10.,
            total_x - time_width * 0.5 - 10.,
        )
    } else {
        (rect.left() + 59., right - 10.)
    };
    let x1 = x1.max(x0 + 1.);
    let timeline = Timeline {
        left: x0,
        right: x1,
        duration,
        chapters: state.chapters,
    };
    let seek = hit((x0 + x1) / 2., x1 - x0 + 12.);
    let response = ui.interact(seek, ui.scope_id().with("seek"), Sense::click_and_drag());

    if response.hovered() || response.dragged() {
        out.hovered = Control::Seek;
    }
    if duration > 0.
        && (response.clicked() || response.dragged() || response.drag_stopped())
        && let Some(pt) = response.interact_pointer_pos()
    {
        out.action = Control::Seek;
        out.complete = response.clicked() || response.drag_stopped();
        out.seek_to = Some(timeline.target(pt.x, response.clicked(), timeline.seconds(pt.x)));
    }
    let active = motion::hot(&response);
    timeline.hint(response);
    let thumb = x0 + (x1 - x0) * (out.seek_to.unwrap_or(elapsed) / duration.max(1.)) as f32;
    let track = |l, r, col| {
        p.rect_filled(hit((l + r) * 0.5, r - l).shrink2(vec2(0., 16.5)), 3, col);
    };
    track(x0, x1, state.colors.border);
    if state.media.youtube && duration > 0. {
        let project = |t: f64| x0 + (x1 - x0) * (t / duration).clamp(0., 1.) as f32;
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
    timeline.paint(p, rect.center().y, 2.5, state.colors.surface);
    p.circle_filled(at(thumb), 6. + 1.5 * active, state.colors.accent);
    if !state.paused && duration > 0. {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(16));
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chapter_dividers_keep_their_spacing_and_leave_dragging_continuous() {
        let chapters = [0, 1000, 10250, 10500, 30000, 59900, 60000].map(|start_ms| Chapter {
            start_ms,
            title: start_ms.to_string(),
        });
        let mut timeline = Timeline {
            left: 10.,
            right: 250.,
            duration: 60.,
            chapters: &chapters,
        };
        assert_eq!(
            timeline.marks().collect::<Vec<_>>(),
            vec![(51., 10.25), (130., 30.)]
        );
        assert_eq!(timeline.target(50., true, 10.), 10.25);
        assert_eq!(timeline.target(50., false, 10.), 10.);
        assert_eq!(timeline.target(54., true, 11.), 11.);
        assert_eq!(timeline.label(10.5), "0:10 — 10500");
        timeline.right = 20.;
        assert!(timeline.marks().next().is_none());
        assert_eq!(timeline.seconds(33.), 60.);
        timeline.duration = 0.;
        assert!(timeline.marks().next().is_none());
    }

    #[test]
    fn title_appears_at_the_boundary_without_affecting_other_timestamps() {
        let chapters = [Chapter {
            start_ms: 1575,
            title: " Глава   первая\n<Intro> ".into(),
        }];
        let base = Timeline {
            left: 0.,
            right: 150.,
            duration: 3660.,
            chapters: &chapters,
        };
        assert_eq!(base.label(1.574), "0:01");
        assert_eq!(base.label(1.575), "0:01 — Глава первая <Intro>");
        assert_eq!(
            Timeline {
                chapters: &[],
                ..base
            }
            .label(3601.),
            "1:00:01"
        );
    }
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
