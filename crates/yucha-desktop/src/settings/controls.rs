// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{icons, palette::Palette};
use egui::{
    Align, Align2, Color32, CursorIcon, FontId, Frame, Layout, Rect, Response, RichText, Role,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, vec2,
};
use std::ops::RangeInclusive;
use yucha_core::i18n::Catalog;

pub(super) struct View<'a> {
    pub p: &'a Palette,
    pub lang: &'a Catalog,
}

#[derive(Clone, Copy)]
pub(super) enum Look {
    Primary,
    Outline,
    Flat,
    Icon,
    Tab { selected: bool, compact: bool },
    Segment(bool),
}

impl View<'_> {
    pub fn button(&self, ui: &Ui, rect: Rect, id: u32, icon: &str, look: Look) -> Response {
        let p = self.p;
        let response = ui
            .interact(rect, ui.make_persistent_id((id, icon)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let label = self.lang.tr(id);
        response.widget_info(|| match look {
            Look::Segment(on) | Look::Tab { selected: on, .. } => {
                WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), on, &label)
            }
            _ => WidgetInfo::labeled(Role::Button, ui.is_enabled(), &label),
        });
        let (mut bg, fg) = match look {
            Look::Primary => (p.accent, p.on_accent),
            Look::Outline | Look::Icon => (p.raised, p.text),
            Look::Segment(true) => (p.raised, p.accent),
            Look::Tab { selected: true, .. } => (p.surface.lerp_to_gamma(p.accent, 0.12), p.accent),
            Look::Flat => (Color32::TRANSPARENT, p.text),
            _ => (Color32::TRANSPARENT, p.muted),
        };
        let glow = crate::motion::hot(&response);
        if matches!(look, Look::Tab { .. } | Look::Segment(_)) {
            let selected = matches!(look, Look::Tab { selected: true, .. } | Look::Segment(true));
            let amount =
                crate::motion::ease(ui.ctx(), response.id.with("selected"), selected, 0.12);
            let fill = if matches!(look, Look::Tab { .. }) {
                p.surface.lerp_to_gamma(p.accent, 0.12)
            } else {
                p.raised
            };
            bg = fill.gamma_multiply(amount);
        }
        bg = if bg == Color32::TRANSPARENT {
            p.raised.gamma_multiply(glow)
        } else {
            bg.lerp_to_gamma(fg, 0.08 * glow)
        };
        let painter = ui.painter();
        let radius = if matches!(look, Look::Icon) { 16 } else { 9 };
        painter.rect_filled(rect, radius, bg);
        if response.has_focus() || matches!(look, Look::Outline) {
            let color = if response.has_focus() {
                p.accent
            } else {
                p.border
            };
            painter.rect_stroke(rect, radius, Stroke::new(1.0, color), StrokeKind::Inside);
        }
        let size = if matches!(look, Look::Segment(_)) {
            13.0
        } else {
            14.0
        };
        let text = painter.layout_no_wrap(label.to_string(), FontId::proportional(size), fg);
        let icon_only = matches!(look, Look::Icon | Look::Tab { compact: true, .. });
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
            let top_left = rect.center() + vec2(offset / 2.0, 0.0) - text.size() / 2.0;
            painter.with_clip_rect(rect).galley(top_left, text, fg);
        }
        if icon_only || !fits {
            response.on_hover_text(label.as_ref())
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
        let origin = row.min + vec2(0.0, y - text.size().y / 2.0);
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
            let mut hit = ui.interact(row, control, Sense::click());
            if hit.clicked() {
                *value = !*value;
                hit.mark_changed();
            }
            hit.widget_info(|| {
                WidgetInfo::selected(Role::CheckBox, true, *value, self.lang.tr(id))
            });
            let t = crate::motion::ease(ui.ctx(), hit.id, *value, 0.135);
            let back = self.p.muted.lerp_to_gamma(self.p.accent, t);
            let knob = self.p.surface.lerp_to_gamma(self.p.on_accent, t);
            ui.painter().rect_filled(rect, 12, back);
            ui.painter()
                .circle_filled(rect.left_center() + vec2(11.5 + 17.0 * t, 0.0), 8.0, knob);
            if hit.hovered() || hit.has_focus() {
                ui.painter().rect_stroke(
                    rect.expand(2.0),
                    14,
                    Stroke::new(1.0, self.p.accent),
                    StrokeKind::Outside,
                );
            }
            hit.on_hover_cursor(CursorIcon::PointingHand);
        });
    }

    pub fn segments(&self, ui: &mut Ui, id: u32, value: &mut String, options: &[(&str, u32)]) {
        let sizes: Vec<_> = options
            .iter()
            .map(|(_, key)| {
                let text = ui.painter().layout_no_wrap(
                    self.lang.tr(*key).into_owned(),
                    FontId::proportional(13.0),
                    self.p.text,
                );
                text.size().x + 26.0
            })
            .collect();
        let total = sizes.iter().sum::<f32>();
        self.row(ui, id, total + 6.0, |ui| {
            let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 35.0), Sense::hover());
            ui.painter().rect_filled(bar, 10, self.p.bg);
            let scale = (bar.width() - 6.0) / total;
            let mut x = bar.left() + 3.0;
            for (&(name, key), width) in options.iter().zip(sizes) {
                let segment = bar.shrink(3.0).with_min_x(x).with_max_x(x + width * scale);
                if self
                    .button(ui, segment, key, "", Look::Segment(name == value))
                    .clicked()
                {
                    *value = name.to_owned();
                }
                x = segment.right();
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
                .button(ui, less.shrink(3.0), 9008, "minus", Look::Icon)
                .clicked()
            {
                *value = value.saturating_sub(change).max(*range.start());
            }
            if self
                .button(ui, more.shrink(3.0), 9009, "plus", Look::Icon)
                .clicked()
            {
                *value = value.saturating_add(change).min(*range.end());
            }
            ui.painter().text(
                bar.center(),
                Align2::CENTER_CENTER,
                format!("{value}{unit}"),
                FontId::proportional(14.0),
                self.p.text,
            );
        });
    }

    pub fn text_input(ui: &mut Ui, text: &mut String, password: bool) {
        ui.add(
            egui::TextEdit::singleline(text)
                .password(password)
                .desired_width(ui.available_width() - 18.0)
                .margin(egui::Margin::symmetric(8, 7)),
        );
    }

    pub fn source(&self, ui: &mut Ui, file: &mut String) -> bool {
        let mut pick = false;
        self.row(ui, 9010, 370.0, |ui| {
            let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
            ui.painter().rect_filled(bar, 10, self.p.bg);
            let bar = bar.shrink(3.0);
            let auto = bar.with_max_x(bar.center().x);
            let pick_file = bar.with_min_x(bar.center().x);
            let desktop = self.button(ui, auto, 9011, "monitor", Look::Segment(file.is_empty()));
            if desktop.on_hover_text(self.lang.tr(9012).as_ref()).clicked() {
                file.clear();
            }
            let image = self.button(
                ui,
                pick_file,
                9013,
                "image",
                Look::Segment(!file.is_empty()),
            );
            pick = image.clicked();
            if !file.is_empty() {
                image.on_hover_text(file.as_str());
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
                .on_hover_text(text);
            });
    }

    pub fn swatch(&self, ui: &mut Ui, value: &mut String, color: Color32) {
        let mut rgb = [color.r(), color.g(), color.b()];
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            *value = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
        }
    }

    pub fn swatches(&self, ui: &mut Ui) {
        let p = self.p;
        for color in [p.on_accent, p.secondary, p.accent, p.muted, p.bg] {
            let (chip, response) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
            ui.painter()
                .circle(chip.center(), 11.0, color, Stroke::new(1.0, p.border));
            response.on_hover_text(color.to_hex());
        }
    }
}
