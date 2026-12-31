// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    chrome::{hint, line_top},
    icons,
    palette::Palette,
};
use egui::{
    Align, Color32, CursorIcon, FontId, Frame, Layout, Rect, Response, RichText, Role, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, vec2,
};
use std::ops::RangeInclusive;
use yucha_core::i18n::Catalog;

pub(crate) struct View<'a> {
    pub p: &'a Palette,
    pub lang: &'a Catalog,
}

#[derive(Clone, Copy)]
pub(crate) enum Look {
    Primary,
    Outline,
    Flat,
    Icon,
    Step,
    Tab { selected: bool, compact: bool },
}

/// One focusable target for the entire labelled row, including wrapped labels.
#[cfg(test)]
pub(crate) fn toggle(ui: &mut Ui, p: &Palette, label: &str, value: &mut bool) -> Response {
    let width = ui.available_width();
    let text = ui.painter().layout(
        label.to_owned(),
        FontId::proportional(14.),
        p.text,
        (width - 54.).max(1.),
    );
    let (row, hit) =
        ui.allocate_exact_size(vec2(width, (text.size().y + 6.).max(32.)), Sense::click());
    ui.painter().galley(
        egui::pos2(row.left(), line_top(&text, row.center().y)),
        text,
        p.text,
    );
    let rect = Rect::from_center_size(row.right_center() - vec2(20., 0.), vec2(40., 23.));
    switch(ui, p, label, value, rect, hit)
}

fn switch(
    ui: &Ui,
    p: &Palette,
    label: &str,
    value: &mut bool,
    rect: Rect,
    mut hit: Response,
) -> Response {
    if hit.clicked() {
        *value = !*value;
        hit.mark_changed();
    }
    hit.widget_info(|| WidgetInfo::selected(Role::CheckBox, hit.enabled(), *value, label));
    let t = crate::motion::ease(ui.ctx(), hit.id, *value, 0.135);
    let back = p.muted.lerp_to_gamma(p.accent, t);
    let knob = p.surface.lerp_to_gamma(p.on_accent, t);
    ui.painter().rect_filled(rect, 12, back);
    ui.painter()
        .circle_filled(rect.left_center() + vec2(11.5 + 17. * t, 0.), 8., knob);
    if hit.has_focus() && !matches!(hit.focused_via(), Some(egui::FocusDirection::None)) {
        ui.painter().rect_stroke(
            rect.expand(2.),
            14,
            Stroke::new(1.5, p.accent),
            StrokeKind::Outside,
        );
    }
    hit.on_hover_cursor(CursorIcon::PointingHand)
}

