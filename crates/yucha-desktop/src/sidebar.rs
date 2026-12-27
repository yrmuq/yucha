// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    App,
    chrome::{text, tool},
    icons, motion,
    overlay::person,
    palette::Palette,
    room::Session,
};
use egui::{
    Align2, CursorIcon, FontId, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2,
    vec2,
};
use syncplay_client::Command;

fn title(ui: &Ui, at: egui::Pos2, label: &str, c: Palette, size: f32) {
    ui.painter().text(
        at,
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(size),
        c.text,
    );
}

impl App {
    pub fn sidebar(&mut self, ui: &mut Ui, c: Palette, free: &mut Rect, t: f32) {
        let a = &self
            .dialog
            .draft()
            .unwrap_or_else(|| self.store.data())
            .appearance;
        let left = a.main_panel == "left";
        let limit = (free.width() * 0.49).clamp(266., 900.);
        let w = if self.dialog.draft().is_some() {
            f32::from(a.panel_width)
        } else {
            self.panel_width
        }
        .clamp(266., limit);
        let h = free.height().clamp(152., 728.);
        let default_pos = pos2(
            if left { free.left() } else { free.right() - w },
            free.center().y - h * 0.5,
        );
        let max = pos2(
            (free.right() - w).max(free.left()),
            (free.bottom() - h).max(free.top()),
        );
        let origin = self
            .motion
            .panel_pos
            .unwrap_or(default_pos)
            .clamp(free.min, max);
        let resting = Rect::from_min_size(origin, vec2(w, h));
        let dock_left = resting.center().x < free.center().x;
        let r = resting.translate(vec2(if dock_left { -30. } else { 30. }, 0.) * (1. - t));
        if dock_left {
            free.min.x += (resting.right() + 18. - free.left()) * t;
        } else {
            free.max.x -= (free.right() - resting.left() + 18.) * t;
        }
        let mut panel = ui.new_child(
            UiBuilder::new()
                .id_salt("sidebar")
                .max_rect(r)
                .sense(Sense::click()),
        );
        let ui = &mut panel;
        if !self.panel || self.modal_open() {
            ui.disable();
        }
        ui.set_opacity(t);
        ui.set_clip_rect(r.expand(7.));
        let left = dock_left;
        let edge = if left { r.right() } else { r.left() };
        let grip = Rect::from_center_size(pos2(edge, r.center().y), vec2(12., r.height() - 24.));
        let drag = ui
            .interact(grip, ui.scope_id().with("resize"), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeHorizontal);
        ui.painter().rect(
            r,
            21,
            c.surface.gamma_multiply(self.motion.panel_alpha),
            Stroke::new(1., c.border),
            StrokeKind::Inside,
        );
        let hot = motion::hot(&drag);
        ui.painter().vline(
            edge,
            grip.y_range(),
            Stroke::new(2., c.accent.gamma_multiply(hot)),
        );
        if drag.dragged()
            && let Some(p) = drag.interact_pointer_pos()
        {
            self.panel_width = (if left {
                p.x - r.left()
            } else {
                r.right() - p.x
            })
            .clamp(266., limit);
            if !left && self.motion.panel_pos.is_some() {
                self.motion.panel_pos =
                    Some(pos2(resting.right() - self.panel_width, resting.top()));
            }
        }
        let font = a.ui_font_size as f32 + 2.;
        if drag.drag_stopped() {
            let mut data = self.store.data().clone();
            data.appearance.panel_width = self.panel_width.round() as u16;
            if self.store.save(&data).is_err() {
                self.session.warn(&self.lang, 9105);
            }
        }
        let inner = r.shrink(18.);
        let y = inner.top();
        let x = inner.left();
        let end = inner.right();
        let room = if self.session.connected {
            self.session.room.clone()
        } else if !self.store.data().connection.room.is_empty() {
            self.store.data().connection.room.clone()
        } else {
            self.lang.tr(16).into_owned()
        };
        let moved = self.motion.panel_pos.is_some();
        let tools = if moved { 112. } else { 75. };
        let label = Rect::from_min_max(pos2(x, y), pos2(end - tools, y + 48.));
        text(
            ui,
            Rect::from_min_size(label.min, vec2(label.width(), 24.)),
            &room,
            font + 5.,
            c.text,
        );
        let id = if self.session.connected {
            6
        } else if self.session.connecting {
            9
        } else if self.store.data().connection.configured() {
            7
        } else {
            5
        };
        ui.painter().circle_filled(
            pos2(x + 4., y + 37.),
            3.8,
            if self.session.connected {
                c.secondary
            } else {
                c.muted
            },
        );
        text(
            ui,
            Rect::from_min_max(pos2(x + 15., y + 26.), label.max),
            &self.lang.tr(id),
            font - 2.,
            c.muted,
        );
        let draggable = self.motion.panel_drag;
        let action = ui.interact(
            label,
            ui.scope_id().with("room"),
            if draggable {
                Sense::click_and_drag()
            } else {
                Sense::click()
            },
        );
        if draggable && action.dragged() {
            self.motion.panel_pos = Some(origin + action.drag_delta());
        }
        if action.clicked() {
            self.dialog.room(self.store.data());
        }
        let cursor = if action.dragged() {
            CursorIcon::Grabbing
        } else if draggable {
            CursorIcon::Grab
        } else {
            CursorIcon::PointingHand
        };
        action
            .on_hover_cursor(cursor)
            .on_hover_text(self.lang.tr(16));
        if moved && tool(ui, c, pos2(end - 94., y + 22.), "home", &self.lang.tr(114)).clicked() {
            self.motion.panel_pos = None;
        }
        let linked = self.session.connected || self.session.connecting;
        if tool(
            ui,
            c,
            pos2(end - 56., y + 22.),
            if linked { "minus" } else { "rotate-ccw" },
            &self.lang.tr(if linked { 9130 } else { 21 }),
        )
        .clicked()
        {
            if linked {
                self.session = Session::default();
                self.chat.clear();
            } else if self.store.data().connection.configured() {
                self.connect();
            } else {
                self.dialog.room(self.store.data());
            }
        }
        if tool(
            ui,
            c,
            pos2(end - 16., y + 22.),
            "settings",
            &self.lang.tr(15),
        )
        .clicked()
        {
            self.dialog.open(self.store.data(), false);
        }
        let compact = inner.height() < 420.;
        let mut top = y + 52.;
        if compact {
            let item_w = inner.width() / 3.;
            for (index, (icon, id)) in [("folder", 2), ("users", 1), ("chat", 3)]
                .into_iter()
                .enumerate()
            {
                let cell = Rect::from_min_size(
                    pos2(x + item_w * index as f32, top),
                    vec2(item_w - 3., 31.),
                );
                let hit = ui
                    .interact(cell, ui.scope_id().with(("compact", index)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(self.lang.tr(id));
                if hit.clicked() {
                    self.motion.compact_tab = index;
                }
                let active = self.motion.compact_tab == index;
                let alpha = motion::ease(ui.ctx(), hit.id.with("focus"), active, 0.12);
                ui.painter().rect_filled(
                    cell,
                    9,
                    c.accent
                        .gamma_multiply(0.14 * alpha + 0.07 * motion::hot(&hit)),
                );
                icons::paint(
                    ui.painter(),
                    icon,
                    cell.center(),
                    17.,
                    c.muted.lerp_to_gamma(c.accent, alpha),
                );
            }
            top += 39.;
        }
        if !compact || self.motion.compact_tab == 1 {
            if !compact {
                title(ui, pos2(x, top + 16.), &self.lang.tr(1), c, font + 2.);
                top += 34.;
            }
            let h = if compact {
                inner.bottom() - top
            } else {
                (self.session.users.len().max(1) as f32 * 42. + 6.)
                    .min((inner.height() * 0.22).max(44.))
            };
            self.people(
                ui,
                Rect::from_min_size(pos2(x, top), vec2(inner.width(), h.max(18.))),
                c,
                font,
            );
            if compact {
                return;
            }
            top += h + 9.;
        }
        if !compact || self.motion.compact_tab == 0 {
            let bar = Rect::from_min_size(pos2(x, top), vec2((inner.width() - 108.).max(40.), 34.));
            text(ui, bar, &self.lang.tr(2), font + 2., c.text);
            if tool(
                ui,
                c,
                pos2(end - 88., top + 17.),
                "plus",
                &self.lang.tr(118),
            )
            .clicked()
            {
                self.choose(ui.ctx(), false);
            }
            if tool(
                ui,
                c,
                pos2(end - 52., top + 17.),
                "link",
                &self.lang.tr(119),
            )
            .clicked()
            {
                self.add_link();
            }
            if tool(
                ui,
                c,
                pos2(end - 16., top + 17.),
                "share",
                &self.lang.tr(201),
            )
            .clicked()
            {
                self.share_video();
            }
            top += 36.;
            let height = if compact {
                inner.bottom() - top
            } else {
                (self.queue.entries().len().max(1) as f32 * 36. + 8.).min(inner.height() * 0.22)
            };
            let list = Rect::from_min_size(pos2(x, top), vec2(inner.width(), height.max(20.)));
            self.playlist(ui, list, c, font);
            if compact {
                return;
            }
            top += height + 11.;
        }
        let input = Rect::from_min_size(pos2(x, inner.bottom() - 44.), vec2(inner.width(), 44.));
        if input.top() > top + if compact { 12. } else { 35. } {
            if !compact {
                title(ui, pos2(x, top + 13.), &self.lang.tr(3), c, font + 2.);
                top += 33.;
            }
            let history = Rect::from_min_max(pos2(x, top), pos2(end, input.top() - 5.));
            let mut log = ui.new_child(UiBuilder::new().max_rect(history).id_salt("log"));
            log.set_clip_rect(history);
            ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(&mut log, |ui| {
                    if self.session.chat.is_empty() {
                        ui.colored_label(c.muted, self.lang.tr(9116).as_ref());
                    }
                    for msg in &self.session.chat {
                        ui.colored_label(person(c, &msg.name, &self.session.name), &msg.name);
                        ui.label(egui::RichText::new(&msg.text).size(font).color(c.text));
                        ui.add_space(6.);
                    }
                });
        }
        if self.session.connected {
            self.write_message(ui, input, c, false);
        } else if ui
            .put(
                input,
                egui::Button::new(self.lang.tr(if linked { 9 } else { 21 }).as_ref())
                    .corner_radius(10)
                    .fill(c.raised),
            )
            .clicked()
            && !linked
        {
            if self.store.data().connection.configured() {
                self.connect();
            } else {
                self.dialog.room(self.store.data());
            }
        }
    }

    fn people(&mut self, ui: &mut Ui, r: Rect, c: Palette, font: f32) {
        ui.painter().rect_filled(r, 12, c.raised);
        if self.session.users.is_empty() {
            text(
                ui,
                r.shrink2(vec2(12., 0.)),
                &self.lang.tr(if self.session.connecting { 9 } else { 7 }),
                font,
                c.muted,
            );
            return;
        }
        let mut list = ui.new_child(UiBuilder::new().id_salt("people").max_rect(r.shrink(3.)));
        list.set_clip_rect(r);
        let mut toggle = false;
        ScrollArea::vertical().show(&mut list, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            for u in &self.session.users {
                let me = u.username == self.session.name;
                let (r, b) = ui.allocate_exact_size(
                    vec2(ui.available_width(), 42.),
                    if me { Sense::click() } else { Sense::hover() },
                );
                if b.clicked() {
                    toggle = true
                }
                if me {
                    b.on_hover_cursor(CursorIcon::PointingHand);
                }
                let color = person(c, &u.username, &self.session.name);
                let center = r.left_center() + vec2(22., 0.);
                ui.painter()
                    .circle_filled(center, 14., color.gamma_multiply(0.18));
                ui.painter().text(
                    center,
                    Align2::CENTER_CENTER,
                    u.username.chars().next().unwrap_or(' '),
                    FontId::proportional(font - 2.),
                    color,
                );
                let mut name = r;
                name.min.x += 44.;
                name.max.x -= 108.;
                let display = if me {
                    format!("{} · {}", u.username, self.lang.tr(9129))
                } else {
                    u.username.clone()
                };
                text(ui, name, &display, font, c.text);
                let ready = u.ready == Some(true);
                let status = if u.file.is_none() {
                    self.lang.tr(9117).into_owned()
                } else if let Some(video) = u.file.as_ref().and_then(|f| f.youtube.as_ref()) {
                    format!("{}p", video.height)
                } else {
                    self.lang.tr(if ready { 87 } else { 88 }).into_owned()
                };
                ui.painter().text(
                    r.right_center() - vec2(35., 0.),
                    Align2::RIGHT_CENTER,
                    status,
                    FontId::proportional(font - 2.),
                    c.muted,
                );
                icons::paint(
                    ui.painter(),
                    if ready { "checks" } else { "minus" },
                    r.right_center() - vec2(16., 0.),
                    17.,
                    if ready { c.secondary } else { c.accent },
                );
            }
        });
        if toggle {
            self.session.send(Command::ToggleReady, &self.lang);
        }
    }

    fn playlist(&mut self, ui: &mut Ui, r: Rect, c: Palette, font: f32) {
        ui.painter().rect_filled(r, 12, c.raised);
        if self.queue.entries().is_empty() {
            text(
                ui,
                r.shrink2(vec2(12., 0.)),
                &self.lang.tr(9115),
                font,
                c.muted,
            );
            return;
        }
        let mut list = ui.new_child(UiBuilder::new().id_salt("queue").max_rect(r.shrink(4.)));
        list.set_clip_rect(r);
        let mut choice = None;
        let mut slot = None;
        let drop_point = ui
            .ctx()
            .pointer_interact_pos()
            .filter(|pos| r.contains(*pos));
        ScrollArea::vertical().show_rows(
            &mut list,
            32.,
            self.queue.entries().len(),
            |ui, range| {
                for index in range {
                    let entry = &self.queue.entries()[index];
                    let selected = self.queue.current() == Some(entry);
                    let (row, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 32.), Sense::hover());
                    let (body, remove) = row.split_left_right_at_x(row.right() - 30.);
                    let item = ui
                        .interact(
                            body,
                            ui.scope_id().with(("file", index)),
                            Sense::click_and_drag(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if item.drag_started() {
                        self.motion.drag_from = Some(index);
                    }
                    if item.dragged() {
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    }
                    let alpha = if selected {
                        0.15
                    } else {
                        motion::hot(&item) * 0.1
                    };
                    ui.painter()
                        .rect_filled(row, 8, c.accent.gamma_multiply(alpha));
                    if self.motion.drag_from.is_some()
                        && let Some(drop) = drop_point
                        && row.expand2(vec2(0., 2.)).contains(drop)
                    {
                        let after = drop.y > row.center().y;
                        slot = Some(index + usize::from(after));
                        ui.painter().hline(
                            row.x_range(),
                            if after { row.bottom() } else { row.top() },
                            Stroke::new(2., c.accent),
                        );
                    }
                    if selected {
                        icons::paint(
                            ui.painter(),
                            "wave",
                            body.left_center() + vec2(16., 0.),
                            17.,
                            c.accent,
                        );
                    } else {
                        ui.painter().text(
                            body.left_center() + vec2(16., 0.),
                            Align2::CENTER_CENTER,
                            format!("{:02}", index + 1),
                            FontId::proportional(13.),
                            c.muted,
                        );
                    }
                    text(
                        ui,
                        Rect::from_min_max(body.min + vec2(32., 0.), body.max),
                        &entry.name,
                        font,
                        if selected { c.accent } else { c.text },
                    );
                    let x = ui
                        .interact(
                            remove,
                            ui.scope_id().with(("remove", index)),
                            Sense::click(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(self.lang.tr(9128));
                    icons::paint(
                        ui.painter(),
                        "x",
                        remove.center(),
                        15.,
                        if x.hovered() { c.accent } else { c.muted },
                    );
                    if item.clicked() || item.secondary_clicked() || x.clicked() {
                        choice = Some((index, x.clicked() || item.secondary_clicked()));
                    }
                    item.on_hover_text(&entry.name);
                }
            },
        );
        if ui.input(|i| i.pointer.primary_released())
            && let Some(src) = self.motion.drag_from.take()
            && let Some(dest) = slot
        {
            self.queue.move_before(src, dest);
        }
        if let Some((i, remove)) = choice {
            let action = if remove {
                self.queue.remove(i)
            } else {
                self.queue.select(i)
            };
            if let Some(action) = action {
                self.apply(action);
            }
        }
    }

    pub fn quick_message(&mut self, ui: &mut Ui, c: Palette) {
        let at = ui.max_rect().center_bottom() - vec2(0., 106.);
        let r = Rect::from_center_size(at, vec2(576f32.min(ui.max_rect().width() - 28.), 45.));
        let mut area = ui.new_child(UiBuilder::new().id_salt("quick").max_rect(r));
        self.write_message(&mut area, r, c, true);
    }
    fn write_message(&mut self, ui: &mut Ui, r: Rect, c: Palette, quick: bool) {
        ui.painter().rect(
            r,
            11,
            c.raised,
            Stroke::new(1., if quick { c.accent } else { c.border }),
            StrokeKind::Inside,
        );
        let text = Rect::from_min_max(r.min + vec2(11., 6.), r.max - vec2(42., 6.));
        let response = ui.put(
            text,
            egui::TextEdit::singleline(&mut self.chat)
                .id_salt("chat")
                .char_limit(500)
                .hint_text(self.lang.tr(4).into_owned())
                .frame(egui::Frame::NONE),
        );
        let send = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if quick {
            response.request_focus();
        }
        if tool(
            ui,
            c,
            r.right_center() - vec2(21., 0.),
            "send",
            &self.lang.tr(9118),
        )
        .clicked()
            || send
        {
            if !self.chat.trim().is_empty() {
                self.session
                    .send(Command::Chat(self.chat.trim().to_owned()), &self.lang);
            }
            self.chat.clear();
            self.quick = false;
            if !quick {
                response.request_focus();
            } else {
                response.surrender_focus();
            }
        }
    }
}
