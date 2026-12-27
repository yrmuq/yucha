// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{Look, Tab, View};
use crate::{icons, motion};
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
                area.left_center() - vec2(0., title.size().y / 2.),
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
            .on_hover_text(title.text());
            28.
        };
        let available = remaining - title_width;
        let items = Layout::fit(available, text_widths);
        let center = area.left_center() + vec2(title_width + available / 2., 0.);
        let dock = Rect::from_center_size(center, vec2(items.width(), 42.));
        painter.rect_filled(dock, 21, p.raised);
        painter.rect_stroke(dock, 21, Stroke::new(1., p.border), StrokeKind::Inside);

        let previous = *active;
        let mut x = dock.left() + 5.;
        let responses = TABS.map(|(tab, _, _)| {
            let rect = Rect::from_min_size(
                pos2(x, dock.top() + 5.),
                vec2(items.widths[tab as usize], 32.),
            );
            x = rect.right() + 3.;
            let response = ui
                .interact(rect, ui.make_persistent_id(tab), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if response.clicked() {
                *active = tab;
            }
            response
        });
        if dev {
            let width = separate - 6.;
            let rect = Rect::from_center_size(
                area.right_center() - vec2(width / 2., 0.),
                vec2(width, 36.),
            );
            let look = Look::Tab {
                selected: *active == Tab::Dev,
                compact: width < 50.,
            };
            if self.button(ui, rect, 77, "code", look).clicked() {
                *active = Tab::Dev;
            }
        }
        let rect = |tab: Tab| responses.get(tab as usize).map(|r| r.rect);
        if let Some(target) = rect(*active) {
            let pill = indicator(ui, rect(previous), target);
            painter.with_clip_rect(dock).rect_filled(pill, 16, p.accent);
        }
        for ((response, text), (tab, _, icon)) in responses.into_iter().zip(labels).zip(TABS) {
            let selected = *active == tab;
            response.widget_info(|| {
                WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), selected, text.text())
            });
            let rect = response.rect;
            let hover = motion::hot(&response);
            let amount = motion::ease(ui.ctx(), response.id.with("ink"), selected, 0.18);
            let fg = p
                .muted
                .lerp_to_gamma(p.text, hover)
                .lerp_to_gamma(p.on_accent, amount);
            if response.has_focus() {
                painter.rect_stroke(
                    rect.expand(2.),
                    18,
                    Stroke::new(1., p.accent),
                    StrokeKind::Inside,
                );
            }
            if items.icons {
                let shift = if items.text {
                    (text.size().x + 6.) / 2.
                } else {
                    0.
                };
                icons::paint(painter, icon, rect.center() - vec2(shift, 0.), 16., fg);
            }
            if items.text {
                let at =
                    rect.center() - text.size() / 2. + vec2(if items.icons { 11. } else { 0. }, 0.);
                painter.galley_with_override_text_color(at, text, fg);
            } else {
                response.on_hover_text(text.text());
            }
        }
    }
}

struct Layout {
    text: bool,
    icons: bool,
    widths: [f32; 4],
}

impl Layout {
    // Two 5 px insets and three 3 px inter-tab gaps.
    const GAPS: f32 = 19.;

    fn fit(available: f32, text: [f32; 4]) -> Self {
        let spare = (available - Self::GAPS - text.iter().sum::<f32>()) / 4.;
        if spare < 12. {
            return Self {
                text: false,
                icons: true,
                widths: [((available - Self::GAPS) / 4.).min(48.); 4],
            };
        }
        let icons = spare >= 38.;
        let extra = spare.min(if icons { 50. } else { 28. });
        Self {
            text: true,
            icons,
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

fn indicator(ui: &Ui, previous: Option<Rect>, target: Rect) -> Rect {
    let scale = ui.ctx().global_style().animation_time / 0.14;
    let now = ui.input(|i| i.time);
    let id = ui.scope_id().with("settings-pill");
    let mut glide = ui.ctx().data(|data| data.get_temp::<Glide>(id));
    if scale > 0.
        && let Some(from) = previous
        && from != target
    {
        // A second click while gliding starts from the visible position.
        let from = glide
            .filter(|g| g.to == from)
            .map_or(from, |g| g.sample((now - g.start) as f32 / scale));
        let next = Glide {
            from,
            to: target,
            start: now,
        };
        ui.ctx().data_mut(|data| data.insert_temp(id, next));
        glide = Some(next);
    }
    if scale > 0.
        && let Some(g) = glide
        && g.to == target
        && previous.is_some()
    {
        let elapsed = (now - g.start) as f32 / scale;
        if elapsed < Glide::DURATION {
            ui.ctx().request_repaint();
            return g.sample(elapsed);
        }
    }
    if glide.is_some() {
        ui.ctx().data_mut(|data| data.remove::<Glide>(id));
    }
    target
}

// CSS cubic-bezier specifies time on the x axis. Invert x before sampling y.
fn bezier(t: f32, [x1, y1, x2, y2]: [f32; 4]) -> f32 {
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
            assert!(layout.text || layout.icons);
        }
    }
}
