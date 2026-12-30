// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{Look, Tab, View};
use crate::{chrome, icons, motion};
use egui::{CursorIcon, FontId, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};

const TABS: [(Tab, u32, &str); 4] = [
    (Tab::Room, 16, "users"),
    (Tab::General, 30, "sliders-horizontal"),
    (Tab::Theme, 22, "palette"),
    (Tab::About, 39, "info"),
];

impl View<'_> {
    pub(super) fn tabs(&self, ui: &Ui, area: Rect, active: &mut Tab, dev: bool) {
        let p = self.p;
        let painter = ui.painter();
        let label = |id, size| {
            painter.layout_no_wrap(
                self.lang.tr(id).into_owned(),
                FontId::proportional(size),
                p.text,
            )
        };
        let labels = TABS.map(|(_, id, _)| label(id, 13.));
        let text_widths = labels.each_ref().map(|l| l.size().x.ceil());
        let separate = if !dev {
            0.
        } else if area.width() < 500. {
            40.
        } else {
            74.
        };
        let remaining = area.width() - separate;
        let title_size = if remaining < 260. {
            15.
        } else if area.width() < 560. {
            18.
        } else {
            21.
        };
        let title = label(15, title_size);
        let title_width = if remaining >= title.size().x + 158. {
            painter.galley(
                pos2(area.left(), chrome::line_top(&title, area.center().y)),
                title.clone(),
                p.text,
            );
            title.size().x + 12.
        } else {
            let at = area.left_center() + vec2(11., 0.);
            icons::paint(painter, "settings", at, 19., p.text);
            ui.interact(
                Rect::from_center_size(at, vec2(22., 32.)),
                ui.scope_id().with("title"),
                Sense::hover(),
            )
            .on_hover_text(chrome::hint_text(title.text()));
            28.
        };
        let available = remaining - title_width;
        let items = Layout::fit(available, text_widths);
        let center = area.left_center() + vec2(title_width + available / 2., 0.);
        let dock = Rect::from_center_size(center, vec2(items.width(), 42.));
        let items = std::array::from_fn::<_, 4, _>(|i| (labels[i].text(), TABS[i].2));
        if let Some(index) = pills(
            ui,
            dock,
            p,
            ui.scope_id().with("tabs"),
            *active as usize,
            &items,
        ) {
            *active = TABS[index].0;
        }
        let mut free = area;
        if dev {
            let width = separate - 6.;
            let rect = Rect::from_center_size(
                area.right_center() - vec2(width / 2., 0.),
                vec2(width, 36.),
            );
            free.max.x = rect.left();
            let look = Look::Tab {
                selected: *active == Tab::Dev,
                compact: width < 50.,
            };
            if self.button(ui, rect, 77, "code", look).clicked() {
                *active = Tab::Dev;
            }
        }
        drag_header(ui, free, dock);
    }
}

fn drag_header(ui: &Ui, head: Rect, dock: Rect) {
    if !ui.is_enabled() || ui.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
        return;
    }
    let middle = head.with_min_x(dock.left()).with_max_x(dock.right());
    for (index, rect) in [
        head.with_max_x(dock.left()),
        head.with_min_x(dock.right()),
        middle.with_max_y(dock.top()),
        middle.with_min_y(dock.bottom()),
    ]
    .into_iter()
    .enumerate()
    {
        if rect.is_positive()
            && ui
                .interact(rect, ui.scope_id().with(("drag", index)), Sense::drag())
                .drag_started_by(egui::PointerButton::Primary)
        {
            crate::chrome::start_drag(ui.ctx());
        }
    }
}

/// A shared single-selection control. Its owner commits the click, which can
/// be deferred until a file chooser returns. Labels double as icon tooltips.
pub(crate) fn pills(
    ui: &Ui,
    rect: Rect,
    p: &crate::palette::Palette,
    id: egui::Id,
    active: usize,
    items: &[(&str, &str)],
) -> Option<usize> {
    pills_with_font(ui, rect, p, id, active, items, FontId::proportional(13.))
}

