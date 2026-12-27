// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Room, playback and live appearance preferences. Cancel drops the entire preview.

mod controls;

use crate::{CHANNEL, VERSION, motion, palette::Palette};
use controls::{Look, View};
use egui::{
    Align2, Color32, Context, FontId, Frame, Modal, Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder,
    Vec2, vec2,
};
use yucha_core::{
    config::{Appearance, Settings, YOUTUBE_QUALITIES},
    i18n::Catalog,
};

pub enum DialogAction {
    Save(Box<Settings>),
    PickImage,
    Reset,
    ResetDev,
    Proxy,
    Update,
    Youtube,
    RemoveYoutube,
    Connect(Box<Settings>),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
enum Tab {
    Room,
    #[default]
    General,
    Theme,
    About,
    Dev,
}

#[derive(Default)]
pub struct Dialog {
    draft: Option<Settings>,
    closing: Option<Settings>,
    changed_tab: Option<f64>,
    check_room: bool,
    tab: Tab,
    save_failed: bool,
}

impl Dialog {
    pub fn open(&mut self, original: &Settings, theme_tab: bool) {
        self.save_failed = false;
        self.check_room = false;
        self.draft = Some(original.clone());
        self.tab = if theme_tab { Tab::Theme } else { Tab::General };
    }

    pub fn retry(&mut self, draft: Settings, failed: bool) {
        self.draft = Some(draft);
        self.save_failed = failed;
        if !failed {
            self.tab = Tab::Theme;
        }
    }

    pub fn room(&mut self, original: &Settings) {
        self.open(original, false);
        self.tab = Tab::Room;
    }

    pub fn draft(&self) -> Option<&Settings> {
        self.draft.as_ref()
    }

    pub fn theme_open(&self) -> bool {
        self.tab == Tab::Theme && self.draft.is_some()
    }

