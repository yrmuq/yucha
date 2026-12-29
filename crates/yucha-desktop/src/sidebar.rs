// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    App,
    chrome::{text, tool},
    icons, motion,
    overlay::{person, ready_color},
    palette::Palette,
};
use egui::{
    Align2, CursorIcon, FontId, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2,
    vec2,
};
use syncplay_client::Command;

pub const MIN_WIDTH: f32 = 240.;
const BOLD: &str = "Yucha semibold";

pub fn install_fonts(ctx: &egui::Context) {
    use fontique::{Attributes, Collection, FontWeight, GenericFamily, QueryFamily, SourceCache};
    let mut fonts = egui::FontDefinitions::default();
    let mut family = fonts.families[&egui::FontFamily::Proportional].clone();
    let mut system = Collection::default();
    crate::settings::cache_families(&mut system);
    let mut cache = SourceCache::default();
    let mut query = system.query(&mut cache);
    query.set_families([
        QueryFamily::Generic(GenericFamily::SansSerif),
        QueryFamily::Named("Noto Sans"),
        QueryFamily::Named("DejaVu Sans"),
        QueryFamily::Named("Liberation Sans"),
    ]);
    query.set_attributes(Attributes {
        weight: FontWeight::SEMI_BOLD,
        ..Default::default()
    });
    if let Some(face) = query.first_available_font() {
        let mut data = egui::FontData::from_blob(face.blob.into_raw_parts().0, face.index);
        // Fedora also ships variable fonts, which need an explicit weight.
        data.tweak.coords.push(b"wght", 630.);
        fonts.font_data.insert(BOLD.into(), data.into());
        family.insert(0, BOLD.into());
    }
    fonts
        .families
        .insert(egui::FontFamily::Name(BOLD.into()), family);
    // Keep glyph origins on pixels without forcing thin stems to integer widths.
    for name in fonts.families.values().filter_map(|family| family.first()) {
        if let Some(data) = fonts.font_data.get_mut(name) {
            let tweak = &mut std::sync::Arc::make_mut(data).tweak;
            tweak.hinting = Some(false);
            tweak.subpixel_binning = Some(false);
        }
    }
    ctx.set_fonts(fonts);
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(BOLD.into()))
}

fn title(ui: &Ui, r: Rect, label: &str, c: Palette, size: f32) {
    crate::chrome::line_label(ui, r, label, bold(size), c.text, false);
}

fn section(ui: &Ui, r: Rect, c: Palette) {
    ui.painter().rect(
        r,
        12,
        c.raised,
        Stroke::new(1., c.border),
        StrokeKind::Inside,
    );
}

fn chat_history(
    ui: &mut Ui,
    history: Rect,
    c: Palette,
    font: f32,
    session: &crate::room::Session,
    empty: &str,
) {
    section(ui, history, c);
    let inside = history.shrink2(vec2(12., (history.height() * 0.12).min(10.)));
    let mut log = ui.new_child(UiBuilder::new().max_rect(inside).id_salt("log"));
    log.set_clip_rect(inside.intersect(ui.clip_rect()));
    ScrollArea::vertical()
        .min_scrolled_height(0.)
        .stick_to_bottom(true)
        .show(&mut log, |ui| {
            if session.chat.is_empty() {
                ui.label(egui::RichText::new(empty).size(font).color(c.muted));
            }
            ui.spacing_mut().item_spacing.y = 2.;
            for (i, msg) in session.chat.iter().enumerate() {
                if i > 0 {
                    ui.add_space(8.);
                }
                if !msg.name.is_empty() {
                    let name = egui::RichText::new(&msg.name)
                        .font(bold(font))
                        .color(person(c, &msg.name, &session.name));
                    ui.add(egui::Label::new(name).wrap());
                }
                let color = if msg.icon.is_empty() { c.text } else { c.muted };
                let message = egui::RichText::new(&msg.text).size(font).color(color);
                ui.add(egui::Label::new(message).wrap());
            }
        });
}

