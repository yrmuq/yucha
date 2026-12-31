// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Room, playback and live appearance preferences. Cancel drops the entire preview.

mod bounce;
pub(crate) use bounce::Bounce;
mod color;
mod components;
mod controls;
mod menus;
mod pages;
pub(crate) mod rooms;
mod tabbar;
pub(crate) use menus::{cache_families, dropdown};
pub(crate) use tabbar::{pills, pills_with_font};

use crate::{CHANNEL, VERSION, motion, palette::Palette};
#[cfg(test)]
use controls::toggle;
pub(crate) use controls::{Look, View};
use egui::{
    Color32, Context, FontId, Frame, Modal, Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2,
    vec2,
};
use yucha_core::{
    config::{Appearance, Settings, YOUTUBE_QUALITIES},
    i18n::Catalog,
};

pub enum DialogAction {
    Save(Box<Settings>),
    PickImage,
    Logs,
    Reset,
    ResetDev,
    DevTab(bool),
    Update,
    Youtube,
    Room(rooms::Choice),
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
    closing: Option<Closing>,
    picker: Option<color::Picker>,
    slide: Option<pages::Slide>,
    tab: Tab,
    save_failed: bool,
    logo_clicks: u8,
    logo_at: Option<std::time::Instant>,
}

struct Closing {
    draft: Settings,
    palette: Palette,
    language: Catalog,
}

impl Dialog {
    pub fn open(&mut self, original: &Settings, theme_tab: bool) {
        self.save_failed = false;
        self.picker = None;
        self.slide = None;
        self.logo_clicks = 0;
        self.logo_at = None;
        self.draft = Some(original.clone());
        self.tab = if theme_tab { Tab::Theme } else { Tab::General };
    }

