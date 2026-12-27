// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    App, CHANNEL,
    bar::{self, Control},
    icons, motion,
    palette::Palette,
};
use egui::{
    Align2, Color32 as C, Context, CursorIcon, FontId, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, ViewportCommand as Window, pos2, vec2,
};
use std::time::{Duration, Instant};
use yucha_core::player::{Action, clock};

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
    let hot = motion::hot(&out);
    let alpha = if icon == "x" {
        0.17 + 0.12 * hot
    } else {
        0.14 * hot
    };
    ui.painter()
        .rect_filled(r, 9, c.accent.gamma_multiply(alpha));
    icons::paint(
        ui.painter(),
        icon,
        at,
        19.,
        if primary {
            c.accent
        } else {
            c.text.lerp_to_gamma(c.accent, hot)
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

fn pip_window_menu() {
    // KGlobalAccel operates on the active window. The PiP viewport must have focus first.
    let _ = std::thread::Builder::new()
        .name("pip-menu".into())
        .spawn(|| {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    if let Ok(bus) = zbus::Connection::session().await {
                        let _ = bus
                            .call_method(
                                Some("org.kde.kglobalaccel"),
                                "/component/kwin",
                                Some("org.kde.kglobalaccel.Component"),
                                "invokeShortcut",
                                &("Window Operations Menu",),
                            )
                            .await;
                    }
                })
                .await;
            });
        });
}

fn wheel(ctx: &Context) -> f64 {
    ctx.input(|i| {
        i.events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } if !modifiers.command && !modifiers.ctrl => {
                    let scale = match unit {
                        egui::MouseWheelUnit::Point => 1. / 40.,
                        egui::MouseWheelUnit::Line => 1.,
                        egui::MouseWheelUnit::Page => 3.,
                    };
                    Some(f64::from(delta.y) * scale * 5.)
                }
                _ => None,
            })
            .sum()
    })
}

fn pointer_moved(ctx: &Context) -> bool {
    ctx.input(|i| {
        i.pointer.delta() != egui::Vec2::ZERO
            || i.pointer.any_down()
            || i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::MouseWheel { .. } | egui::Event::PointerMoved(_)
                )
            })
    })
}

impl App {
    fn scroll_volume(&mut self, ui: &Ui) {
        let delta = wheel(ui.ctx());
        if delta != 0. && self.player.loaded {
            self.volume(self.player.volume + delta);
            self.motion.flash = Some(Instant::now());
        }
    }

    fn volume_notice(&mut self, ui: &Ui, c: Palette) {
        let recent = self
            .motion
            .flash
            .is_some_and(|t| t.elapsed() < Duration::from_millis(850));
        let opacity = motion::ease(ui.ctx(), ui.scope_id().with("volume-notice"), recent, 0.12);
        if opacity <= 0. {
            return;
        }
        if let Some(t) = self.motion.flash
            && recent
        {
            ui.ctx()
                .request_repaint_after(Duration::from_millis(850).saturating_sub(t.elapsed()));
        }
        let center = ui.max_rect().center();
        let card_rect = Rect::from_center_size(center, vec2(178., 42.));
        let mut p = ui.painter().clone();
        p.multiply_opacity(opacity);
        p.rect_filled(card_rect, 12, c.surface.gamma_multiply(0.95));
        let display = if self.player.muted {
            0.
        } else {
            self.player.volume
        };
        p.text(
            center - vec2(55., 0.),
            Align2::CENTER_CENTER,
            format!("{display:.0} %"),
            FontId::proportional(14.),
            c.text,
        );
        let x = center.x - 23.;
        let level = (display / f64::from(self.store.data().appearance.volume_ceiling()))
            .clamp(0., 1.) as f32;
        p.hline(x..=x + 93., center.y, Stroke::new(4., c.border));
        p.hline(x..=x + 93. * level, center.y, Stroke::new(4., c.accent));
    }