impl App {
    pub fn sidebar(
        &mut self,
        ui: &mut Ui,
        c: Palette,
        free: &mut Rect,
        t: f32,
        welcome: Option<Rect>,
    ) {
        let a = &self
            .dialog
            .draft()
            .unwrap_or_else(|| self.store.data())
            .appearance;
        let left = a.main_panel == "left";
        let limit = welcome.map_or_else(
            || (free.width() * 0.49).clamp(266., 900.),
            |center| (center.left() - free.left()).clamp(MIN_WIDTH, 900.),
        );
        let minimum = 266f32.min(limit);
        let w = if self.dialog.draft().is_some() {
            f32::from(a.panel_width)
        } else {
            self.panel_width
        }
        .clamp(minimum, limit);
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
        ui.interact(grip, ui.scope_id().with("resize-bg"), Sense::click());
        let drag = ui
            .interact(grip, ui.scope_id().with("resize"), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeHorizontal);
        ui.painter().rect(
            r,
            21,
            c.sidebar.gamma_multiply(self.motion.panel_alpha),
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
            .clamp(minimum, limit);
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
        let inner = r.shrink2(vec2(18., if h < 300. { 10. } else { 18. }));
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
        let label = Rect::from_min_max(pos2(x, y), pos2(end - 40., y + 48.));
        let width = ui
            .painter()
            .layout_no_wrap(room.clone(), FontId::proportional(font + 5.), c.text)
            .size()
            .x;
        let title_rect = Rect::from_min_size(label.min, vec2(width.ceil().min(label.width()), 24.));
        text(ui, title_rect, &room, font + 5., c.text);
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
            crate::overlay::connection_color(
                self.session.connected,
                self.session.connecting,
                c.dark,
            ),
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
        if action.clicked()
            && action
                .interact_pointer_pos()
                .is_some_and(|p| title_rect.contains(p))
        {
            self.dialog.room(self.store.data());
        }
        let cursor = if action.dragged() {
            CursorIcon::Grabbing
        } else if ui
            .ctx()
            .pointer_hover_pos()
            .is_some_and(|p| title_rect.contains(p))
        {
            CursorIcon::PointingHand
        } else if draggable {
            CursorIcon::Grab
        } else {
            CursorIcon::Default
        };
        if self.motion.panel_pos.is_some() {
            action.context_menu(|ui| {
                ui.set_width(234.);
                if crate::chrome::menu_entry(ui, &c, &self.lang.tr(114), false).clicked() {
                    self.motion.panel_pos = None;
                    ui.close();
                }
            });
        }
        let action = action.on_hover_cursor(cursor);
        if cursor == CursorIcon::PointingHand {
            action.on_hover_text(crate::chrome::hint_text(&self.lang.tr(16)));
        }
        let linked = self.session.connected || self.session.connecting;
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
        // Reserve space for the headings, editor and at least one complete chat message.
        let list_limit = (inner.height() * 0.22)
            .min((inner.height() - 300.) * 0.5)
            .max(48.);
        let mut top = y + 52.;
        if compact {
            let users = self.lang.tr(1);
            let playlist = self.lang.tr(2);
            let chat = self.lang.tr(3);
            let items = [
                (playlist.as_ref(), "folder"),
                (users.as_ref(), "users"),
                (chat.as_ref(), "chat"),
            ];
            let row = Rect::from_min_size(pos2(x, top), vec2(inner.width(), 36.));
            if let Some(selected) = crate::settings::pills(
                ui,
                row,
                &c,
                ui.scope_id().with("compact"),
                self.motion.compact_tab,
                &items,
            ) {
                self.motion.compact_tab = selected;
            }
            top += 44.;
        }
        if !compact || self.motion.compact_tab == 1 {
            if !compact {
                title(
                    ui,
                    Rect::from_min_size(pos2(x, top), vec2(inner.width(), 32.)),
                    &self.lang.tr(1),
                    c,
                    font + 2.,
                );
                top += 34.;
            }
            let h = if compact {
                inner.bottom() - top
            } else {
                (self.session.users.len().max(1) as f32 * 42. + 6.).min(list_limit)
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
            title(ui, bar, &self.lang.tr(2), c, font + 2.);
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
                (self.queue.entries().len().max(1) as f32 * 36. + 8.).min(list_limit)
            };
            let list = Rect::from_min_size(pos2(x, top), vec2(inner.width(), height.max(20.)));
            self.playlist(ui, list, c, font);
            if compact {
                return;
            }
            top += height + 11.;
        }
        let input = Rect::from_min_size(pos2(x, inner.bottom() - 44.), vec2(inner.width(), 44.));
        if input.top() > top + if compact { 32. } else { 65. } {
            if !compact {
                title(
                    ui,
                    Rect::from_min_size(pos2(x, top), vec2(inner.width(), 26.)),
                    &self.lang.tr(3),
                    c,
                    font + 2.,
                );
                top += 33.;
            }
            let history = Rect::from_min_max(pos2(x, top), pos2(end, input.top() - 8.));
            chat_history(
                ui,
                history,
                c,
                font,
                &self.session,
                self.lang.tr(9116).as_ref(),
            );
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
        section(ui, r, c);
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
        let mut command = None;
        ScrollArea::vertical()
            .min_scrolled_height(0.)
            .show(&mut list, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                for u in &self.session.users {
                    let me = u.username == self.session.name;
                    let nudge = !me && self.session.nudge && u.features["yuchaNudge"] == true;
                    // Inert rows still consume the click so it cannot dismiss the sidebar.
                    let (r, b) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 42.), Sense::click());
                    if b.clicked() {
                        if me {
                            command = Some(Command::ToggleReady);
                        } else if nudge {
                            command = Some(Command::Nudge(u.username.clone()));
                        }
                    }
                    if me || nudge {
                        let b = b.on_hover_cursor(CursorIcon::PointingHand);
                        if nudge {
                            b.on_hover_text(crate::chrome::hint_text(&self.lang.tr(9500)));
                        }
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
                    text(ui, name, &u.username, font, c.text);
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
                    ui.painter().circle_filled(
                        r.right_center() - vec2(16., 0.),
                        4.5,
                        ready_color(ready, c.dark),
                    );
                }
            });
        if let Some(command) = command {
            self.session.send(command, &self.lang);
        }
    }