    pub fn image_chosen(&mut self, path: String) {
        if self.theme_open()
            && !path.is_empty()
            && let Some(settings) = &mut self.draft
        {
            settings.appearance.material_you = true;
            settings.appearance.material_image = path;
        }
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        palette: &Palette,
        lang: &Catalog,
        error: Option<&str>,
    ) -> Option<DialogAction> {
        let open = self.draft.is_some();
        let opacity = motion::ease(ctx, egui::Id::unique("settings-open"), open, 0.145);
        if open || opacity <= 0.0 {
            self.closing = None;
        }
        let draft = self.draft.as_mut().or(self.closing.as_mut())?;
        let mut connect = false;
        let view = View { p: palette, lang };
        let mut action = None;
        let mut save = false;
        let size = (ctx.content_rect().size() - Vec2::splat(22.0))
            .min(Vec2::splat(724.0))
            .max(vec2(256.0, 208.0));
        let frame = Frame::new()
            .fill(palette.surface.gamma_multiply(opacity))
            .corner_radius(16)
            .stroke(Stroke::new(1.0, palette.border.gamma_multiply(opacity)))
            .shadow(egui::epaint::Shadow {
                offset: [0, 10],
                blur: 45,
                spread: 0,
                color: Color32::from_black_alpha(85).gamma_multiply(opacity),
            });
        let id = egui::Id::unique("settings");
        let area = Modal::default_area(id)
            .fade_in(false)
            .anchor(Align2::CENTER_CENTER, vec2(0., (1. - opacity) * 9.));
        let response = Modal::new(id)
            .area(area)
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(142).gamma_multiply(opacity))
            .show(ctx, |ui| {
                if !open {
                    ui.disable();
                }
                ui.set_opacity(opacity);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let (bounds, _) = ui.allocate_exact_size(size, Sense::hover());
                let compact = size.x < 530.0 || size.y < 500.0;
                let pad = if compact { 12.0 } else { 23.0 };
                let head_h = if compact { 46.0 } else { 64.0 };
                let tabs_h = if compact { 45.0 } else { 67.0 };
                let foot_h = if compact { 52.0 } else { 74.0 };
                let inside = bounds.shrink2(vec2(pad, 0.0));
                let head = inside.with_max_y(inside.top() + head_h);
                let foot = inside.with_min_y(inside.bottom() - foot_h);
                for y in [head.bottom(), foot.top()] {
                    ui.painter()
                        .hline(bounds.x_range(), y, Stroke::new(1.0, palette.border));
                }
                ui.painter().text(
                    head.left_center(),
                    Align2::LEFT_CENTER,
                    lang.tr(15),
                    FontId::proportional(22.0),
                    palette.text,
                );
                let close = Rect::from_center_size(
                    head.right_center() - vec2(15.0, 0.0),
                    Vec2::splat(30.0),
                );
                if view.button(ui, close, 140, "x", Look::Icon).clicked() {
                    ui.close();
                }
                let tabs = inside
                    .with_min_y(head.bottom())
                    .with_max_y(head.bottom() + tabs_h);
                let previous = self.tab;
                view.tabs(ui, tabs, &mut self.tab, draft.appearance.dev_tab);
                let now = ctx.input(|i| i.time);
                if self.tab != previous {
                    self.changed_tab = Some(now);
                }
                let progress = self
                    .changed_tab
                    .filter(|_| motion::enabled(ctx))
                    .map_or(1., |start| ((now - start) as f32 / 0.135).clamp(0., 1.));
                if progress < 1. {
                    ctx.request_repaint();
                }
                let t = (1. - progress).powi(3);
                let body = inside.with_min_y(tabs.bottom()).with_max_y(foot.top());
                let mut pane = ui.new_child(
                    UiBuilder::new()
                        .max_rect(body.translate(vec2(0., 6. * t)))
                        .id_salt(self.tab),
                );
                pane.multiply_opacity(1. - 0.5 * t);
                pane.set_clip_rect(body);
                pane.visuals_mut().override_text_color = Some(palette.text);
                pane.visuals_mut().extreme_bg_color = palette.bg;
                pane.style_mut().override_font_id = Some(FontId::proportional(14.0));
                ScrollArea::vertical()
                    .id_salt(self.tab)
                    .auto_shrink(false)
                    .show(&mut pane, |ui| {
                        ui.add_space(6.0);
                        if self.save_failed {
                            view.note(ui, &format!("{} · YUCHA-9105", lang.tr(9105)));
                        }
                        let a = &mut draft.appearance;
                        match self.tab {
                            Tab::Room => {
                                view.connection(ui, &mut draft.connection);
                                if self.check_room && !draft.connection.configured() {
                                    view.note(ui, lang.tr(46).as_ref());
                                }
                                if let Some(selected) = view.connections(ui) {
                                    action = Some(selected);
                                }
                            }
                            Tab::General => view.general(ui, a),
                            Tab::Theme => {
                                if view.theme(ui, a, error) {
                                    action = Some(DialogAction::PickImage);
                                }
                            }
                            Tab::About => {
                                if view.about(ui, a) {
                                    action = Some(DialogAction::Update);
                                }
                            }
                            Tab::Dev => view.dev(ui, a),
                        }
                        ui.add_space(16.0);
                    });
                let button = |inset: f32, width| {
                    Rect::from_center_size(
                        foot.right_center() - vec2(inset + width / 2.0, 0.0),
                        vec2(width, 38.0),
                    )
                };
                if self.tab == Tab::Room {
                    let width = (foot.width() - 153.).clamp(36., 156.);
                    if view
                        .button(
                            ui,
                            button(foot.width() - width, width),
                            21,
                            "users",
                            Look::Outline,
                        )
                        .clicked()
                    {
                        self.check_room = true;
                        connect = draft.connection.configured();
                    }
                }
                if matches!(self.tab, Tab::General | Tab::Dev) {
                    let icon_only = foot.width() < 260.0;
                    let width = if icon_only { 36.0 } else { 92.0 };
                    let reset = button(foot.width() - width, width);
                    if view
                        .button(
                            ui,
                            reset,
                            70,
                            "rotate-ccw",
                            if icon_only { Look::Icon } else { Look::Flat },
                        )
                        .clicked()
                    {
                        if self.tab == Tab::Dev {
                            draft.appearance.reset_dev();
                            action = Some(DialogAction::ResetDev);
                        } else {
                            draft.appearance = Appearance::default();
                            action = Some(DialogAction::Reset);
                        }
                    }
                }
                if view
                    .button(ui, button(62.0, 84.0), 44, "", Look::Outline)
                    .clicked()
                {
                    ui.close();
                }
                save = view
                    .button(ui, button(0.0, 52.0), 43, "", Look::Primary)
                    .clicked();
            });
        if !open {
            return None;
        }
        if response.should_close() || save || connect {
            let committed = self.draft.take()?;
            if motion::enabled(ctx) {
                self.closing = Some(committed.clone());
                ctx.request_repaint();
            }
            return if connect {
                Some(DialogAction::Connect(Box::new(committed)))
            } else if save {
                Some(DialogAction::Save(Box::new(committed)))
            } else {
                None
            };
        }
        action
    }
}