    pub fn retry(&mut self, draft: Settings, failed: bool) {
        self.slide = None;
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

    pub fn rooms_saved(&mut self, saved: &Settings) {
        if let Some(draft) = &mut self.draft {
            let appearance = std::mem::take(&mut draft.appearance);
            *draft = saved.clone();
            draft.appearance = appearance;
        }
    }

    pub fn draft(&self) -> Option<&Settings> {
        self.draft.as_ref()
    }

    pub fn visible(&self) -> bool {
        self.draft.is_some() || self.closing.is_some()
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
        session: &crate::room::Session,
        editing: bool,
    ) -> Option<DialogAction> {
        let open = self.draft.is_some();
        let id = egui::Id::unique("settings");
        let bounce = Bounce::new(ctx, id, open);
        if open || bounce.finished() {
            self.closing = None;
        }
        // Cancelling a preview restores the player's palette immediately. Keep
        // the dialog's own last colors and language until the transition ends.
        let (draft, palette, lang) = match &mut self.draft {
            Some(draft) => (draft, palette, lang),
            None => {
                let old = self.closing.as_mut()?;
                (&mut old.draft, &old.palette, &old.language)
            }
        };
        let view = View { p: palette, lang };
        let editing = editing || self.picker.is_some();
        let mut action = None;
        let mut save = false;
        let size = (ctx.content_rect().size() - Vec2::splat(22.0))
            .min(Vec2::splat(724.0))
            .max(vec2(256.0, 208.0));
        let margin = (ctx.content_rect().size() - size) / 2.;
        let frame = Frame::new()
            .fill(palette.surface)
            .corner_radius(16)
            .stroke(Stroke::new(1.0, palette.border))
            .shadow(if margin.x < 40. && margin.y < 40. {
                egui::epaint::Shadow::NONE
            } else {
                egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 45,
                    spread: 0,
                    color: Color32::from_black_alpha(85),
                }
            });
        let area = Modal::default_area(id)
            // Keep the room editor and YouTube dialogs above settings even after rapid reopening.
            .order(egui::Order::Middle)
            .default_size(size + Vec2::splat(2.));
        let modal = Modal::new(id)
            .area(area)
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(142));
        let close = bounce.show(ctx, modal, |ui| {
            if editing {
                let opacity = ui.opacity();
                ui.disable();
                ui.set_opacity(opacity);
            }
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let (bounds, _) = ui.allocate_exact_size(size, Sense::hover());
            let compact = size.x < 530.0 || size.y < 500.0;
            let pad = if compact { 12.0 } else { 23.0 };
            let head_h = if compact { 58.0 } else { 74.0 };
            let foot_h = if compact { 52.0 } else { 74.0 };
            let inside = bounds.shrink2(vec2(pad, 0.0));
            let head = inside.with_max_y(inside.top() + head_h);
            let foot = inside.with_min_y(inside.bottom() - foot_h);
            for y in [head.bottom(), foot.top()] {
                ui.painter()
                    .hline(bounds.x_range(), y, Stroke::new(1.0, palette.border));
            }
            let close =
                Rect::from_center_size(head.right_center() - vec2(15.0, 0.0), Vec2::splat(30.0));
            if view.button(ui, close, 140, "x", Look::Icon).clicked() {
                ui.close();
            }
            let tabs = head.with_max_x(close.left() - if compact { 8.0 } else { 12.0 });
            let previous = self.tab;
            view.tabs(ui, tabs, &mut self.tab, draft.appearance.dev_tab);
            let body = inside
                .with_min_y(head.bottom() + if compact { 4.0 } else { 10.0 })
                .with_max_y(foot.top());
            let pages = pages::Slide::frame(
                &mut self.slide,
                previous,
                self.tab,
                ctx.input(|i| i.time),
                ctx.global_style().animation_time * 2.,
            );
            if self.slide.is_some() {
                ctx.request_repaint();
            }
            for page in pages {
                let (rect, clip) = page.bounds(body);
                if !clip.is_positive() {
                    continue;
                }
                let mut pane = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(page.tab));
                if self.slide.is_some() {
                    // Do not activate controls that are still moving under the pointer.
                    pane.disable();
                    pane.set_opacity(ui.opacity());
                }
                pane.set_clip_rect(clip);
                pane.visuals_mut().override_text_color = Some(palette.text);
                view.style_controls(&mut pane);
                pane.style_mut().override_font_id = Some(FontId::proportional(14.0));
                ScrollArea::vertical()
                    .id_salt(page.tab)
                    .auto_shrink(false)
                    .show(&mut pane, |ui| {
                        ui.add_space(6.0);
                        if self.save_failed {
                            view.note(ui, &format!("{} (YUCHA-9105)", lang.tr(9105)));
                        }
                        let a = &mut draft.appearance;
                        match page.tab {
                            Tab::Room => {
                                if let Some(choice) = view.rooms(ui, draft, session) {
                                    action = Some(DialogAction::Room(choice));
                                }
                                if let Some(selected) = view.connections(ui) {
                                    action = Some(selected);
                                }
                            }
                            Tab::General => view.general(ui, a),
                            Tab::Theme => {
                                if view.theme(ui, a, error, &mut self.picker) {
                                    action = Some(DialogAction::PickImage);
                                }
                            }
                            Tab::About => {
                                let (check, logo_clicked) = view.about(ui, a);
                                if check {
                                    action = Some(DialogAction::Update);
                                }
                                if logo_clicked {
                                    let now = std::time::Instant::now();
                                    if self.logo_at.is_some_and(|at| {
                                        now.saturating_duration_since(at).as_secs() > 2
                                    }) {
                                        self.logo_clicks = 0;
                                    }
                                    self.logo_at = Some(now);
                                    self.logo_clicks += 1;
                                    if self.logo_clicks >= 5 {
                                        self.logo_clicks = 0;
                                        a.dev_tab = !a.dev_tab;
                                        self.tab = if a.dev_tab { Tab::Dev } else { Tab::About };
                                        action = Some(DialogAction::DevTab(a.dev_tab));
                                    }
                                }
                            }
                            Tab::Dev => {
                                if view.dev(ui, a) {
                                    action = Some(DialogAction::Logs);
                                }
                            }
                        }
                        ui.add_space(16.0);
                    });
            }
            let button = |inset: f32, width| {
                Rect::from_center_size(
                    foot.right_center() - vec2(inset + width / 2.0, 0.0),
                    vec2(width, 38.0),
                )
            };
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
        color::show(ctx, &view, &mut self.picker, &mut draft.appearance);
        if !open || editing || self.picker.is_some() {
            return None;
        }
        if close || save {
            let committed = self.draft.take()?;
            if motion::enabled(ctx) {
                self.closing = Some(Closing {
                    draft: committed.clone(),
                    palette: *palette,
                    language: lang.clone(),
                });
                ctx.request_repaint();
            }
            return if save {
                Some(DialogAction::Save(Box::new(committed)))
            } else {
                None
            };
        }
        action
    }
}