    fn playlist(&mut self, ui: &mut Ui, r: Rect, c: Palette, font: f32) {
        section(ui, r, c);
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
        ScrollArea::vertical().min_scrolled_height(0.).show_rows(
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
                        if selected { c.accent_text() } else { c.text },
                    );
                    let x = ui
                        .interact(
                            remove,
                            ui.scope_id().with(("remove", index)),
                            Sense::click(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(crate::chrome::hint_text(&self.lang.tr(9128)));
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
                    crate::chrome::hint(item, &entry.name);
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
        let mut area = ui.new_child(
            UiBuilder::new()
                .id_salt("quick")
                .max_rect(r)
                .sense(Sense::click()),
        );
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
                .min_size(text.size())
                .align(Align2::LEFT_CENTER)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        palette::ThemeWatcher,
        room::{Message, Session},
    };
    use egui::{Context, Shape};

    #[test]
    fn repeated_letters_keep_consistent_stem_and_curve_weight() {
        let ctx = Context::default();
        install_fonts(&ctx);
        let palette = ThemeWatcher::new().update(&ctx, &Default::default());
        crate::chrome::visuals(&ctx, palette);
        for scale in [1., 1.7, 2.] {
            ctx.set_pixels_per_point(scale);
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.fonts_mut(|fonts| {
                    for (text, size, height) in [
                        ("НННН", 14., 0.25),
                        ("HHHH", 14., 0.25),
                        ("рррр", 13., 0.375),
                    ] {
                        let line = fonts.layout_no_wrap(
                            text.into(),
                            FontId::proportional(size),
                            egui::Color32::WHITE,
                        );
                        let glyphs = &line.rows[0].glyphs;
                        let bounds = glyphs[0].uv_rect;
                        assert!(glyphs.iter().all(|g| g.uv_rect.min == bounds.min));

                        // Compare total ink across each stroke, including partially covered pixels.
                        let image = fonts.image();
                        let y = bounds.min[1]
                            + (f32::from(bounds.max[1] - bounds.min[1]) * height) as u16;
                        let mid = u16::midpoint(bounds.min[0], bounds.max[0]);
                        let ink = |range: std::ops::Range<u16>| {
                            range
                                .map(|x| u32::from(image[(x as usize, y as usize)].a()))
                                .sum::<u32>()
                        };
                        let left = ink(bounds.min[0]..mid);
                        let right = ink(mid..bounds.max[0]);
                        // Allow up to one eighth of a pixel for the font's curved outline.
                        assert!(
                            left > 0 && left.abs_diff(right) <= 32,
                            "{text} at {scale}: {left} vs {right}"
                        );
                    }
                });
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn small_history_keeps_the_last_sender_and_message_visible() {
        let ctx = Context::default();
        install_fonts(&ctx);
        let mut session = Session::default();
        for (name, text) in [
            ("A", "A long sentence that wraps. ".repeat(6)),
            ("Лена", "Готово!".to_owned()),
        ] {
            session.chat.push_back(Message {
                name: name.into(),
                text,
                icon: "",
                at: std::time::Instant::now(),
            });
        }
        let palette = ThemeWatcher::new().update(&ctx, &Default::default());
        let history = Rect::from_min_size(pos2(0., 0.), vec2(256., 60.));
        let render = || {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                chat_history(ui, history, palette, 15., &session, "")
            });
            output.textures_delta.clear();
            output.shapes
        };
        let _ = render();
        let _ = render();
        let shapes = render();
        for (word, family) in [
            ("Лена", bold(15.).family),
            ("Готово!", egui::FontFamily::Proportional),
        ] {
            let (clip, label) = shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == word => Some((s.clip_rect, t)),
                    _ => None,
                })
                .expect("chat line missing");
            assert_eq!(label.galley.job.sections[0].format.font_id.family, family);
            let line = Rect::from_min_size(label.pos, label.galley.size());
            assert!(
                clip.expand(1.).contains_rect(line),
                "{line:?} outside {clip:?}"
            );
        }
    }
}