impl View<'_> {
    fn tabs(&self, ui: &mut Ui, area: Rect, active: &mut Tab, dev: bool) {
        let tabs = [
            (Tab::Room, 16, "users", 110.0),
            (Tab::General, 30, "sliders-horizontal", 124.0),
            (Tab::Theme, 22, "palette", 93.0),
            (Tab::About, 39, "info", 143.0),
            (Tab::Dev, 77, "code", 82.0),
        ];
        let count = if dev { 5 } else { 4 };
        let compact = area.width() < if dev { 562.0 } else { 478.0 };
        let mut x = area.left();
        for &(tab, id, icon, wide) in &tabs[..count] {
            let width = if compact {
                area.width() / count as f32
            } else {
                wide
            };
            let rect = Rect::from_center_size(
                area.left_center() + vec2(x - area.left() + width / 2.0, 0.0),
                vec2(width - 3.0, 38.0),
            );
            let look = Look::Tab {
                selected: *active == tab,
                compact,
            };
            if self.button(ui, rect, id, icon, look).clicked() {
                *active = tab;
            }
            x += width;
        }
    }

    fn theme(&self, ui: &mut Ui, a: &mut Appearance, error: Option<&str>) -> bool {
        let mut pick = false;
        self.section(ui, 9000, |ui| {
            self.segments(
                ui,
                22,
                &mut a.theme,
                &[("auto", 143), ("dark", 23), ("light", 24)],
            );
            self.toggle(ui, 9001, &mut a.material_you);
            if a.material_you {
                pick = self.source(ui, &mut a.material_image);
                if let Some(message) = error {
                    self.note(ui, message);
                }
                self.row(ui, 9002, 150.0, |ui| self.swatches(ui));
            } else {
                self.row(ui, 26, 78.0, |ui| {
                    self.swatch(ui, &mut a.accent_color, self.p.accent);
                    self.swatch(ui, &mut a.accent_color2, self.p.secondary);
                });
            }
            self.step(ui, 9003, &mut a.chat_font_size, 14..=20, 1, "");
            self.step(ui, 29, &mut a.ui_font_size, 10..=16, 1, "");
        });
        self.section(ui, 55, |ui| {
            self.row(ui, 9004, 225.0, |ui| {
                let color = Color32::from_hex(&a.sub_color).unwrap_or(Color32::WHITE);
                self.swatch(ui, &mut a.sub_color, color);
                Self::text_input(ui, &mut a.sub_font, false);
            });
            self.step(ui, 54, &mut a.sub_font_size, 52..=58, 1, "");
        });
        pick
    }

    fn general(&self, ui: &mut Ui, a: &mut Appearance) {
        self.section(ui, 9005, |ui| {
            self.row(ui, 38, 172.0, |ui| {
                let languages = [
                    ("System", self.lang.tr(143)),
                    ("Russian", "Русский".into()),
                    ("English", "English".into()),
                ];
                let selected = languages
                    .iter()
                    .find(|(k, _)| *k == a.language)
                    .unwrap_or(&languages[0]);
                egui::ComboBox::from_id_salt("language")
                    .width(ui.available_width())
                    .selected_text(selected.1.as_ref())
                    .show_ui(ui, |ui| {
                        for (key, name) in &languages {
                            ui.selectable_value(&mut a.language, key.to_string(), name.as_ref());
                        }
                    });
            });
            self.row(ui, 144, 172.0, |ui| {
                egui::ComboBox::from_id_salt("yt-quality")
                    .width(ui.available_width())
                    .selected_text(format!("{}p", a.youtube_quality))
                    .show_ui(ui, |ui| {
                        for height in YOUTUBE_QUALITIES.into_iter().rev() {
                            ui.selectable_value(
                                &mut a.youtube_quality,
                                height,
                                format!("{height}p"),
                            );
                        }
                    });
            });
            self.segments(ui, 115, &mut a.main_panel, &[("left", 117), ("right", 116)]);
            self.step(ui, 90, &mut a.panel_width, 240..=900, 10, "");
            self.segments(
                ui,
                35,
                &mut a.volume_overlay,
                &[("horizontal", 36), ("vertical", 37)],
            );
            self.step(ui, 34, &mut a.volume_max, 100..=200, 5, " %");
            self.toggle(ui, 31, &mut a.autoplay_next);
        });
        self.section(ui, 9200, |ui| {
            self.toggle(ui, 9201, &mut a.animations);
            self.toggle(ui, 67, &mut a.check_updates);
        });
    }

    fn connection(&self, ui: &mut Ui, c: &mut yucha_core::config::Connection) {
        self.section(ui, 16, |ui| {
            self.row(ui, 17, 310.0, |ui| Self::text_input(ui, &mut c.host, false));
            self.row(ui, 18, 106.0, |ui| {
                ui.add(egui::DragValue::new(&mut c.port).range(1..=65535));
            });
            self.row(ui, 19, 310.0, |ui| Self::text_input(ui, &mut c.name, false));
            self.row(ui, 20, 310.0, |ui| {
                Self::text_input(ui, &mut c.password, true)
            });
            self.row(ui, 16, 310.0, |ui| Self::text_input(ui, &mut c.room, false));
        });
    }

    fn connections(&self, ui: &mut Ui) -> Option<DialogAction> {
        let mut result = None;
        self.section(ui, 9202, |ui| {
            self.row(ui, 179, 156., |ui| {
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
                if self
                    .button(ui, r, 9203, "settings", Look::Outline)
                    .clicked()
                {
                    result = Some(DialogAction::Proxy);
                }
            });
            self.row(ui, 124, 305., |ui| {
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
                let (import, remove) = r.split_left_right_at_x(r.center().x);
                if self
                    .button(ui, import.shrink(2.), 129, "folder", Look::Outline)
                    .clicked()
                {
                    result = Some(DialogAction::Youtube);
                }
                if self
                    .button(ui, remove.shrink(2.), 134, "", Look::Outline)
                    .clicked()
                {
                    result = Some(DialogAction::RemoveYoutube);
                }
            });
        });
        result
    }

    fn dev(&self, ui: &mut Ui, a: &mut Appearance) {
        self.section(ui, 9006, |ui| {
            self.toggle(ui, 32, &mut a.fastforward_on_desync);
            self.toggle(ui, 33, &mut a.slow_on_desync);
        });
        let mut values = a.dev_values("sans-serif");
        let mut edits = serde_json::Map::new();
        self.section(ui, 78, |ui| {
            for (id, key) in [(93, "bar_alpha"), (94, "panel_alpha"), (95, "osd_alpha")] {
                let mut value = values[key].as_u64().unwrap_or(90) as u16;
                self.step(ui, id, &mut value, 0..=100, 5, " %");
                if values[key] != value {
                    edits.insert(key.into(), value.into());
                }
            }
            let mut drag = values["panel_drag"].take().as_bool().unwrap_or(true);
            let before = drag;
            self.toggle(ui, 112, &mut drag);
            if drag != before {
                edits.insert("panel_drag".into(), drag.into());
            }
        });
        if !edits.is_empty() {
            a.edit_dev("sans-serif", &edits.into());
        }
    }

    fn about(&self, ui: &mut Ui, a: &mut Appearance) -> bool {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(CHANNEL.display_name())
                    .size(24.0)
                    .strong(),
            );
            ui.add_space(16.0);
            ui.label(format!("{}  ·  GPL-3.0+", VERSION.trim()));
        });
        ui.add_space(12.0);
        ui.label(self.lang.tr(75).as_ref());
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new("https://github.com/yrmuq/yucha").color(self.p.accent),
            )
            .selectable(true)
            .wrap(),
        );
        ui.add_space(14.0);
        self.section(ui, 9007, |ui| {
            for (id, name) in [(78, "egui"), (150, "libmpv"), (151, "Syncplay")] {
                self.row(ui, id, 100.0, |ui| {
                    ui.label(name);
                });
            }
            self.toggle(ui, 77, &mut a.dev_tab);
        });
        ui.add_space(16.);
        let (r, _) = ui.allocate_exact_size(vec2(236., 38.), Sense::hover());
        self.button(ui, r, 62, "rotate-ccw", Look::Outline)
            .clicked()
    }
}

#[cfg(test)]
mod tests;