pub(crate) fn pills_with_font(
    ui: &Ui,
    rect: Rect,
    p: &crate::palette::Palette,
    id: egui::Id,
    active: usize,
    items: &[(&str, &str)],
    font: FontId,
) -> Option<usize> {
    if items.is_empty() || !rect.is_positive() {
        return None;
    }
    let painter = ui.painter();
    let labels: Vec<_> = items
        .iter()
        .map(|(name, _)| painter.layout_no_wrap((*name).to_owned(), font.clone(), p.text))
        .collect();
    let n = items.len() as f32;
    let inset = if rect.height() >= 40. { 5. } else { 4. };
    let inner = rect.shrink(inset);
    let available = (inner.width() - 3. * (n - 1.)).max(0.);
    let spare = (available - labels.iter().map(|t| t.size().x.ceil()).sum::<f32>()) / n;
    let can_hide = items.iter().all(|(_, icon)| !icon.is_empty());
    let text = !can_hide || (spare >= 12. && items.iter().all(|(name, _)| !name.is_empty()));
    let icons = can_hide && (!text || spare >= 38.);
    let mut x = inner.left();
    let cells: Vec<_> = labels
        .iter()
        .map(|t| {
            let w = if text && spare >= 0. {
                t.size().x.ceil() + spare
            } else {
                available / n
            };
            let cell = Rect::from_min_size(pos2(x, inner.top()), vec2(w, inner.height()));
            x = cell.right() + 3.;
            cell
        })
        .collect();
    painter.rect_filled(rect, 24, p.bg);
    painter.rect_stroke(rect, 24, Stroke::new(1., p.border), StrokeKind::Inside);
    let pill = indicator(ui.ctx(), id, rect, active, &cells);
    if let Some(pill) = pill {
        painter.with_clip_rect(rect).rect_filled(pill, 20, p.accent);
    }
    // Share one line box so descenders in one label never shift it above its neighbors.
    let text_top = rect.center().y - labels[0].size().y * 0.5;
    let mut clicked = None;
    for (i, (cell, label)) in cells.into_iter().zip(labels).enumerate() {
        let (name, icon) = items[i];
        let response = ui
            .interact(cell, id.with(i), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| {
            WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), i == active, name)
        });
        if response.clicked() {
            clicked = Some(i);
            ui.ctx().request_repaint();
        }
        if response.has_focus() {
            painter.rect_stroke(
                cell.expand(2.),
                20,
                Stroke::new(1., p.accent),
                StrokeKind::Inside,
            );
        }
        let icon_offset = if text { (label.size().x + 6.) / 2. } else { 0. };
        let at = pos2(
            cell.center().x - label.size().x * 0.5 + if icons { 11. } else { 0. },
            text_top,
        );
        let ink = |clip: Rect, color| {
            let painter = painter.with_clip_rect(clip);
            if icons {
                icons::paint(
                    &painter,
                    icon,
                    cell.center() - vec2(icon_offset, 0.),
                    16.,
                    color,
                );
            }
            if text {
                painter.galley_with_override_text_color(at, label.clone(), color);
            }
        };
        // Keep the text readable even as the leading edge crosses another label.
        let normal = p.muted.lerp_to_gamma(p.text, motion::hot(&response));
        if let Some(pill) = pill.filter(|r| r.intersects(cell)) {
            if pill.left() > cell.left() {
                ink(cell.with_max_x(pill.left()), normal);
            }
            if pill.right() < cell.right() {
                ink(cell.with_min_x(pill.right()), normal);
            }
            ink(cell.intersect(pill), p.on_accent);
        } else {
            ink(cell, normal);
        }
        if !text || label.size().x > cell.width() {
            chrome::hint(response, name);
        }
    }
    clicked
}

struct Layout {
    widths: [f32; 4],
}

impl Layout {
    // Two 5 px insets and three 3 px inter-tab gaps.
    const GAPS: f32 = 19.;

    fn fit(available: f32, text: [f32; 4]) -> Self {
        let spare = (available - Self::GAPS - text.iter().sum::<f32>()) / 4.;
        if spare < 12. {
            return Self {
                widths: [((available - Self::GAPS) / 4.).min(48.); 4],
            };
        }
        let icons = spare >= 38.;
        let extra = spare.min(if icons { 50. } else { 28. });
        Self {
            widths: text.map(|w| w + extra),
        }
    }

    fn width(&self) -> f32 {
        self.widths.iter().sum::<f32>() + Self::GAPS
    }
}

#[derive(Clone, Copy)]
struct Glide {
    from: Rect,
    to: Rect,
    start: f64,
}

impl Glide {
    const TURN: f32 = 0.115;
    const DURATION: f32 = Self::TURN + 0.36;

    fn sample(self, elapsed: f32) -> Rect {
        let delta = self.to.left() - self.from.left();
        let width = self.from.width().max(self.to.width()) + (delta.abs() * 0.45).min(34.);
        let left = if delta > 0. {
            self.from.left()
        } else {
            self.from.right() - width
        };
        let middle = Rect::from_center_size(
            pos2(left + delta * 0.30 + width * 0.5, self.to.center().y),
            vec2(width, self.to.height() * 0.91),
        );
        let stretch = bezier((elapsed.min(Self::TURN)) / 0.12, [0.4, 0., 0.6, 1.]);
        let turn = self.from.lerp_towards(&middle, stretch);
        let settle = bezier((elapsed - Self::TURN) / 0.36, [0.22, 1., 0.36, 1.]);
        turn.lerp_towards(&self.to, settle)
    }
}

