// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    App,
    chrome::text,
    icons, motion,
    palette::Palette,
    room::{FADE, NOTICE, READY},
};
use egui::{Color32 as C, FontId, Rect, Ui, pos2, vec2};
use std::time::{Duration, Instant};
use yucha_core::playlist::Repeat;

pub fn person(c: Palette, name: &str, me: &str) -> C {
    if name == me {
        return c.accent;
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

fn edge(age: Duration, lifetime: Duration) -> f32 {
    (1. - age.saturating_sub(lifetime).as_secs_f32() / FADE.as_secs_f32()).clamp(0., 1.)
}

impl App {
    pub fn overlays(&mut self, ui: &Ui, free: Rect, c: Palette) {
        let now = Instant::now();
        let animated = motion::enabled(ui.ctx());
        let background = c.surface.gamma_multiply(self.motion.osd_alpha);
        let card = |r: Rect| {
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
        let left_width = (free.width() * 0.43).min(304.);
        let mut y = free.top() + 6.;
        let mut occupied = 0f32;
        let mut badge = |value: &str, icon: &str| {
            if y + 49. > free.bottom() {
                return;
            }
            let width = (ui
                .painter()
                .layout_no_wrap(value.to_owned(), FontId::proportional(size), c.text)
                .size()
                .x
                + 62.)
                .min(left_width);
            let r = Rect::from_min_size(pos2(free.left(), y), vec2(width, 47.));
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
        if s.users.len() > 1 {
            if let Some(u) = s.users.iter().find(|u| u.file.is_none()) {
                badge(
                    &format!("{} · {}", u.username, self.lang.tr(9126)),
                    "folder",
                );
            } else if s.mismatch() {
                badge(&self.lang.tr(9112), "info");
            }
        }
        let mut rows = Vec::new();
        for user in &s.users {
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
            if opacity > 0. && y + row_height * (rows.len() + 1) as f32 + 12. <= free.bottom() {
                if ready {
                    ui.ctx().request_repaint_after(Duration::from_millis(32));
                }
                rows.push((user, ready, opacity));
            }
        }
        if !rows.is_empty() {
            let w = left_width.min(237.);
            occupied = occupied.max(w);
            let outer = Rect::from_min_size(
                pos2(free.left(), y),
                vec2(w, row_height * rows.len() as f32 + 12.),
            );
            card(outer);
            let status_width = (w * 0.49).clamp(48., 110.);
            for (i, (user, ready, opacity)) in rows.into_iter().enumerate() {
                let r = Rect::from_min_size(
                    outer.min + vec2(10., 6. + i as f32 * row_height),
                    vec2(w - 20., row_height),
                );
                let color = match (ready, c.dark) {
                    (true, true) => C::from_rgb(122, 224, 190),
                    (true, false) => C::from_rgb(15, 100, 71),
                    (false, true) => C::from_rgb(255, 154, 158),
                    (false, false) => C::from_rgb(173, 41, 58),
                }
                .gamma_multiply(opacity);
                let mut name = r;
                name.min.x += 4.;
                name.max.x = r.right() - status_width;
                text(
                    ui,
                    name,
                    &user.username,
                    size,
                    person(c, &user.username, &s.name).gamma_multiply(opacity),
                );
                let mut status = r;
                status.min.x = name.right() + 19.;
                ui.painter()
                    .circle_filled(status.left_center() - vec2(11., 0.), 3.8, color);
                text(
                    ui,
                    status,
                    &self.lang.tr(if ready { 87 } else { 88 }),
                    (size - 2.).max(13.),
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
        let width = (free.width() - occupied - 16.).min(520.);
        if width < 100. {
            return;
        }
        let mut lines = Vec::new();
        let mut height = 0.;
        for m in s.notices.iter().rev() {
            let mut job = egui::text::LayoutJob::default();
            let format = |color| egui::TextFormat {
                font_id: FontId::proportional(size),
                color,
                ..Default::default()
            };
            if !m.name.is_empty() {
                let mut name = format(person(c, &m.name, &s.name));
                name.font_id = crate::sidebar::bold(size);
                job.append(&m.name, 0., name);
            }
            job.append(
                &m.text,
                if m.name.is_empty() { 0. } else { 12. },
                format(c.text),
            );
            let pad = if m.icon.is_empty() { 32. } else { 55. };
            job.wrap.max_width = (width - pad).max(28.);
            job.wrap.max_rows = 4;
            job.wrap.break_anywhere = true;
            let galley = ui.painter().layout_job(job);
            let dims = galley.size() + vec2(pad, 24.);
            if height + dims.y + 8. > free.height() {
                break;
            }
            height += dims.y + 9.;
            lines.push((m, galley, dims));
        }
        let mut y = free.top() + 6.;
        for (m, galley, dims) in lines.into_iter().rev() {
            let age = now.saturating_duration_since(m.at);
            let alpha = if animated {
                edge(age, NOTICE).min((age.as_secs_f32() / 0.14).clamp(0., 1.))
            } else {
                1.
            };
            let rect =
                Rect::from_min_size(pos2(free.right() - dims.x + (1. - alpha) * 22., y), dims);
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
    fn only_ready_indicators_vanish_before_chat() {
        assert_eq!(edge(Duration::from_secs(3), READY), 0.);
        assert_eq!(edge(Duration::from_secs(3), NOTICE), 1.);
        assert!((edge(NOTICE + FADE / 2, NOTICE) - 0.5).abs() < 0.01);
        assert_eq!(edge(NOTICE + FADE, NOTICE), 0.);
    }
}
