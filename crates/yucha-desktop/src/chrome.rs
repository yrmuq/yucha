// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    App, DEV,
    bar::{self, Control},
    icons,
    palette::Palette,
};
use egui::{
    Align2, Color32 as C, Context, CursorIcon, FontId, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, ViewportCommand as Window, pos2, vec2,
};
use std::time::{Duration, Instant};
use yucha_core::player::Action;

pub fn visuals(ctx: &Context, c: Palette) {
    ctx.set_theme(if c.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let mut v = if c.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = c.bg;
    v.window_fill = c.surface;
    v.faint_bg_color = c.surface;
    v.extreme_bg_color = c.raised;
    v.override_text_color = Some(c.text);
    v.selection.bg_fill = c.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.5, c.accent);
    v.hyperlink_color = c.secondary;
    v.widgets.inactive.bg_fill = c.raised;
    v.widgets.inactive.weak_bg_fill = c.raised;
    v.widgets.hovered.bg_fill = c.accent;
    v.widgets.active.bg_fill = c.accent;
    ctx.set_visuals(v);
}

pub fn fullscreen(ctx: &Context) {
    ctx.send_viewport_cmd(Window::Fullscreen(
        !ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)),
    ));
}
fn maximize(ctx: &Context) {
    if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
        fullscreen(ctx)
    } else {
        ctx.send_viewport_cmd(Window::Maximized(
            !ctx.input(|i| i.viewport().maximized.unwrap_or(false)),
        ))
    }
}

pub fn card(ui: &Ui, r: Rect, c: Palette, radius: u8) {
    ui.painter().rect(
        r,
        radius,
        c.surface.gamma_multiply(0.95),
        Stroke::new(1., c.border),
        StrokeKind::Inside,
    );
}