    pub fn window(&mut self, ui: &mut Ui, c: Palette) {
        let ctx = ui.ctx().clone();
        let r = ui.max_rect();
        let a = &self
            .dialog
            .draft()
            .unwrap_or_else(|| self.store.data())
            .appearance;
        self.motion.sync(&ctx, a);
        let modal = self.modal_open();
        if pointer_moved(&ctx) {
            self.last_move = Instant::now();
        }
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
        if !modal {
            if screen.double_clicked() {
                fullscreen(&ctx);
            } else if screen.clicked() {
                self.popup = Control::None;
                self.quick = false;
                let edge = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
                    && screen
                        .interact_pointer_pos()
                        .is_some_and(|at| at.x < r.left() + 12. || at.x >= r.right() - 12.);
                self.panel = edge && !self.panel;
            } else if screen.secondary_clicked() && self.player.loaded {
                self.popup = Control::None;
                self.local(Action::TogglePause, &ctx);
            }
            if screen.hovered() {
                self.scroll_volume(ui);
            }
        } else {
            self.popup = Control::None;
        }
        let hover_controls = ctx
            .pointer_hover_pos()
            .is_some_and(|at| at.y > r.bottom() - 73. || at.y < r.top() + 70.);
        let hold = !self.player.loaded
            || self.player.paused
            || self.panel
            || self.quick
            || self.pip
            || self.popup != Control::None
            || modal
            || hover_controls
            || self.video_busy();
        let idle = Duration::from_secs(3);
        let visible = hold || self.last_move.elapsed() < idle;
        if !hold && visible {
            ctx.request_repaint_after(idle.saturating_sub(self.last_move.elapsed()));
        }
        let bars = motion::ease(&ctx, ui.scope_id().with("chrome"), visible, 0.19);
        let side = motion::ease(&ctx, ui.scope_id().with("sidebar-open"), self.panel, 0.19);
        if !self.pip {
            self.motion.pip_active = None;
            self.motion.pip_menu = None;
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
            self.welcome(ui, c, side);
        }
        let mut free = r.shrink2(vec2(if r.width() < 870. { 12. } else { 26. }, 10.));
        free.min.y += 10. + 62. * bars.max(side);
        free.max.y -= 10. + 70. * bars.max(side);
        if bars > 0. {
            let header_rect = r.translate(vec2(0., (bars - 1.) * 10.));
            let mut header = ui.new_child(UiBuilder::new().id_salt("header").max_rect(header_rect));
            if !visible || modal {
                header.disable();
            }
            header.set_opacity(bars);
            self.header(&mut header, c);
        } else if !visible {
            ctx.set_cursor_icon(CursorIcon::None);
        }
        if side > 0. {
            self.sidebar(ui, c, &mut free, side);
        }
        self.overlays(ui, free, c);
        if bars > 0. {
            let mut buttons = ui.new_child(
                UiBuilder::new()
                    .id_salt("bottom")
                    .max_rect(r.translate(vec2(0., (1. - bars) * 13.))),
            );
            if !visible || modal {
                buttons.disable();
            }
            buttons.set_opacity(bars);
            self.controls(&mut buttons, c);
            if self.quick {
                self.quick_message(ui, c);
            }
        }
        if self.video_busy() {
            let rect = Rect::from_center_size(r.center() + vec2(0., 80.), vec2(250., 38.));
            card(ui, rect, c, 12);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                self.lang.tr(9204),
                FontId::proportional(15.),
                c.text,
            );
        }
        if !self.pip {
            self.volume_notice(ui, c);
        }
        if !modal {
            resize_edges(ui, r);
        }
    }

    fn header(&mut self, ui: &mut Ui, c: Palette) {
        let ctx = &ui.ctx().clone();
        let r = ui.max_rect();
        let y = r.top() + 44.;
        let tools = Rect::from_center_size(pos2(r.right() - 89., y), vec2(130., 44.));
        let header = Rect::from_min_max(r.min + vec2(8., 8.), pos2(tools.left() - 12., y + 24.));
        let handle = ui.interact(header, ui.scope_id().with("title"), Sense::click_and_drag());
        if handle.drag_started() && !ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
            ctx.send_viewport_cmd(Window::StartDrag);
        }
        if handle.double_clicked() {
            maximize(ctx);
        }
        ui.interact(tools, ui.scope_id().with("window-actions"), Sense::click());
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
        let name = Rect::from_min_max(pos2(x + 164., y - 17.), pos2(edge - 201., y + 17.));
        if video {
            for area in [brand, name] {
                text(
                    ui,
                    area.translate(vec2(1., 1.)),
                    if area == brand {
                        CHANNEL.display_name()
                    } else {
                        title
                    },
                    19.,
                    C::from_black_alpha(180),
                );
            }
        }
        text(ui, brand, CHANNEL.display_name(), 19., fg);
        if !title.is_empty() {
            ui.painter().vline(
                x + 146.,
                y - 12.0..=y + 12.,
                Stroke::new(1., fg.gamma_multiply(0.5)),
            );
            text(ui, name, title, 19., fg);
        }
        let reveal =
            !video || handle.hovered() || ctx.pointer_hover_pos().is_some_and(|p| p.y < 78.);
        let slide = motion::ease(ctx, ui.scope_id().with("extra-tools"), reveal, 0.125);
        if slide > 0. {
            let mut tools_ui = ui.new_child(UiBuilder::new().id_salt("extra-tools"));
            if !reveal {
                tools_ui.disable();
            }
            tools_ui.set_opacity(ui.opacity() * slide);
            let ui = &tools_ui;
            let count = if self.player.loaded { 5. } else { 3. };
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
            if tool(ui, c, pos2(edge - 98., y), "link", &self.lang.tr(119)).clicked() {
                self.add_link();
            }
            if self.player.loaded
                && tool(ui, c, pos2(edge - 136., y), "pip", &self.lang.tr(159)).clicked()
            {
                self.pip = !self.pip;
            }
            if self.player.loaded {
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                let (glyph, id) = if full {
                    ("restore", 9206)
                } else {
                    ("fullscreen", 9205)
                };
                if tool(ui, c, pos2(edge - 174., y), glyph, &self.lang.tr(id)).clicked() {
                    fullscreen(ctx);
                }
            }
        }
    }

    fn welcome(&mut self, ui: &Ui, c: Palette, side_open: f32) {
        let r = ui.max_rect();
        let x = if side_open > 0. {
            let side = if self.store.data().appearance.main_panel == "left" {
                1.
            } else {
                -1.
            };
            side_open * side * self.panel_width.min(r.width() * 0.48) * 0.5
        } else {
            0.
        };
        let center = r.center() + vec2(x, 0.);
        let image = Rect::from_center_size(center - vec2(0., 74.), vec2(104., 104.));
        ui.painter().image(
            self.logo.id(),
            image,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            C::WHITE,
        );
        let open = Rect::from_center_size(center + vec2(0., 10.), vec2(206., 45.));
        let b = ui
            .interact(open, ui.scope_id().with("open"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().rect_filled(
            open,
            14,
            c.accent.lerp_to_gamma(c.secondary, motion::hot(&b)),
        );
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
        let link = open.translate(vec2(0., 51.));
        let add = ui
            .interact(link, ui.scope_id().with("add-link"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().rect_filled(
            link,
            14,
            c.raised.lerp_to_gamma(c.border, motion::hot(&add)),
        );
        icons::paint(
            ui.painter(),
            "link",
            link.left_center() + vec2(24., 0.),
            19.,
            c.text,
        );
        ui.painter().text(
            link.center() + vec2(15., 0.),
            Align2::CENTER_CENTER,
            self.lang.tr(119),
            FontId::proportional(14.),
            c.text,
        );
        if add.clicked() {
            self.add_link();
        }
        if !self.video_busy() {
            ui.painter().text(
                open.center() + vec2(0., 95.),
                Align2::CENTER_CENTER,
                self.lang
                    .tr(if self.player.available() { 9101 } else { 9106 }),
                FontId::proportional(14.),
                c.muted,
            );
        }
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
                .with_title(CHANNEL.display_name())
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
                let ctx = ui.ctx().clone();
                if drag.secondary_clicked() {
                    ctx.send_viewport_cmd(Window::Focus);
                    self.motion.pip_menu = Some(Instant::now());
                }
                if let Some(at) = self.motion.pip_menu {
                    if ctx.input(|i| i.focused) {
                        self.motion.pip_menu = None;
                        pip_window_menu();
                    } else if at.elapsed() < Duration::from_millis(450) {
                        ctx.request_repaint_after(Duration::from_millis(24));
                    } else {
                        self.motion.pip_menu = None;
                    }
                }
                if drag.hovered() {
                    self.scroll_volume(ui);
                }
                let last = self.motion.pip_active.get_or_insert_with(Instant::now);
                if pointer_moved(&ctx) {
                    *last = Instant::now();
                }
                let visible = last.elapsed() < Duration::from_secs(3) || self.player.paused;
                if visible && !self.player.paused {
                    ctx.request_repaint_after(
                        Duration::from_secs(3).saturating_sub(last.elapsed()),
                    );
                }
                let fade = motion::ease(&ctx, ui.scope_id().with("pip-controls"), visible, 0.16);
                if fade > 0. {
                    let mut controls =
                        ui.new_child(UiBuilder::new().id_salt("pip-tools").max_rect(r));
                    if !visible {
                        controls.disable();
                    }
                    controls.set_opacity(fade);
                    back = self.pip_controls(&mut controls, c);
                } else {
                    ctx.set_cursor_icon(CursorIcon::None);
                }
                back |= drag.double_clicked()
                    || ctx.input(|i| {
                        i.viewport().close_requested()
                            || i.key_pressed(egui::Key::P)
                            || i.key_pressed(egui::Key::Escape)
                    });
                if !ctx.text_edit_focused() {
                    for (key, action) in [
                        (egui::Key::Space, Action::TogglePause),
                        (egui::Key::ArrowLeft, Action::SeekRelative(-5.)),
                        (egui::Key::ArrowRight, Action::SeekRelative(5.)),
                        (egui::Key::ArrowUp, Action::VolumeStep(10)),
                        (egui::Key::ArrowDown, Action::VolumeStep(-10)),
                        (egui::Key::M, Action::ToggleMute),
                    ] {
                        if ctx.input(|i| i.key_pressed(key)) {
                            self.local(action, &ctx);
                        }
                    }
                }
                self.volume_notice(ui, c);
                resize_edges(ui, r);
            },
        );
        if back {
            self.pip = false;
            self.last_move = Instant::now();
        }
    }

    fn pip_controls(&mut self, ui: &mut Ui, c: Palette) -> bool {
        let r = ui.max_rect();
        let close = r.right_top() + vec2(-28., 28.);
        card(ui, Rect::from_center_size(close, vec2(38., 38.)), c, 11);
        let mut back = tool(ui, c, close, "x", &self.lang.tr(140)).clicked();
        let rect = Rect::from_center_size(
            r.center_bottom() - vec2(0., 47.),
            vec2((r.width() - 24.).min(392.), 72.),
        );
        ui.interact(rect, ui.scope_id().with("pip-controls-bg"), Sense::click());
        card(ui, rect, c, 14);
        let y = rect.top() + 24.;
        let start = rect.center().x - 84.;
        for (index, (icon, id)) in [
            ("back", 162),
            if self.player.paused {
                ("play", 102)
            } else {
                ("pause", 9131)
            },
            ("forward", 163),
            ("pip", 158),
        ]
        .into_iter()
        .enumerate()
        {
            let at = pos2(start + index as f32 * 56., y);
            if index == 1 {
                ui.painter()
                    .circle_filled(at, 17., c.accent.gamma_multiply(0.24));
            }
            if tool(ui, c, at, icon, &self.lang.tr(id)).clicked() {
                match index {
                    0 => self.local(Action::SeekRelative(-10.), ui.ctx()),
                    1 => self.local(Action::TogglePause, ui.ctx()),
                    2 => self.local(Action::SeekRelative(10.), ui.ctx()),
                    _ => back = true,
                }
            }
        }
        let line = rect.with_min_y(rect.bottom() - 28.).shrink2(vec2(12., 0.));
        let duration = self.player.duration.max(0.);
        let width = if duration >= 3600. { 56. } else { 42. };
        let track = line.shrink2(vec2(width + 7., 0.));
        let hit = ui
            .interact(
                track,
                ui.scope_id().with("pip-seek"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let mut pos = self.player.position.min(duration);
        if duration > 0.
            && (hit.dragged() || hit.clicked() || hit.drag_stopped())
            && let Some(pt) = hit.interact_pointer_pos()
        {
            pos = f64::from(((pt.x - track.left()) / track.width()).clamp(0., 1.)) * duration;
            if hit.clicked() || hit.drag_stopped() {
                self.local(Action::SeekAbsolute(pos), ui.ctx());
            }
        }
        let y = line.center().y - 2.;
        ui.painter().text(
            pos2(line.left(), y),
            Align2::LEFT_CENTER,
            clock(pos),
            FontId::proportional(12.),
            c.text,
        );
        ui.painter().text(
            pos2(line.right(), y),
            Align2::RIGHT_CENTER,
            clock(duration),
            FontId::proportional(12.),
            c.text,
        );
        let x = track.left() + track.width() * (pos / duration.max(1.)) as f32;
        ui.painter()
            .hline(track.x_range(), y, Stroke::new(4., c.border));
        ui.painter()
            .hline(track.left()..=x, y, Stroke::new(4., c.accent));
        ui.painter()
            .circle_filled(pos2(x, y), 4.5 + motion::hot(&hit) * 1.5, c.accent);
        back
    }

    fn controls(&mut self, ui: &mut Ui, c: Palette) {
        let r = ui.max_rect();
        let rect = Rect::from_center_size(
            r.center_bottom() - vec2(0., 40.),
            vec2(576f32.min(r.width() - 18.), bar::HEIGHT),
        );
        let mut strip = ui.new_child(UiBuilder::new().id_salt("controls").max_rect(rect));
        let mut media = bar::Media {
            youtube: self.is_youtube(),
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
            alpha: self.motion.bar_alpha,
            media,
            position: self.player.position as u32,
            duration: self.player.duration as u32,
            paused: self.player.paused,
            muted: self.player.muted || self.player.volume == 0.,
            room: self.panel,
            quality: self.quality().into(),
            popup: self.popup,
        };
        let response = bar::show(&mut strip, &state, self.player.buffered_ranges());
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
        if (self.popup == Control::Quality && !media.youtube)
            || (self.popup == Control::Tracks && !media.tracks())
        {
            self.popup = Control::None;
        }
        if self.popup != Control::None
            && let Some(anchor) = response.popup_position
        {
            self.motion.anchor = anchor;
            self.motion.menu = self.popup;
        }
        let t = motion::ease(
            ui.ctx(),
            ui.scope_id().with("options"),
            self.popup != Control::None,
            0.12,
        );
        if t > 0. {
            self.menu(ui.ctx(), self.motion.anchor, c, t);
        }
    }

    fn menu(&mut self, ctx: &Context, anchor: Pos2, c: Palette, t: f32) {
        let menu = self.motion.menu;
        let open = self.popup != Control::None;
        egui::Area::new(egui::Id::unique(("popup", menu as u8)))
            .movable(false)
            .interactable(open)
            .fade_in(false)
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(anchor - vec2(0., 9. + 9. * t))
            .show(ctx, |ui| {
                if !open {
                    ui.disable();
                }
                ui.set_opacity(t);
                egui::Frame::new()
                    .fill(c.surface)
                    .stroke(Stroke::new(1., c.border))
                    .corner_radius(14)
                    .inner_margin(14)
                    .show(ui, |ui| {
                        if menu == Control::Volume {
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
                        } else if menu == Control::Quality {
                            ui.set_width(180.);
                            ui.colored_label(c.secondary, self.lang.tr(120).as_ref());
                            let list = self.qualities();
                            if list.is_empty() {
                                ui.label(
                                    self.lang
                                        .tr(if self.video_busy() { 9204 } else { 121 })
                                        .as_ref(),
                                );
                            }
                            for quality in list {
                                let selected = quality == self.quality();
                                let label = match quality {
                                    2160 => "4K  ·  2160p".to_owned(),
                                    1440 => "2K  ·  1440p".to_owned(),
                                    n => format!("{n}p"),
                                };
                                if ui.selectable_label(selected, label).clicked() {
                                    if !selected {
                                        self.set_quality(quality);
                                    }
                                    self.popup = Control::None;
                                }
                            }
                        } else if menu == Control::Tracks {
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