impl View<'_> {
    pub(crate) fn style_controls(&self, ui: &mut Ui) {
        let visuals = ui.visuals_mut();
        visuals.extreme_bg_color = self.p.bg;
        visuals.widgets.inactive.bg_fill = self.p.bg;
        visuals.widgets.inactive.weak_bg_fill = self.p.bg;
    }

    pub fn button(&self, ui: &Ui, rect: Rect, id: u32, icon: &str, look: Look) -> Response {
        let p = self.p;
        let response = ui
            .interact(rect, ui.make_persistent_id((id, icon)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let label = self.lang.tr(id);
        response.widget_info(|| match look {
            Look::Tab { selected: on, .. } => {
                WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), on, &label)
            }
            _ => WidgetInfo::labeled(Role::Button, ui.is_enabled(), &label),
        });
        let (bg, fg) = match look {
            Look::Primary => (p.accent, p.on_accent),
            Look::Outline | Look::Icon | Look::Flat => (p.bg, p.text),
            // The +/- buttons sit inside a field that already uses the control background.
            Look::Step => (p.button, p.text),
            Look::Tab { selected, .. } => {
                let amount =
                    crate::motion::ease(ui.ctx(), response.id.with("selected"), selected, 0.12);
                let fill = p.surface.lerp_to_gamma(p.accent, 0.12);
                let fg = if selected { p.accent_text() } else { p.muted };
                (p.bg.lerp_to_gamma(fill, amount), fg)
            }
        };
        let bg = bg.lerp_to_gamma(fg, 0.08 * crate::motion::hot(&response));
        let painter = ui.painter();
        let round = matches!(look, Look::Icon | Look::Step);
        let radius = if round { 16 } else { 9 };
        painter.rect_filled(rect, radius, bg);
        if response.has_focus() || matches!(look, Look::Outline) {
            let color = if response.has_focus() {
                p.accent
            } else {
                p.border
            };
            painter.rect_stroke(rect, radius, Stroke::new(1.0, color), StrokeKind::Inside);
        }
        let text = painter.layout_no_wrap(label.to_string(), FontId::proportional(14.), fg);
        let icon_only = round || matches!(look, Look::Tab { compact: true, .. });
        let has_icon = !icon.is_empty();
        let offset = if has_icon { 24.0 } else { 0.0 };
        let fits = text.size().x + offset <= rect.width() - 3.0;
        if has_icon {
            let shift = if icon_only || !fits {
                0.0
            } else {
                (text.size().x + 7.0) * 0.5
            };
            icons::paint(painter, icon, rect.center() - vec2(shift, 0.0), 16.0, fg);
        }
        if !icon_only && (fits || !has_icon) {
            let top_left = egui::pos2(
                rect.center().x + (offset - text.size().x) / 2.,
                line_top(&text, rect.center().y),
            );
            painter.with_clip_rect(rect).galley(top_left, text, fg);
        }
        if icon_only || !fits {
            hint(response, &label)
        } else {
            response
        }
    }

    pub fn section(&self, ui: &mut Ui, title: u32, content: impl FnOnce(&mut Ui)) {
        if ui.min_rect().height() > 10.0 {
            ui.add_space(16.0);
        }
        ui.label(
            RichText::new(self.lang.tr(title))
                .color(self.p.muted)
                .size(14.0)
                .strong(),
        );
        ui.add_space(8.0);
        Frame::new()
            .fill(self.p.raised)
            .stroke(Stroke::new(1.0, self.p.border))
            .corner_radius(10)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.set_width(ui.available_width());
                content(ui);
            });
    }

    pub fn row(&self, ui: &mut Ui, title: u32, width: f32, controls: impl FnOnce(&mut Ui)) {
        self.row_with_bounds(ui, title, width, |ui, _| controls(ui));
    }

    fn row_with_bounds(
        &self,
        ui: &mut Ui,
        title: u32,
        width: f32,
        controls: impl FnOnce(&mut Ui, Rect),
    ) {
        let full = ui.available_width();
        let pad = if full > 450.0 { 16.0 } else { 10.0 };
        let label = self.lang.tr(title);
        let text =
            ui.painter()
                .layout_no_wrap(label.to_string(), FontId::proportional(15.0), self.p.text);
        let stacked = full - 2.0 * pad < width + text.size().x + 14.0;
        let height = if stacked { 78.0 } else { 49.0 };
        let separator = ui.min_rect().height() > 0.0;
        let (_, row) = ui.allocate_space(vec2(full, height));
        if separator {
            ui.painter()
                .hline(row.x_range(), row.top(), Stroke::new(1.0, self.p.border));
        }
        let row = row.shrink2(vec2(pad, 0.0));
        let y = if stacked { 17.0 } else { height / 2.0 };
        let origin = row.min + vec2(0.0, line_top(&text, y));
        ui.painter()
            .with_clip_rect(row)
            .galley(origin, text, self.p.text);
        let control_rect = row
            .with_min_x(row.right() - row.width().min(width))
            .with_min_y(row.bottom() - 49.0);
        let mut editor = ui.new_child(
            UiBuilder::new()
                .id_salt(title)
                .max_rect(control_rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        editor.spacing_mut().item_spacing = vec2(8.0, 4.0);
        editor.spacing_mut().interact_size = vec2(32.0, 32.0);
        editor.name_inputs(label, |ui| controls(ui, row));
    }

    pub fn toggle(&self, ui: &mut Ui, id: u32, value: &mut bool) {
        self.row_with_bounds(ui, id, 42.0, |ui, row| {
            let (control, rect) = ui.allocate_space(vec2(40.0, 23.0));
            let hit = ui.interact(row, control, Sense::click());
            switch(ui, self.p, &self.lang.tr(id), value, rect, hit);
        });
    }

    pub fn segments(&self, ui: &mut Ui, id: u32, value: &mut String, options: &[(&str, u32)]) {
        let labels: Vec<_> = options.iter().map(|(_, key)| self.lang.tr(*key)).collect();
        let items: Vec<_> = labels.iter().map(|text| (text.as_ref(), "")).collect();
        let width = labels
            .iter()
            .map(|name| {
                let text = ui.painter().layout_no_wrap(
                    name.to_string(),
                    FontId::proportional(13.),
                    self.p.text,
                );
                text.size().x.ceil() + 28.
            })
            .sum::<f32>()
            + 10.;
        if width + 20. > ui.available_width() {
            self.row(ui, id, 185., |ui| {
                let active = options
                    .iter()
                    .position(|(key, _)| *key == value)
                    .unwrap_or(0);
                let names: Vec<_> = labels.iter().map(|name| name.as_ref()).collect();
                if let Some(i) =
                    super::dropdown(ui, self.p, ui.make_persistent_id(id), active, &names)
                {
                    *value = options[i].0.to_owned();
                }
            });
            return;
        }
        self.row(ui, id, width, |ui| {
            let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 37.), Sense::hover());
            let active = options
                .iter()
                .position(|(key, _)| *key == value)
                .unwrap_or(0);
            if let Some(i) =
                super::pills(ui, bar, self.p, ui.make_persistent_id(id), active, &items)
            {
                *value = options[i].0.to_owned();
            }
        });
    }

    pub fn step(
        &self,
        ui: &mut Ui,
        id: u32,
        value: &mut u16,
        range: RangeInclusive<u16>,
        change: u16,
        unit: &str,
    ) {
        self.row(ui, id, 122.0, |ui| {
            let (bar, _) = ui.allocate_exact_size(vec2(122.0, 34.0), Sense::hover());
            ui.painter().rect_filled(bar, 9, self.p.bg);
            let less = bar.with_max_x(bar.left() + 32.0);
            let more = bar.with_min_x(bar.right() - 32.0);
            if self
                .button(ui, less.shrink(3.0), 9008, "minus", Look::Step)
                .clicked()
            {
                *value = value.saturating_sub(change).max(*range.start());
            }
            if self
                .button(ui, more.shrink(3.0), 9009, "plus", Look::Step)
                .clicked()
            {
                *value = value.saturating_add(change).min(*range.end());
            }
            crate::chrome::line_label(
                ui,
                bar.shrink2(vec2(32., 0.)),
                &format!("{value}{unit}"),
                FontId::proportional(14.0),
                self.p.text,
                true,
            );
        });
    }

    pub fn source(&self, ui: &mut Ui, file: &mut String, error: Option<&str>) -> bool {
        let mut pick = false;
        self.row(ui, 9010, 370.0, |ui| {
            let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 37.), Sense::hover());
            let bar = if let Some(message) = error.filter(|_| file.is_empty()) {
                let (info, rest) = bar.split_left_right_at_x(bar.left() + 28.);
                let hit = ui
                    .interact(
                        info,
                        ui.make_persistent_id("wallpaper-error"),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                hit.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), message));
                ui.painter()
                    .circle_filled(info.center(), 10., Color32::from_rgb(248, 149, 40));
                ui.painter().text(
                    info.center(),
                    egui::Align2::CENTER_CENTER,
                    "i",
                    crate::sidebar::bold(15.),
                    Color32::BLACK,
                );
                egui::Popup::from_toggle_button_response(&hit).show(|ui| {
                    ui.set_max_width(266.);
                    ui.label(message);
                });
                rest
            } else {
                bar
            };
            let id = ui.make_persistent_id("source");
            let items = [
                (self.lang.tr(9011), "monitor"),
                (self.lang.tr(9013), "image"),
            ];
            match super::pills(
                ui,
                bar,
                self.p,
                id,
                usize::from(!file.is_empty()),
                &items.each_ref().map(|(name, icon)| (name.as_ref(), *icon)),
            ) {
                Some(0) => file.clear(),
                Some(_) => pick = true,
                None => {}
            }
            if let Some(response) = ui.ctx().read_response(id.with(0usize)) {
                hint(response, &self.lang.tr(9012));
            }
            if !file.is_empty()
                && let Some(response) = ui.ctx().read_response(id.with(1usize))
            {
                hint(response, file);
            }
        });
        if !file.is_empty() {
            let name = std::path::Path::new(file)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            self.note(ui, &name);
        }
        pick
    }

    pub fn note(&self, ui: &mut Ui, text: &str) {
        Frame::new()
            .inner_margin(egui::Margin::symmetric(16, 5))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(text).color(self.p.muted).size(13.0)).truncate(),
                )
                .on_hover_text(crate::chrome::hint_text(text));
            });
    }

    pub fn swatches(&self, ui: &mut Ui) {
        let p = self.p;
        for color in [p.on_accent, p.secondary, p.accent, p.muted, p.bg] {
            let (chip, response) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
            ui.painter()
                .circle(chip.center(), 11.0, color, Stroke::new(1.0, p.border));
            hint(response, &color.to_hex());
        }
    }
}
