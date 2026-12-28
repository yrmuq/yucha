// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{chrome, motion, palette::Palette};
use egui::{
    Align, CursorIcon, Frame, Id, Key, Layout, Popup, Role, ScrollArea, Sense, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo, vec2,
};
use std::sync::OnceLock;

static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();

/// Reuse the collection already opened to install the UI fonts at startup.
pub(crate) fn cache_families(system: &mut fontique::Collection) {
    FAMILIES.get_or_init(|| {
        let mut names: Vec<_> = system
            .family_names()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "sans-serif")
            .map(str::to_owned)
            .collect();
        names.sort_by_cached_key(|s| s.to_lowercase());
        names.dedup();
        names
    });
}

fn font_options<'a>(saved: &'a str, available: &'a [String]) -> (Vec<&'a str>, usize) {
    let mut names = vec!["sans-serif"];
    if !saved.is_empty() && saved != "sans-serif" && !available.iter().any(|s| s == saved) {
        names.push(saved);
    }
    names.extend(available.iter().map(String::as_str));
    let active = names.iter().position(|&s| s == saved).unwrap_or(0);
    (names, active)
}

pub(super) fn subtitle_font(ui: &mut Ui, p: &Palette, value: &mut String) {
    let available = FAMILIES.get().map_or(&[][..], Vec::as_slice);
    let (names, active) = font_options(value, available);
    if let Some(i) = dropdown(
        ui,
        p,
        ui.make_persistent_id("subtitle-font"),
        active,
        &names,
    ) {
        *value = names[i].to_owned();
    }
}

/// A compact menu with a fixed-width trigger, virtualized rows and a centered
/// selection. Each instance owns its scroll offset and keyboard cursor.
pub(crate) fn dropdown(
    ui: &mut Ui,
    p: &Palette,
    id: Id,
    active: usize,
    items: &[&str],
) -> Option<usize> {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 34.));
    let popup_id = id.with("options");
    let open = Popup::is_id_open(ui.ctx(), popup_id);
    let label = items.get(active).copied().unwrap_or("—");
    let response = ui.interact(
        rect,
        id,
        if items.is_empty() {
            Sense::hover()
        } else {
            Sense::click()
        },
    );
    response.widget_info(|| {
        WidgetInfo::labeled(
            Role::ComboBox,
            response.enabled() && !items.is_empty(),
            label,
        )
    });
    let hot = motion::hot(&response);
    let border = if open || response.has_focus() {
        p.accent
    } else {
        p.border.lerp_to_gamma(p.muted, hot)
    };
    ui.painter().rect(
        rect,
        9,
        p.bg.lerp_to_gamma(p.raised, hot * 0.4),
        Stroke::new(1., border),
        StrokeKind::Inside,
    );
    let clipped = chrome::line_label(
        ui,
        rect.shrink2(vec2(21., 0.)),
        label,
        egui::FontId::proportional(14.),
        p.text,
        true,
    );
    if items.is_empty() {
        return None;
    }
    let caret = rect.right_center() - vec2(12., 0.);
    let sign = if open { -1. } else { 1. };
    ui.painter().add(egui::Shape::line(
        vec![
            caret + vec2(-4., -1.8 * sign),
            caret + vec2(0., 2. * sign),
            caret + vec2(4., -1.8 * sign),
        ],
        Stroke::new(1.6, p.muted),
    ));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let response = if clipped && !open {
        chrome::hint(response, label)
    } else {
        response
    };
    if !response.enabled() {
        if open {
            Popup::close_id(ui.ctx(), popup_id);
        }
        return None;
    }

    let last = items.len() - 1;
    let cursor_id = popup_id.with("cursor");
    let mut cursor = if open {
        ui.ctx()
            .data(|d| d.get_temp::<usize>(cursor_id))
            .unwrap_or(active)
    } else {
        active
    }
    .min(last);
    let mut keyboard = false;
    if open || response.has_focus() {
        keyboard = ui.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
                cursor = (cursor + 1).min(last);
            } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                cursor = cursor.saturating_sub(1);
            } else {
                return false;
            }
            true
        });
        if !open && keyboard {
            return Some(cursor);
        }
    }
    if open && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space)) {
        Popup::close_id(ui.ctx(), popup_id);
        response.request_focus();
        return Some(cursor);
    }
    if keyboard || !open && response.clicked() {
        ui.ctx().data_mut(|d| d.insert_temp(cursor_id, cursor));
    }
    let screen = ui.ctx().content_rect();
    let free = (screen.bottom() - rect.bottom()).max(rect.top() - screen.top());
    let h = chrome::MENU_ROW;
    let height = (free - 28.)
        .clamp(h * 2., h * 8.)
        .min(h * items.len() as f32);
    let width = rect.width().max(170.).min(screen.width() - 16.);
    let frame = Frame::new()
        .fill(p.surface)
        .corner_radius(12)
        .inner_margin(6)
        .stroke(Stroke::new(1., p.border))
        .shadow(ui.visuals().popup_shadow);
    let mut choice = None;
    Popup::from_toggle_button_response(&response)
        .id(popup_id)
        .width(width)
        .gap(4.)
        .layout(Layout::top_down(Align::Min))
        .frame(frame)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(width - 14.);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let mut list = ScrollArea::vertical()
                .id_salt(id)
                .max_height(height)
                .min_scrolled_height(0.);
            if !open || keyboard {
                let offset = ((cursor as f32 + 0.5) * h - height / 2.)
                    .clamp(0., (items.len() as f32 * h - height).max(0.));
                list = list.vertical_scroll_offset(offset);
            }
            list.show_rows(ui, h, items.len(), |ui, rows| {
                for i in rows {
                    if chrome::menu_entry(ui, p, items[i], cursor == i).clicked() {
                        choice = Some(i);
                        ui.close();
                    }
                }
            });
        });
    choice
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_font_survives_a_missing_installation_without_duplicates() {
        let available = ["Noto Sans".to_owned(), "Source Serif".to_owned()];
        let (names, active) = font_options("Source Serif", &available);
        assert_eq!(names, ["sans-serif", "Noto Sans", "Source Serif"]);
        assert_eq!(active, 2);
        let (names, active) = font_options("Legacy", &available);
        assert_eq!(names[active], "Legacy");
        assert_eq!(font_options("", &[]), (vec!["sans-serif"], 0));
    }
}