#[derive(Clone, Copy)]
struct Marker {
    active: usize,
    glide: Option<Glide>,
}

fn indicator(
    ctx: &egui::Context,
    id: egui::Id,
    dock: Rect,
    active: usize,
    cells: &[Rect],
) -> Option<Rect> {
    let scale = ctx.global_style().animation_time / 0.14;
    let now = ctx.input(|i| i.time);
    let id = id.with("indicator");
    let origin = dock.min.to_vec2();
    let local = |i| cells.get(i).copied().map(|r: Rect| r.translate(-origin));
    let target = local(active);
    let mut marker = ctx.data(|d| d.get_temp::<Marker>(id)).unwrap_or(Marker {
        active,
        glide: None,
    });
    let elapsed = |g: Glide| (now - g.start) as f32 / scale;
    if scale <= 0. || target.is_none() {
        marker.glide = None;
    } else if marker.active != active {
        marker.glide = local(marker.active).zip(target).map(|(from, to)| {
            // Use local coordinates so scrolling or sliding the containing pane
            // never interrupts a glide. Retarget at the current visual position.
            let from = marker.glide.map_or(from, |g| g.sample(elapsed(g)));
            Glide {
                from,
                to,
                start: now,
            }
        });
    }
    marker.active = active;
    let result = match marker.glide {
        Some(g)
            if elapsed(g) < Glide::DURATION
                && target.is_some_and(|r| (r.width() - g.to.width()).abs() < 0.5) =>
        {
            ctx.request_repaint();
            Some(g.sample(elapsed(g)))
        }
        _ => {
            marker.glide = None;
            target
        }
    };
    ctx.data_mut(|d| d.insert_temp(id, marker));
    result.map(|r| r.translate(origin))
}

// CSS cubic-bezier specifies time on the x axis. Invert x before sampling y.
pub(super) fn bezier(t: f32, [x1, y1, x2, y2]: [f32; 4]) -> f32 {
    if t <= 0. || t >= 1. {
        return t.clamp(0., 1.);
    }
    let cubic = |u: f32, a: f32, b: f32| {
        let v = 1. - u;
        u * (3. * v * (a * v + b * u) + u * u)
    };
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..12 {
        let u = (lo + hi) / 2.;
        if cubic(u, x1, x2) < t {
            lo = u;
        } else {
            hi = u;
        }
    }
    cubic((lo + hi) / 2., y1, y2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_the_group_preserves_the_glide_and_disabling_effects_finishes_it() {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.14);
        let id = egui::Id::unique("moving-pill");
        let step = |time, active, y| {
            let dock = Rect::from_min_size(pos2(40., y), vec2(200., 38.));
            let cells = [dock.with_max_x(140.), dock.with_min_x(140.)];
            let mut pill = Rect::NOTHING;
            let mut output = ctx.run_pass(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    pill = indicator(ctx, id, dock, active, &cells).unwrap();
                },
            );
            output.textures_delta.clear();
            pill
        };
        assert_eq!(step(0., 0, 0.).left(), 40.);
        assert_eq!(step(0.1, 1, 4.).left(), 40.);
        let stretched = step(0.215, 1, 74.);
        assert!(stretched.width() > 130.);
        assert_eq!(stretched.center().y, 93.);
        assert_eq!(step(0.215, 0, 74.), stretched);
        ctx.all_styles_mut(|s| s.animation_time = 0.);
        assert_eq!(step(0.22, 0, 2.).left(), 40.);
    }

    #[test]
    fn glide_stretches_in_both_directions_and_lands_on_the_selected_tab() {
        let a = Rect::from_min_size(pos2(0., 0.), vec2(76., 32.));
        let b = Rect::from_min_size(pos2(300., 0.), vec2(110., 32.));
        for (from, to) in [(a, b), (b, a)] {
            let glide = Glide {
                from,
                to,
                start: 0.,
            };
            assert_eq!(glide.sample(0.), from);
            let turn = glide.sample(Glide::TURN);
            assert!((143.0..=144.0).contains(&turn.width()));
            assert!((29.0..30.0).contains(&turn.height()));
            assert_eq!(turn.center().y, from.center().y);
            assert!(turn.left() > a.left() && turn.right() < b.right());
            assert_eq!(glide.sample(Glide::DURATION), to);
        }
    }

    #[test]
    fn narrow_headers_keep_four_distinct_targets() {
        for width in [126., 160., 280., 344., 448., 536.] {
            let layout = Layout::fit(width, [51., 63., 30., 81.]);
            assert!(layout.width() <= width);
            assert!(layout.widths.iter().all(|w| *w >= 26.));
        }
    }
}
