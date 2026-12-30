// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    App,
    bar::{self, Control},
    chrome, motion,
    palette::Palette,
};
use egui::{Align2, Context, Pos2, Rect, Sense, Slider, Stroke, StrokeKind, Ui, vec2};
use std::time::{Duration, Instant};
use yucha_core::{i18n::Catalog, player::Action};

const LIFE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Panel {
    Horizontal,
    Vertical,
}

fn panel(popup: Control, recent: bool, setting: &str) -> Option<Panel> {
    match popup {
        Control::Volume => Some(Panel::Vertical),
        Control::None if recent => Some(if setting == "vertical" {
            Panel::Vertical
        } else {
            Panel::Horizontal
        }),
        _ => None,
    }
}

impl App {
    pub(crate) fn change_volume(&mut self, value: f64) {
        if self.player.muted {
            self.apply(Action::ToggleMute);
        }
        self.volume(value);
        self.motion.flash = Some(Instant::now());
    }

    pub(crate) fn volume_panel(&mut self, ctx: &Context, c: Palette, anchor: Pos2, opened: bool) {
        let recent = self
            .motion
            .flash
            .and_then(|at| LIFE.checked_sub(at.elapsed()));
        let setting = &self.store.data().appearance.volume_overlay;
        let Some(mode) = panel(self.popup, recent.is_some(), setting) else {
            return;
        };
        let maximum = self.store.data().appearance.volume_ceiling() as f64;
        let (response, changed, mute_clicked) = paint_volume_area(
            ctx,
            c,
            &self.lang,
            mode,
            anchor,
            self.quick,
            self.player.volume,
            maximum,
            self.player.muted,
        );
        if mute_clicked {
            self.apply(Action::ToggleMute);
        }
        if let Some(value) = changed {
            self.change_volume(value);
        }
        if !opened && ctx.input(|i| i.pointer.primary_clicked()) && response.clicked_elsewhere() {
            self.popup = Control::None;
            self.motion.flash = None;
            ctx.request_repaint();
            return;
        }
        if response.contains_pointer() {
            if self.popup != Control::Volume {
                self.motion.flash = Some(Instant::now());
            }
            let delta = chrome::wheel(ctx);
            if delta != 0. {
                self.change_volume(self.player.volume + delta);
            }
        }
        if let Some(left) = recent {
            ctx.request_repaint_after(left);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn show_pip_volume(
    ctx: &Context,
    c: Palette,
    lang: &Catalog,
    volume: f64,
    maximum: f64,
    muted: bool,
    setting: &str,
    quick_open: bool,
    flash: &mut Option<Instant>,
    anchor: Pos2,
) -> (Option<f64>, bool) {
    let recent = flash.and_then(|at| LIFE.checked_sub(at.elapsed()));
    let Some(mode) = panel(Control::None, recent.is_some(), setting) else {
        return (None, false);
    };
    let (response, mut changed, mute_clicked) = paint_volume_area(
        ctx, c, lang, mode, anchor, quick_open, volume, maximum, muted,
    );
    if ctx.input(|i| i.pointer.primary_clicked()) && response.clicked_elsewhere() {
        *flash = None;
        ctx.request_repaint();
        return (changed, mute_clicked);
    }
    if response.contains_pointer() {
        *flash = Some(Instant::now());
        let delta = chrome::wheel(ctx);
        if delta != 0. {
            changed = Some((volume + delta).clamp(0., maximum));
        }
    }
    if let Some(left) = recent {
        ctx.request_repaint_after(left);
    }
    (changed, mute_clicked)
}

#[allow(clippy::too_many_arguments)]
fn paint_volume_area(
    ctx: &Context,
    c: Palette,
    lang: &Catalog,
    mode: Panel,
    anchor: Pos2,
    quick: bool,
    level: f64,
    maximum: f64,
    muted: bool,
) -> (egui::Response, Option<f64>, bool) {
    let vertical = mode == Panel::Vertical;
    let size = if vertical {
        vec2(56., 184.)
    } else {
        vec2(244., 42.)
    };
    let pos = if vertical {
        anchor - vec2(0., 18.)
    } else {
        ctx.content_rect().center_bottom() - vec2(0., if quick { 142. } else { 88. })
    };
    let mut changed = None;
    let mut mute_clicked = false;
    let response = egui::Area::new(egui::Id::unique(("volume-panel", vertical)))
        .order(egui::Order::Foreground)
        .movable(false)
        .fade_in(false)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(size, Sense::click());
            ui.painter().rect(
                r,
                13,
                c.surface,
                Stroke::new(1., c.border),
                StrokeKind::Inside,
            );
            let (button, slider, digits) = if vertical {
                (
                    r.center_bottom() - vec2(0., 17.),
                    Rect::from_center_size(r.center(), vec2(30., 120.)),
                    r.center_top() + vec2(0., 17.),
                )
            } else {
                (
                    r.left_center() + vec2(22., 0.),
                    Rect::from_center_size(r.center() - vec2(4., 0.), vec2(148., 30.)),
                    r.right_center() - vec2(26., 0.),
                )
            };
            let mute = ui
                .interact(
                    Rect::from_center_size(button, vec2(30., 30.)),
                    ui.scope_id().with("mute"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let hot = motion::hot(&mute);
            ui.painter()
                .rect_filled(mute.rect, 8, c.accent.gamma_multiply(0.15 * hot));
            bar::speaker(
                ui.painter(),
                button,
                if muted { c.accent_text() } else { c.text },
                muted,
            );
            let label = lang.tr(9133);
            mute.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, muted, label.as_ref())
            });
            if chrome::hint(mute, &label).clicked() {
                mute_clicked = true;
            }
            changed = slider_input(ui, slider, vertical, level, maximum);
            ui.painter().text(
                digits,
                Align2::CENTER_CENTER,
                format!("{:.0}", changed.unwrap_or(level)),
                crate::sidebar::medium(14.),
                c.text,
            );
        })
        .response;
    (response, changed, mute_clicked)
}

fn slider_input(ui: &mut Ui, area: Rect, vertical: bool, volume: f64, maximum: f64) -> Option<f64> {
    let mut value = volume;
    ui.spacing_mut().slider_width = if vertical {
        area.height()
    } else {
        area.width()
    };
    let mut slider = Slider::new(&mut value, 0.0..=maximum)
        .integer()
        .show_value(false)
        .trailing_fill(true);
    if vertical {
        slider = slider.vertical();
    }
    // egui aligns a vertical slider at the left of the supplied rectangle.
    let thickness = ui
        .text_style_height(&egui::TextStyle::Body)
        .max(ui.spacing().interact_size.y);
    let bounds = if vertical {
        vec2(thickness, area.height())
    } else {
        vec2(area.width(), thickness)
    };
    ui.place(Rect::from_center_size(area.center(), bounds), slider)
        .changed()
        .then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn orientation_only_affects_temporary_display() {
        for setting in ["horizontal", "vertical"] {
            assert_eq!(
                panel(Control::Volume, false, setting),
                Some(Panel::Vertical)
            );
            assert_eq!(panel(Control::Quality, true, setting), None);
            assert_eq!(panel(Control::None, false, setting), None);
        }
        assert_eq!(
            panel(Control::None, true, "horizontal"),
            Some(Panel::Horizontal)
        );
        assert_eq!(
            panel(Control::None, true, "vertical"),
            Some(Panel::Vertical)
        );
    }
}
