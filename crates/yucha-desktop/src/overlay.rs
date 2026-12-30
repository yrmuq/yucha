// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    App,
    chrome::{line_label, text},
    icons, motion,
    palette::Palette,
    room::{FADE, NOTICE, READY},
    sidebar::{bold, medium},
};
use egui::{Color32 as C, FontId, Rect, Ui, pos2, vec2};
use std::time::{Duration, Instant};
use yucha_core::playlist::Repeat;

pub fn person(c: Palette, name: &str, me: &str) -> C {
    if name == me {
        return c.accent_text();
    }
    let green = if c.dark {
        C::from_rgb(154, 227, 208)
    } else {
        C::from_rgb(21, 103, 88)
    };
    if name
        .chars()
        .map(|ch| ch as usize)
        .sum::<usize>()
        .is_multiple_of(2)
    {
        c.secondary
    } else {
        green
    }
}

pub(super) fn message_line(
    msg: &crate::room::Message,
    me: &str,
    font: f32,
    c: Palette,
    color: C,
) -> egui::text::LayoutJob {
    let mut row = egui::text::LayoutJob::default();
    if !msg.name.is_empty() {
        row.append(
            &format!("{}: ", msg.name),
            0.,
            egui::TextFormat::simple(bold(font), person(c, &msg.name, me)),
        );
    }
    row.append(&msg.text, 0., egui::TextFormat::simple(medium(font), color));
    row
}

pub fn connection_color(connected: bool, connecting: bool, dark: bool) -> C {
    if connecting && !connected {
        if dark {
            C::from_rgb(255, 158, 53)
        } else {
            C::from_rgb(190, 85, 0)
        }
    } else {
        ready_color(connected, dark)
    }
}

pub fn ready_color(ready: bool, dark: bool) -> C {
    match (ready, dark) {
        (true, true) => C::from_rgb(74, 222, 128),
        (true, false) => C::from_rgb(16, 120, 55),
        (false, true) => C::from_rgb(255, 104, 104),
        (false, false) => C::from_rgb(191, 35, 43),
    }
}

#[derive(Clone, Copy)]
enum Status {
    Missing,
    Ready(bool),
}

impl Status {
    fn label(self) -> u32 {
        match self {
            Self::Missing => 9126,
            Self::Ready(true) => 87,
            Self::Ready(false) => 88,
        }
    }
}

fn edge(age: Duration, lifetime: Duration) -> f32 {
    (1. - age.saturating_sub(lifetime).as_secs_f32() / FADE.as_secs_f32()).clamp(0., 1.)
}

fn status_column(free: Rect, welcome: Option<Rect>) -> Rect {
    let Some(center) = welcome else {
        return free;
    };
    // Use the opposite side if a left panel leaves too little room for a readable row.
    let before = free.with_max_x(free.right().min(center.left()));
    let after = free.with_min_x(free.left().max(center.right()));
    let side = if before.width() < 180. && after.width() > before.width() {
        after
    } else {
        before
    };
    side.with_max_x(side.right().min(side.left() + 304.))
}

fn notice_area(free: Rect, occupied: f32, below: f32, welcome_column: Option<Rect>) -> Rect {
    let beside = free.width() - occupied - 16.;
    if occupied > 0. && (beside < 160. || welcome_column.is_some_and(|c| c.left() != free.left())) {
        let width = welcome_column.map_or(free.width().min(520.), |c| c.width());
        return free.with_min_x(free.right() - width).with_min_y(below);
    }
    free.with_min_x(free.right() - beside.min(520.))
        .with_min_y(free.top() + 6.)
}