pub fn tool(ui: &Ui, c: Palette, at: Pos2, icon: &str, label: &str) -> Response {
    let r = Rect::from_center_size(at, vec2(34., 34.));
    let out = ui
        .interact(r, ui.scope_id().with((icon, label)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let primary = icon == "x" || icon == "send";
    if out.hovered() || icon == "x" {
        ui.painter().rect_filled(
            r,
            9,
            if primary {
                c.accent.gamma_multiply(0.17)
            } else {
                c.raised
            },
        );
    }
    icons::paint(
        ui.painter(),
        icon,
        at,
        19.,
        if primary || out.hovered() {
            c.accent
        } else {
            c.text
        },
    );
    out.on_hover_text(label)
}

pub fn text(ui: &Ui, r: Rect, value: &str, size: f32, color: C) {
    let mut job = egui::text::LayoutJob::simple_singleline(
        value.to_owned(),
        FontId::proportional(size),
        color,
    );
    job.wrap.max_width = r.width().max(1.);
    job.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(job);
    let start = pos2(r.left(), r.center().y - galley.size().y * 0.5);
    ui.painter()
        .with_clip_rect(r.intersect(ui.clip_rect()))
        .galley(start, galley, color);
}

fn resize_edges(ui: &Ui, r: Rect) {
    use egui::ResizeDirection as D;
    let ctx = ui.ctx();
    if ctx.input(|i| {
        i.viewport().fullscreen.unwrap_or(false) || i.viewport().maximized.unwrap_or(false)
    }) {
        return;
    }
    let Some(at) = ctx.pointer_hover_pos() else {
        return;
    };
    let x = if at.x < r.left() + 6. {
        -1
    } else if at.x > r.right() - 6. {
        1
    } else {
        0
    };
    let y = if at.y < r.top() + 6. {
        -1
    } else if at.y > r.bottom() - 6. {
        1
    } else {
        0
    };
    let (edge, cursor) = match (x, y) {
        (-1, -1) => (D::NorthWest, CursorIcon::ResizeNwSe),
        (1, -1) => (D::NorthEast, CursorIcon::ResizeNeSw),
        (-1, 1) => (D::SouthWest, CursorIcon::ResizeNeSw),
        (1, 1) => (D::SouthEast, CursorIcon::ResizeNwSe),
        (0, -1) => (D::North, CursorIcon::ResizeVertical),
        (0, 1) => (D::South, CursorIcon::ResizeVertical),
        (-1, 0) => (D::West, CursorIcon::ResizeHorizontal),
        (1, 0) => (D::East, CursorIcon::ResizeHorizontal),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(Window::BeginResize(edge));
    }
}

impl App {
    pub fn window(&mut self, ui: &mut Ui, c: Palette) {
        let ctx = ui.ctx().clone();
        let r = ui.max_rect();
        let activity = ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_down());
        if activity {
            self.last_move = Instant::now();
        }
        let visible = !self.player.loaded
            || self.player.paused
            || self.panel
            || self.quick
            || self.pip
            || self.popup != Control::None
            || self.dialog.draft().is_some()
            || self.last_move.elapsed() < Duration::from_secs(3);
        ui.painter().rect_filled(
            r,
            0,
            if self.player.loaded && !self.pip {
                C::BLACK
            } else {
                c.bg
            },
        );
        let screen = ui.interact(r, ui.scope_id().with("video"), Sense::click());
        if screen.double_clicked() {
            fullscreen(&ctx);
        } else if screen.clicked() {
            self.popup = Control::None;
            self.quick = false;
        }
        if self.pip {
            self.picture_in_picture(ui, c);
        } else if let Some(texture) = self.player.frame() {
            ui.painter().image(
                texture.id(),
                r,
                Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                C::WHITE,
            );
        } else {
            self.welcome(ui, c);
        }
        let mut free = r.shrink2(vec2(if r.width() < 870. { 12. } else { 26. }, 10.));
        free.min.y += if visible { 72. } else { 10. };
        free.max.y -= if visible { 80. } else { 10. };
        if visible {
            self.header(ui, c);
            if self.panel {
                self.sidebar(ui, c, &mut free);
            }
        } else {
            ctx.set_cursor_icon(CursorIcon::None);
        }
        self.overlays(ui, free, c);
        if visible {
            self.controls(ui, c);
            if self.quick {
                self.quick_message(ui, c);
            }
        }
        if self.dialog.draft().is_none() {
            resize_edges(ui, r);
        }
    }

    fn header(&mut self, ui: &mut Ui, c: Palette) {
        let ctx = ui.ctx();
        let r = ui.max_rect();
        let y = r.top() + 44.;
        let tools = Rect::from_center_size(pos2(r.right() - 89., y), vec2(130., 44.));
        let header = Rect::from_min_max(r.min + vec2(8., 8.), pos2(tools.left() - 12., y + 24.));
        let handle = ui.interact(header, ui.scope_id().with("title"), Sense::click_and_drag());
        if handle.drag_started() {
            ctx.send_viewport_cmd(Window::StartDrag);
        }
        if handle.double_clicked() {
            maximize(ctx);
        }
        card(ui, tools, c, 15);
        for (i, (icon, id)) in [("minus", 9119), ("maximize", 9120), ("x", 9121)]
            .into_iter()
            .enumerate()
        {
            if tool(
                ui,
                c,
                pos2(tools.left() + 24. + 41. * i as f32, y),
                icon,
                &self.lang.tr(id),
            )
            .clicked()
            {
                match i {
                    0 => ctx.send_viewport_cmd(Window::Minimized(true)),
                    1 => maximize(ctx),
                    _ => ctx.send_viewport_cmd(Window::Close),
                }
            }
        }
        let x = r.left() + 25.;
        let edge = tools.left() - 10.;
        let video = self.player.loaded && !self.pip;
        let fg = if video { C::WHITE } else { c.text };
        let logo = Rect::from_center_size(pos2(x + 18., y), vec2(38., 38.));
        ui.painter().image(
            self.logo.id(),
            logo,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            C::WHITE,
        );
        let title = self.queue.current().map_or("", |entry| entry.name.as_str());
        let brand = Rect::from_min_max(pos2(x + 41., y - 17.), pos2(x + 149., y + 17.));
        let name = Rect::from_min_max(pos2(x + 164., y - 17.), pos2(edge - 118., y + 17.));
        if video {
            for area in [brand, name] {
                text(
                    ui,
                    area.translate(vec2(1., 1.)),
                    if area == brand {
                        DEV.display_name()
                    } else {
                        title
                    },
                    19.,
                    C::from_black_alpha(180),
                );
            }
        }
        text(ui, brand, DEV.display_name(), 19., fg);
        if !title.is_empty() {
            ui.painter().vline(
                x + 146.,
                y - 12.0..=y + 12.,
                Stroke::new(1., fg.gamma_multiply(0.5)),
            );
            text(ui, name, title, 19., fg);
        }
        if !video || handle.hovered() || ctx.pointer_hover_pos().is_some_and(|p| p.y < 78.) {
            let count = if self.player.loaded { 3. } else { 2. };
            card(
                ui,
                Rect::from_min_max(pos2(edge - count * 38. - 6., y - 22.), pos2(edge, y + 22.)),
                c,
                14,
            );
            if tool(ui, c, pos2(edge - 22., y), "settings", &self.lang.tr(15)).clicked() {
                self.dialog.open(self.store.data(), false);
            }
            if tool(ui, c, pos2(edge - 60., y), "folder", &self.lang.tr(118)).clicked() {
                self.choose(ctx, false);
            }
            if self.player.loaded
                && tool(ui, c, pos2(edge - 98., y), "pip", &self.lang.tr(159)).clicked()
            {
                self.pip = !self.pip;
            }
        }
    }

    fn welcome(&mut self, ui: &Ui, c: Palette) {
        let r = ui.max_rect();
        let x = if self.panel {
            let side = if self.store.data().appearance.main_panel == "left" {
                1.
            } else {
                -1.
            };
            side * self.panel_width.min(r.width() * 0.48) * 0.5
        } else {
            0.
        };
        let center = r.center() + vec2(x, 0.);
        let image = Rect::from_center_size(center - vec2(0., 46.), vec2(104., 104.));
        ui.painter().image(
            self.logo.id(),
            image,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            C::WHITE,
        );
        let open = Rect::from_center_size(center + vec2(0., 38.), vec2(206., 45.));
        let b = ui
            .interact(open, ui.scope_id().with("open"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(open, 14, if b.hovered() { c.secondary } else { c.accent });
        icons::paint(
            ui.painter(),
            "folder",
            open.left_center() + vec2(28., 0.),
            21.,
            c.on_accent,
        );
        ui.painter().text(
            open.center() + vec2(14., 0.),
            Align2::CENTER_CENTER,
            self.lang.tr(9100),
            FontId::proportional(17.),
            c.on_accent,
        );
        ui.painter().text(
            open.center() + vec2(0., 47.),
            Align2::CENTER_CENTER,
            self.lang
                .tr(if self.player.available() { 9101 } else { 9106 }),
            FontId::proportional(14.),
            c.muted,
        );
        if b.clicked() {
            self.choose(ui.ctx(), false);
        }
    }

    fn picture_in_picture(&mut self, ui: &mut Ui, c: Palette) {
        let center = ui.max_rect().center();
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            self.lang.tr(160),
            FontId::proportional(18.),
            c.text,
        );
        if ui
            .put(
                Rect::from_center_size(center + vec2(0., 45.), vec2(200., 35.)),
                egui::Button::new(self.lang.tr(158).as_ref()),
            )
            .clicked()
        {
            self.pip = false;
            return;
        }
        let mut back = false;
        ui.ctx().show_viewport_immediate(
            egui::ViewportId::from_hash_of("pip"),
            egui::ViewportBuilder::default()
                .with_title(DEV.display_name())
                .with_inner_size([520., 325.])
                .with_min_inner_size([280., 170.])
                .with_always_on_top()
                .with_decorations(false),
            |ui, _| {
                let r = ui.max_rect();
                ui.painter().rect_filled(r, 0, C::BLACK);
                if let Some(texture) = self.player.frame() {
                    let size = texture.resolution_vec2();
                    let k = (r.width() / size.x).min(r.height() / size.y);
                    ui.painter().image(
                        texture.id(),
                        Rect::from_center_size(r.center(), size * k),
                        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                        C::WHITE,
                    );
                }
                let drag = ui.interact(r, ui.scope_id().with("pip-drag"), Sense::click_and_drag());
                if drag.drag_started() {
                    ui.ctx().send_viewport_cmd(Window::StartDrag);
                }
                let close = r.right_top() + vec2(-28., 28.);
                card(ui, Rect::from_center_size(close, vec2(38., 38.)), c, 11);
                back = tool(ui, c, close, "x", &self.lang.tr(158)).clicked()
                    || drag.double_clicked()
                    || ui
                        .ctx()
                        .input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::P));
                if ui.ctx().input(|i| i.key_pressed(egui::Key::Space)) {
                    self.local(Action::TogglePause, ui.ctx());
                }
                resize_edges(ui, r);
            },
        );
        if back {
            self.pip = false;
            self.last_move = Instant::now();
        }
    }

    fn controls(&mut self, ui: &mut Ui, c: Palette) {
        let r = ui.max_rect();
        let rect = Rect::from_center_size(
            r.center_bottom() - vec2(0., 40.),
            vec2(576f32.min(r.width() - 18.), bar::HEIGHT),
        );
        let mut strip = ui.new_child(UiBuilder::new().id_salt("controls").max_rect(rect));
        let mut media = bar::Media {
            youtube: false,
            audio_count: 0,
            subtitle_count: 0,
        };
        for track in &self.player.tracks {
            if track.subtitle {
                media.subtitle_count += 1;
            } else {
                media.audio_count += 1;
            }
        }
        let state = bar::State {
            colors: c,
            media,
            position: self.player.position as u32,
            duration: self.player.duration as u32,
            paused: self.player.paused,
            muted: self.player.muted || self.player.volume == 0.,
            room: self.panel,
            quality: self.store.data().appearance.youtube_quality.into(),
            popup: self.popup,
        };
        let response = bar::show(&mut strip, &state);
        match response.action {
            Control::Play => {
                self.popup = Control::None;
                self.local(Action::TogglePause, ui.ctx());
            }
            Control::Room => {
                self.panel = !self.panel;
                self.popup = Control::None;
            }
            Control::Seek => {
                self.popup = Control::None;
                if response.complete
                    && let Some(v) = response.seek_to
                {
                    self.local(Action::SeekAbsolute(v.into()), ui.ctx());
                }
            }
            Control::None => {}
            action => {
                self.popup = if self.popup == action {
                    Control::None
                } else {
                    action
                }
            }
        }
        if self.popup != Control::None
            && let Some(anchor) = response.popup_position
        {
            self.menu(ui.ctx(), anchor, c);
        }
    }

    fn menu(&mut self, ctx: &Context, anchor: Pos2, c: Palette) {
        egui::Area::new(egui::Id::unique("popup"))
            .movable(false)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(anchor - vec2(0., 18.))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(c.surface)
                    .stroke(Stroke::new(1., c.border))
                    .corner_radius(14)
                    .inner_margin(14)
                    .show(ui, |ui| {
                        if self.popup == Control::Volume {
                            let mut volume = self.player.volume;
                            let a = &self.store.data().appearance;
                            let mut slider =
                                egui::Slider::new(&mut volume, 0.0..=f64::from(a.volume_ceiling()))
                                    .integer()
                                    .suffix(" %");
                            if a.volume_overlay == "vertical" {
                                slider = slider.vertical();
                            }
                            if ui.add(slider).changed() {
                                self.volume(volume);
                            }
                            if ui
                                .selectable_label(self.player.muted, self.lang.tr(9133).as_ref())
                                .clicked()
                            {
                                self.apply(Action::ToggleMute);
                            }
                        } else if self.popup == Control::Tracks {
                            ui.set_width(244.);
                            let mut selected = None;
                            egui::ScrollArea::vertical()
                                .max_height(ctx.content_rect().height() * 0.5)
                                .show(ui, |ui| {
                                    for sub in [false, true] {
                                        let tracks =
                                            self.player.tracks.iter().filter(|t| t.subtitle == sub);
                                        if tracks.clone().next().is_none() {
                                            continue;
                                        }
                                        ui.label(
                                            egui::RichText::new(self.lang.tr(if sub {
                                                12
                                            } else {
                                                13
                                            }))
                                            .color(c.secondary),
                                        );
                                        if sub
                                            && ui
                                                .selectable_label(
                                                    !tracks.clone().any(|t| t.selected),
                                                    self.lang.tr(122).as_ref(),
                                                )
                                                .clicked()
                                        {
                                            selected = Some((sub, None));
                                        }
                                        for track in tracks {
                                            let label = if track.title.is_empty() {
                                                self.lang.trf(14, &[&track.id.to_string()])
                                            } else {
                                                track.title.clone()
                                            };
                                            if ui.selectable_label(track.selected, label).clicked()
                                            {
                                                selected = Some((sub, Some(track.id)));
                                            }
                                        }
                                    }
                                });
                            if let Some((sub, id)) = selected {
                                if let Err(e) = self.player.select(sub, id) {
                                    self.player_error(e);
                                }
                                self.popup = Control::None;
                            }
                        }
                    });
            });
    }
}
