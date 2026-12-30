// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{Bounce, Look, View};
use egui::{
    Color32, Context, CursorIcon, Frame, Id, Modal, Sense, Stroke, Ui, Vec2, color_picker, vec2,
};
use yucha_core::config::{Appearance, hex_color};

#[derive(Clone, Copy)]
pub(super) enum Target {
    Accent,
    Secondary,
    Subtitles,
}

pub(super) struct Picker {
    target: Target,
    original: Color32,
    selected: Color32,
    text: String,
    open: bool,
}

fn hex(color: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
}

fn parse(text: &str) -> Option<Color32> {
    let digits = text.trim().strip_prefix('#').unwrap_or(text.trim());
    Color32::from_hex(&hex_color(&format!("#{digits}"))?).ok()
}

pub(super) fn swatch(ui: &mut Ui, picker: &mut Option<Picker>, target: Target, color: Color32) {
    let (chip, hit) = ui.allocate_exact_size(Vec2::splat(32.), Sense::click());
    ui.painter().circle(
        chip.center(),
        13.,
        color,
        Stroke::new(1.5, ui.visuals().text_color()),
    );
    if hit
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(hex(color))
        .clicked()
    {
        *picker = Some(Picker {
            target,
            original: color,
            selected: color,
            text: hex(color),
            open: true,
        });
    }
}

pub(super) fn show(
    ctx: &Context,
    view: &View<'_>,
    picker: &mut Option<Picker>,
    draft: &mut Appearance,
) {
    let id = Id::unique("color-picker");
    let bounce = Bounce::new(ctx, id, picker.as_ref().is_some_and(|p| p.open));
    if bounce.finished() {
        *picker = None;
        return;
    }
    let Some(p) = picker else { return };
    let frame = Frame::new()
        .inner_margin(16.)
        .corner_radius(16)
        .fill(view.p.surface)
        .stroke(Stroke::new(1., view.p.border));
    let mut save = false;
    let mut cancel = false;
    let close = bounce.show(ctx, Modal::new(id).frame(frame), |ui| {
        let width = (ctx.content_rect().width() - 60.).clamp(244., 300.);
        ui.set_width(width);
        view.style_controls(ui);
        ui.spacing_mut().slider_width = width - 12.;
        ui.spacing_mut().item_spacing = vec2(6., 8.);
        egui::ScrollArea::vertical()
            .max_height((ctx.content_rect().height() - 110.).max(110.))
            .show(ui, |ui| {
                if color_picker::color_picker_color32(
                    ui,
                    &mut p.selected,
                    color_picker::Alpha::Opaque,
                ) {
                    p.text = hex(p.selected);
                }
                for (id, color) in [(9504, p.original), (9505, p.selected)] {
                    ui.horizontal(|ui| {
                        let (chip, _) = ui.allocate_exact_size(Vec2::splat(22.), Sense::hover());
                        ui.painter().circle(
                            chip.center(),
                            10.,
                            color,
                            Stroke::new(1., view.p.border),
                        );
                        ui.add_sized([92., 24.], egui::Label::new(view.lang.tr(id).as_ref()));
                        if id == 9504 {
                            ui.monospace(hex(color));
                        } else if ui
                            .add(
                                egui::TextEdit::singleline(&mut p.text)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(96.),
                            )
                            .changed()
                            && let Some(color) = parse(&p.text)
                        {
                            p.selected = color;
                        }
                    });
                }
                if parse(&p.text).is_none() {
                    ui.colored_label(ui.visuals().error_fg_color, view.lang.tr(9513).as_ref());
                }
            });
        ui.horizontal(|ui| {
            let w = (width - 6.) / 2.;
            let (_, rect) = ui.allocate_space(vec2(w, 36.));
            cancel = view.button(ui, rect, 44, "", Look::Outline).clicked();
            ui.add_enabled_ui(parse(&p.text).is_some(), |ui| {
                let (_, rect) = ui.allocate_space(vec2(w, 36.));
                save = view.button(ui, rect, 9406, "", Look::Primary).clicked();
            });
        });
    });
    if p.open && (close || cancel || save) {
        if save && let Some(color) = parse(&p.text) {
            let field = match p.target {
                Target::Accent => &mut draft.accent_color,
                Target::Secondary => &mut draft.accent_color2,
                Target::Subtitles => &mut draft.sub_color,
            };
            *field = hex(color);
        }
        p.open = false;
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paste_only_opaque_rgb_values() {
        assert_eq!(parse(" #a0B1c2 "), Some(Color32::from_rgb(160, 177, 194)));
        assert_eq!(parse("a0B1c2"), parse("#a0B1c2"));
        for bad in ["", "##ffffff", "#fff", "#ff4455ff", "#abc12x"] {
            assert_eq!(parse(bad), None);
        }
    }
}