impl App {
    pub fn overlays(&mut self, ui: &Ui, free: Rect, c: Palette, welcome: Option<Rect>) {
        let now = Instant::now();
        let animated = motion::enabled(ui.ctx());
        let background = c.surface.gamma_multiply(self.motion.osd_alpha);
        let card = |r: Rect| {
            ui.interact(
                r,
                ui.scope_id().with(("status", r.top().to_bits())),
                egui::Sense::click(),
            );
            ui.painter().rect(
                r,
                13,
                background,
                egui::Stroke::new(1., c.border),
                egui::StrokeKind::Inside,
            );
        };
        let a = &self
            .dialog
            .draft()
            .unwrap_or_else(|| self.store.data())
            .appearance;
        let size = a.chat_font_size as f32;
        let row_height = size + 23.;
        let column = status_column(free, welcome);
        let left = column.left();
        let left_width = column.width();
        let mut y = free.top() + 6.;
        let mut occupied = 0f32;
        let mut badge = |value: &str, icon: &str| {
            if left_width < 62. || y + 49. > free.bottom() {
                return;
            }
            let width = (ui
                .painter()
                .layout_no_wrap(value.to_owned(), medium(size), c.text)
                .size()
                .x
                + 62.)
                .min(left_width);
            let r = Rect::from_min_size(pos2(left, y), vec2(width, 47.));
            occupied = occupied.max(width);
            card(r);
            icons::paint(
                ui.painter(),
                icon,
                r.left_center() + vec2(24., 0.),
                18.,
                c.secondary,
            );
            text(
                ui,
                Rect::from_min_max(r.min + vec2(42., 0.), r.max - vec2(10., 0.)),
                value,
                size,
                c.text,
            );
            y += 57.;
        };
        match self.queue.repeat() {
            Repeat::One => badge(&self.lang.tr(9113), "rotate-ccw"),
            Repeat::All => badge(&self.lang.tr(9114), "rotate-ccw"),
            Repeat::Off => {}
        }
        let s = &mut self.session;
        let missing = s.users.len() > 1 && s.users.iter().any(|u| u.file.is_none());
        if !missing && s.mismatch() {
            badge(&self.lang.tr(9112), "info");
        }
        let available = free.bottom() - y;
        let capacity = |space: f32| ((space - 12.) / row_height).floor() as usize;
        let limit = capacity(available);
        let mut files = Vec::new();
        let mut readiness = Vec::new();
        for user in &s.users {
            if missing && user.file.is_none() && files.len() < limit {
                files.push((user, Status::Missing, 1.));
            }
            if readiness.len() >= limit {
                continue;
            }
            let Some(ready) = user.ready else { continue };
            let opacity = if let Some(at) = s.ready_since.get(&user.username) {
                let age = now.saturating_duration_since(*at);
                if animated {
                    edge(age, READY)
                } else {
                    f32::from(age < READY)
                }
            } else {
                1.
            };
            if opacity > 0. {
                if ready {
                    ui.ctx().request_repaint_after(Duration::from_millis(32));
                }
                readiness.push((user, Status::Ready(ready), opacity));
            }
        }
        if !files.is_empty() && !readiness.is_empty() {
            // Reserve a second card and the gap between the two.
            let slots = capacity(available - 22.);
            files.truncate(slots.saturating_sub(readiness.len()).max(1));
            readiness.truncate(slots.saturating_sub(files.len()));
        }
        let status_size = (size - 2.).max(13.);
        let measure = |label: &str, font: FontId| {
            ui.painter()
                .layout_no_wrap(label.to_owned(), font, c.text)
                .size()
                .x
                .ceil()
                + 1.
        };
        const PAD: f32 = 14.;
        const MARK: f32 = 36.;
        let mut name_width = 0f32;
        let mut label_width = 0f32;
        for (user, status, _) in files.iter().chain(&readiness) {
            name_width = name_width.max(measure(&user.username, bold(size)));
            label_width =
                label_width.max(measure(&self.lang.tr(status.label()), medium(status_size)));
        }
        let w = (name_width + label_width + MARK + 2. * PAD).min(left_width);
        let space = w - 2. * PAD - MARK;
        // Both cards share the same columns, including when long names are elided.
        let name_right =
            left + PAD + (space - label_width).max(name_width.min(42.).min(space * 0.5));
        for rows in [files, readiness] {
            if rows.is_empty() || space < 1. {
                continue;
            }
            occupied = occupied.max(w);
            let outer =
                Rect::from_min_size(pos2(left, y), vec2(w, row_height * rows.len() as f32 + 12.));
            card(outer);
            y = outer.bottom() + 10.;
            for (i, (user, status, opacity)) in rows.into_iter().enumerate() {
                let r = Rect::from_min_size(
                    outer.min + vec2(PAD, 6. + i as f32 * row_height),
                    vec2(w - 2. * PAD, row_height),
                );
                let name = r.with_max_x(name_right);
                line_label(
                    ui,
                    name,
                    &user.username,
                    bold(size),
                    person(c, &user.username, &s.name).gamma_multiply(opacity),
                    false,
                );
                let mark = name.right_center() + vec2(MARK / 2., 0.);
                let color = match status {
                    Status::Missing => {
                        icons::paint(ui.painter(), "folder", mark, 16., c.secondary);
                        c.text
                    }
                    Status::Ready(ready) => {
                        let color = ready_color(ready, c.dark).gamma_multiply(opacity);
                        ui.painter().circle_filled(mark, 4.5, color);
                        color
                    }
                };
                text(
                    ui,
                    r.with_min_x(name.right() + MARK),
                    &self.lang.tr(status.label()),
                    status_size,
                    color,
                );
                if i > 0 {
                    ui.painter().hline(
                        r.x_range(),
                        r.top(),
                        egui::Stroke::new(1., c.border.gamma_multiply(0.65)),
                    );
                }
            }
        }
        s.notices.retain(|m| {
            now.saturating_duration_since(m.at) < if animated { NOTICE + FADE } else { NOTICE }
        });
        let area = notice_area(free, occupied, y, welcome.map(|_| column));
        if area.width() < 100. {
            return;
        }
        let mut lines = Vec::new();
        let mut height = 0.;
        for m in s.notices.iter().rev() {
            let mut job = message_line(m, &s.name, size, c, c.text);
            let pad = if m.icon.is_empty() { 32. } else { 55. };
            job.wrap.max_width = (area.width() - pad).max(28.);
            job.wrap.max_rows = 4;
            let mut galley = ui.painter().layout_job(job);
            // Fit the newest notice into the rows left below the cards in short windows.
            let room = area.height() - height - 26.;
            if galley.size().y > room && lines.is_empty() {
                let rows = galley
                    .rows
                    .iter()
                    .take_while(|row| row.rect().bottom() <= room)
                    .count();
                if rows == 0 {
                    break;
                }
                let mut shorter = (*galley.job).clone();
                shorter.wrap.max_rows = rows;
                shorter.wrap.break_anywhere = rows == 1;
                galley = ui.painter().layout_job(shorter);
            }
            let dims = galley.size() + vec2(pad, 24.);
            if height + dims.y + 2. > area.height() {
                break;
            }
            height += dims.y + 9.;
            lines.push((m, galley, dims));
        }
        let mut y = area.top();
        for (index, (m, galley, dims)) in lines.into_iter().rev().enumerate() {
            let age = now.saturating_duration_since(m.at);
            let born_age = now.saturating_duration_since(m.born);
            let alpha = if animated {
                edge(age, NOTICE).min((born_age.as_secs_f32() / 0.14).clamp(0., 1.))
            } else {
                1.
            };
            let rect =
                Rect::from_min_size(pos2(free.right() - dims.x + (1. - alpha) * 22., y), dims);
            ui.interact(
                rect.intersect(free),
                ui.scope_id().with(("notice", index)),
                egui::Sense::click(),
            );
            let mut p = ui.painter().with_clip_rect(free);
            p.set_opacity(alpha);
            p.rect(
                rect,
                13,
                background,
                egui::Stroke::new(1., c.border),
                egui::StrokeKind::Inside,
            );
            if !m.icon.is_empty() {
                icons::paint(&p, m.icon, rect.left_center() + vec2(23., 0.), 17., c.text);
            }
            p.galley(
                rect.min + vec2(dims.x - galley.size().x - 16., 12.),
                galley,
                c.text,
            );
            y += (dims.y + 9.) * if animated { edge(age, NOTICE) } else { 1. };
            if alpha < 1. {
                ui.ctx().request_repaint();
            } else {
                ui.ctx().request_repaint_after(NOTICE.saturating_sub(age));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_cards_keep_their_width_until_the_panel_reaches_them() {
        for (window, panel) in [(1024., 380.), (640., 301.), (1440., 680.)] {
            let frame = Rect::from_min_size(pos2(0., 0.), vec2(window, 640.));
            let free = frame.shrink(if window < 870. { 12. } else { 26. });
            for t in [0., 0.25, 0.5, 0.75, 1.] {
                let offset = (panel + 18.) * t;
                for remaining in [
                    free.with_min_x(free.left() + offset),
                    free.with_max_x(free.right() - offset),
                ] {
                    let column = status_column(remaining, None);
                    assert_eq!(column.left(), remaining.left());
                    for natural in [180_f32, 275., 320.] {
                        assert_eq!(natural.min(column.width()), natural.min(remaining.width()));
                    }
                    assert!(remaining.contains_rect(column));
                }
            }
        }
    }

    #[test]
    fn notices_move_below_the_cards_only_when_they_need_to() {
        let free = Rect::from_min_size(pos2(26., 82.), vec2(574., 468.));
        let beside = notice_area(free, 275., 150., None);
        assert_eq!(beside.top(), 88.);
        assert_eq!(beside.left(), free.left() + 275. + 16.);
        let narrow = free.with_max_x(free.left() + 296.);
        let below = notice_area(narrow, 275., 150., None);
        assert_eq!(below, narrow.with_min_y(150.));
        let short = notice_area(narrow, 100., 150., None);
        assert_eq!(short.top(), 88.);
        assert_eq!(short.width(), 180.);
    }

    #[test]
    fn status_cards_leave_the_center_clear_with_either_panel_position() {
        for width in [640., 720., 870., 1152., 1440.] {
            let window = Rect::from_min_size(pos2(0., 0.), vec2(width, 720.));
            let free = window.shrink(if width < 870. { 12. } else { 26. });
            let group = crate::chrome::welcome_rect(free);
            assert_eq!(group.center(), window.center());
            let reserved = group.expand(6.);
            let panel = (reserved.left() - free.left()).min(380.);
            assert!(panel >= crate::sidebar::MIN_WIDTH);
            for t in [0., 0.25, 0.5, 0.75, 1.] {
                let offset = (panel + 18.) * t;
                for remaining in [
                    free.with_min_x(free.left() + offset),
                    free.with_max_x(free.right() - offset),
                ] {
                    let column = status_column(remaining, Some(reserved));
                    assert!(remaining.contains_rect(column));
                    assert!(!column.intersects(group));
                    assert!(column.width() >= 180.);
                }
            }
        }
    }

    #[test]
    fn only_ready_indicators_vanish_before_chat() {
        assert_eq!(edge(Duration::from_secs(3), READY), 0.);
        assert_eq!(edge(Duration::from_secs(3), NOTICE), 1.);
        assert!((edge(NOTICE + FADE / 2, NOTICE) - 0.5).abs() < 0.01);
        assert_eq!(edge(NOTICE + FADE, NOTICE), 0.);
    }
}