impl View<'_> {
    fn theme(
        &self,
        ui: &mut Ui,
        a: &mut Appearance,
        error: Option<&str>,
        picker: &mut Option<color::Picker>,
    ) -> bool {
        let mut pick = false;
        self.section(ui, 9000, |ui| {
            self.segments(
                ui,
                22,
                &mut a.theme,
                &[
                    ("auto", 143),
                    ("dark", 23),
                    ("light", 24),
                    ("rose-black", 9502),
                    ("rose-white", 9503),
                ],
            );
            self.toggle(ui, 9001, &mut a.material_you);
            if a.material_you {
                pick = self.source(ui, &mut a.material_image, error);
                if let Some(message) = error.filter(|_| !a.material_image.is_empty()) {
                    self.note(ui, message);
                }
                self.row(ui, 9002, 150.0, |ui| self.swatches(ui));
            } else {
                self.row(ui, 26, 78.0, |ui| {
                    color::swatch(ui, picker, color::Target::Accent, self.p.accent);
                    color::swatch(ui, picker, color::Target::Secondary, self.p.secondary);
                });
            }
            self.toggle(ui, 9201, &mut a.animations);
            self.step(ui, 9003, &mut a.chat_font_size, 14..=20, 1, "");
            self.step(ui, 29, &mut a.ui_font_size, 10..=16, 1, "");
        });
        self.section(ui, 55, |ui| {
            self.row(ui, 9004, 264.0, |ui| {
                let color = Color32::from_hex(&a.sub_color).unwrap_or(Color32::WHITE);
                color::swatch(ui, picker, color::Target::Subtitles, color);
                menus::subtitle_font(ui, self.p, &mut a.sub_font);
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
                let active = languages
                    .iter()
                    .position(|(k, _)| *k == a.language)
                    .unwrap_or(0);
                let names = languages.each_ref().map(|(_, label)| label.as_ref());
                if let Some(i) = dropdown(
                    ui,
                    self.p,
                    ui.make_persistent_id("language"),
                    active,
                    &names,
                ) {
                    a.language = languages[i].0.to_owned();
                }
            });
            self.row(ui, 144, 172.0, |ui| {
                let mut heights = YOUTUBE_QUALITIES;
                heights.reverse();
                let active = heights
                    .iter()
                    .position(|&h| h == a.youtube_quality)
                    .unwrap_or(0);
                let names = heights.map(|h| format!("{h}p"));
                if let Some(i) = dropdown(
                    ui,
                    self.p,
                    ui.make_persistent_id("yt-quality"),
                    active,
                    &names.each_ref().map(String::as_str),
                ) {
                    a.youtube_quality = heights[i];
                }
            });
            self.segments(ui, 115, &mut a.main_panel, &[("left", 117), ("right", 116)]);
            self.segments(
                ui,
                35,
                &mut a.volume_overlay,
                &[("horizontal", 36), ("vertical", 37)],
            );
            self.step(ui, 34, &mut a.volume_max, 100..=200, 5, " %");
            self.toggle(ui, 31, &mut a.autoplay_next);
        });
    }

    fn connections(&self, ui: &mut Ui) -> Option<DialogAction> {
        let mut result = None;
        self.section(ui, 9202, |ui| {
            self.row(ui, 124, 156., |ui| {
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
                if self
                    .button(ui, r, 9203, "settings", Look::Outline)
                    .clicked()
                {
                    result = Some(DialogAction::Youtube);
                }
            });
        });
        result
    }

    fn dev(&self, ui: &mut Ui, a: &mut Appearance) -> bool {
        let mut export = false;
        self.section(ui, 9510, |ui| {
            self.toggle(ui, 196, &mut a.debug_mode);
            if a.debug_mode {
                Frame::new().inner_margin(12.).show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(self.lang.tr(9512))
                            .size(13.)
                            .color(self.p.muted),
                    );
                    ui.add_space(8.);
                    let (_, r) = ui.allocate_space(vec2(176., 34.));
                    export = self.button(ui, r, 9511, "", Look::Outline).clicked();
                });
            }
        });
        self.section(ui, 9006, |ui| {
            self.toggle(ui, 32, &mut a.fastforward_on_desync);
            self.toggle(ui, 33, &mut a.slow_on_desync);
        });
        let mut values = a.dev_values();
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
            a.edit_dev(&edits.into());
        }
        export
    }

    fn about(&self, ui: &mut Ui, a: &mut Appearance) -> (bool, bool) {
        let mut logo_clicked = false;
        ui.add_space(6.);
        Frame::new()
            .fill(self.p.raised)
            .stroke(Stroke::new(1., self.p.border))
            .corner_radius(14)
            .inner_margin(16.)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let compact = ui.available_width() < 340.;
                ui.horizontal(|ui| {
                    let side = if compact { 50. } else { 78. };
                    if let Some(texture) = ui
                        .ctx()
                        .data(|d| d.get_temp::<egui::TextureId>(egui::Id::unique("about-logo")))
                    {
                        let hit = ui.add(
                            egui::Image::new((texture, Vec2::splat(side))).sense(Sense::click()),
                        );
                        logo_clicked = hit.clicked();
                        ui.add_space(14.);
                    }
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(CHANNEL.display_name())
                                .font(crate::sidebar::bold(24.)),
                        );
                        ui.add_space(3.);
                        ui.colored_label(self.p.muted, format!("v{} (GPL-3.0+)", VERSION.trim()));
                        ui.add_space(6.);
                        ui.hyperlink_to(
                            self.lang.tr(66).as_ref(),
                            "https://github.com/yrmuq/yucha",
                        );
                    });
                });
            });
        let mut check = false;
        self.section(ui, 9509, |ui| {
            self.toggle(ui, 67, &mut a.check_updates);
            ui.add_space(8.);
            ui.horizontal(|ui| {
                ui.add_space(12.);
                let (r, _) = ui.allocate_exact_size(
                    vec2(ui.available_width().min(236.) - 12., 38.),
                    Sense::hover(),
                );
                check = self
                    .button(ui, r, 62, "rotate-ccw", Look::Outline)
                    .clicked();
            });
            ui.add_space(12.);
        });
        self.section(ui, 9007, |ui| {
            components::show(self, ui);
        });
        (check, logo_clicked)
    }
}

#[cfg(test)]
mod tests;
