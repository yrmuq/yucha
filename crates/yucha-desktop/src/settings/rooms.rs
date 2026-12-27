// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{Look, View};
use crate::{icons, motion, palette::Palette, room::Session};
use egui::{
    Align2, Color32, Context, CursorIcon, FontId, Frame, Id, Modal, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use yucha_core::{
    config::{Connection, Settings, port_number},
    i18n::Catalog,
};

pub enum Choice {
    Edit(Option<usize>),
    Join(usize),
    Disconnect,
}

pub enum Action {
    Connect,
    Save,
    Delete,
    Cancel,
}

pub struct Editor {
    pub index: Option<usize>,
    pub fields: Connection,
    pub error: Option<u32>,
    pub switching: bool,
    port: String,
    removing: bool,
    focus: bool,
}

impl Editor {
    pub fn new(data: &Settings, index: Option<usize>) -> Self {
        let fields = if let Some(i) = index {
            data.rooms().nth(i).cloned().unwrap_or_default()
        } else if data.rooms().next().is_none() {
            data.connection.clone()
        } else {
            Connection::default()
        };
        Self {
            index,
            port: fields.port.to_string(),
            fields,
            error: None,
            switching: false,
            removing: false,
            focus: index.is_none(),
        }
    }

    pub fn validate(&mut self, data: &Settings) -> Result<(), u32> {
        let c = &mut self.fields;
        c.port = port_number(&self.port).ok_or(45u32)?;
        c.host = c.host.trim().to_owned();
        c.room = c.room.trim().to_owned();
        c.name = c.name.trim().to_owned();
        if !c.configured() {
            return Err(46);
        }
        if data.room_exists(self.index, c) {
            return Err(9410);
        }
        Ok(())
    }

    fn inputs(&mut self, ui: &mut Ui, view: &View<'_>) {
        let c = &mut self.fields;
        let mut changed = false;
        view.section(ui, 9405, |ui| {
            for (id, text) in [
                (17, &mut c.host),
                (18, &mut self.port),
                (16, &mut c.room),
                (19, &mut c.name),
                (20, &mut c.password),
            ] {
                view.row(ui, id, if id == 18 { 105. } else { 312. }, |ui| {
                    let edit = egui::TextEdit::singleline(text)
                        .password(id == 20)
                        .desired_width(ui.available_width() - 18.)
                        .margin(egui::Margin::symmetric(8, 7));
                    let response = ui.add(edit);
                    if id == 17 && std::mem::take(&mut self.focus) {
                        response.request_focus();
                    }
                    changed |= response.changed();
                });
            }
        });
        if changed {
            self.error = None;
        }
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        p: &Palette,
        lang: &Catalog,
        busy: bool,
        can_save: bool,
    ) -> Option<Action> {
        let view = View { p, lang };
        let id = Id::unique("room-editor");
        let mut result = None;
        let max = ctx.content_rect().size();
        let width = (max.x - 60.).clamp(240., 520.);
        let frame = Frame::new()
            .fill(p.surface)
            .inner_margin(20.)
            .corner_radius(16)
            .stroke(Stroke::new(1., p.border));
        let answer = Modal::new(id)
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(132))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.visuals_mut().extreme_bg_color = p.bg;
                ui.visuals_mut().override_text_color = Some(p.text);
                ui.style_mut().override_font_id = Some(FontId::proportional(14.));
                let (_, head) = ui.allocate_space(vec2(width, 34.));
                let title = if busy && self.switching {
                    9
                } else if self.removing {
                    9407
                } else if self.index.is_none() {
                    9401
                } else {
                    9404
                };
                ui.painter().text(
                    head.left_center(),
                    Align2::LEFT_CENTER,
                    lang.tr(title),
                    FontId::proportional(20.),
                    p.text,
                );
                let close =
                    Rect::from_center_size(head.right_center() - vec2(15., 0.), Vec2::splat(30.));
                if view.button(ui, close, 140, "x", Look::Icon).clicked() {
                    result = Some(Action::Cancel);
                }
                ui.add_space(12.);
                if busy && self.switching {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add_space(8.);
                        ui.add(egui::Label::new(&self.fields.room).truncate());
                    });
                    return;
                }
                let tight = width < 388.;
                let extra = if tight && can_save && !self.removing {
                    46.
                } else {
                    0.
                };
                ScrollArea::vertical()
                    .id_salt("fields")
                    .max_height((max.y - 191. - extra).max(100.))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if self.removing {
                            ui.label(lang.trf(9408, &[&self.fields.room]));
                        } else {
                            ui.add_enabled_ui(!busy, |ui| self.inputs(ui, &view));
                        }
                    });
                ui.add_space(12.);
                if busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add_space(8.);
                        ui.label(lang.tr(9).as_ref());
                    });
                } else if let Some(id) = self.error {
                    ui.colored_label(ui.visuals().error_fg_color, lang.tr(id).as_ref());
                }
                ui.add_space(8.);
                let (_, foot) = ui.allocate_space(vec2(width, 38. + extra));
                let right = foot.right();
                let button = |offset: f32, w: f32| {
                    Rect::from_center_size(
                        pos2(right - offset - w * 0.5, foot.bottom() - 19.),
                        vec2(w, 38.),
                    )
                };
                if !busy && self.index.is_some() && !self.removing {
                    let trash = Rect::from_center_size(
                        foot.left_bottom() + vec2(18., -19.),
                        Vec2::splat(36.),
                    );
                    if view.button(ui, trash, 9407, "trash", Look::Icon).clicked() {
                        self.removing = true;
                        self.error = None;
                    }
                }
                let primary = if self.removing { 9409 } else { 21 };
                let primary_w = if self.removing { 106. } else { 144. };
                if !busy
                    && (view
                        .button(ui, button(0., primary_w), primary, "", Look::Primary)
                        .clicked()
                        || (!self.removing && ctx.input(|i| i.key_pressed(egui::Key::Enter))))
                {
                    result = Some(if self.removing {
                        Action::Delete
                    } else {
                        Action::Connect
                    });
                }
                let cancel_at = if busy { 0. } else { primary_w + 8. };
                if view
                    .button(ui, button(cancel_at, 82.), 44, "", Look::Outline)
                    .clicked()
                {
                    if self.removing {
                        self.removing = false;
                    } else {
                        result = Some(Action::Cancel);
                    }
                }
                if can_save && !self.removing && !busy {
                    let save = if tight {
                        Rect::from_min_size(foot.min, vec2(width, 36.))
                    } else {
                        button(cancel_at + 90., 102.)
                    };
                    if view.button(ui, save, 9406, "", Look::Flat).clicked() {
                        result = Some(Action::Save);
                    }
                }
            });
        if answer.should_close() {
            Some(Action::Cancel)
        } else {
            result
        }
    }
}

impl View<'_> {
    pub(super) fn rooms(&self, ui: &mut Ui, data: &Settings, session: &Session) -> Option<Choice> {
        let mut result = None;
        let mut any = false;
        let p = self.p;
        for (i, c) in data.rooms().enumerate() {
            any = true;
            let selected = i == 0 && data.connection.configured();
            let live = selected && session.connected;
            let connecting = selected && session.connecting;
            let (title, name) = if live {
                (&session.room, &session.name)
            } else {
                (&c.room, &c.name)
            };
            let details = format!("{}  ·  {}:{}", name, c.host, c.port);
            ui.push_id(i, |ui| {
                let (_, r) = ui.allocate_space(vec2(ui.available_width(), 86.));
                let narrow = r.width() < 412.;
                let control = if live || connecting { 9130 } else { 21 };
                let button_w = if narrow { 36. } else { 148. };
                let edit =
                    Rect::from_center_size(r.right_center() - vec2(31., 0.), Vec2::splat(34.));
                let join = Rect::from_center_size(
                    edit.left_center() - vec2(8. + button_w * 0.5, 0.),
                    vec2(button_w, 36.),
                );
                let body = r.with_max_x(join.left() - 3.);
                let hit = ui
                    .interact(body, ui.scope_id().with("profile"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                let glow = motion::hot(&hit);
                let tint = if live || connecting { 0.105 } else { 0. };
                let paint = ui.painter();
                paint.rect_filled(r, 14, p.raised.lerp_to_gamma(p.accent, tint + glow * 0.055));
                paint.rect_stroke(
                    r,
                    14,
                    Stroke::new(
                        1.,
                        if live || hit.has_focus() {
                            p.accent.gamma_multiply(0.65)
                        } else {
                            p.border
                        },
                    ),
                    StrokeKind::Inside,
                );
                let mut left = r.left() + 16.;
                if r.width() > 340. {
                    let badge = pos2(left + 21., r.center().y);
                    paint.circle_filled(badge, 21., p.accent.gamma_multiply(0.15));
                    icons::paint(paint, "users", badge, 21., p.accent);
                    left += 56.;
                }
                let paint = paint.with_clip_rect(body.shrink2(vec2(5., 0.)));
                let status = if live {
                    6
                } else if connecting {
                    9
                } else if selected {
                    7
                } else {
                    9403
                };
                let dot = if live {
                    p.accent
                } else if connecting {
                    p.secondary
                } else {
                    p.muted
                };
                paint.circle_filled(pos2(left + 3.5, r.top() + 18.), 3.5, dot);
                for (offset, y, label, size, color) in [
                    (13., 18., self.lang.tr(status).into_owned(), 12., dot),
                    (0., 42., title.clone(), 18., p.text),
                    (0., 65., details.clone(), 13., p.muted),
                ] {
                    let text = paint.layout_no_wrap(label, FontId::proportional(size), color);
                    paint.galley(
                        pos2(left + offset, r.top() + y - text.size().y * 0.5),
                        text,
                        color,
                    );
                }
                let edit = self.button(ui, edit, 9404, "edit", Look::Icon);
                if hit.on_hover_text(format!("{title}\n{details}")).clicked() || edit.clicked() {
                    result = Some(Choice::Edit(Some(i)));
                }
                let action = if live || connecting { "minus" } else { "play" };
                let look = if narrow {
                    Look::Icon
                } else if live || connecting {
                    Look::Outline
                } else {
                    Look::Primary
                };
                if self
                    .button(ui, join, control, if narrow { action } else { "" }, look)
                    .clicked()
                {
                    result = Some(if live || connecting {
                        Choice::Disconnect
                    } else {
                        Choice::Join(i)
                    });
                }
            });
            ui.add_space(10.);
        }
        let (_, area) = ui.allocate_space(vec2(ui.available_width(), if any { 42. } else { 86. }));
        if any {
            if self.button(ui, area, 9401, "plus", Look::Outline).clicked() {
                result = Some(Choice::Edit(None));
            }
        } else {
            let hit = ui
                .interact(area, ui.scope_id().with("add-room"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let glow = motion::hot(&hit);
            let paint = ui.painter();
            paint.rect_filled(
                area,
                14,
                p.raised.lerp_to_gamma(p.accent, 0.07 + glow * 0.07),
            );
            paint.rect_stroke(
                area,
                14,
                Stroke::new(1., if hit.has_focus() { p.accent } else { p.border }),
                StrokeKind::Inside,
            );
            let at = area.left_center() + vec2(37., 0.);
            paint.circle_filled(at, 21., p.accent.gamma_multiply(0.15));
            icons::paint(paint, "users", at, 21., p.accent);
            let label = paint.with_clip_rect(area.shrink2(vec2(58., 0.)));
            for (y, id, size, color) in [(-11., 9400, 18., p.text), (12., 9402, 13., p.muted)] {
                label.text(
                    at + vec2(34., y),
                    Align2::LEFT_CENTER,
                    self.lang.tr(id),
                    FontId::proportional(size),
                    color,
                );
            }
            icons::paint(
                paint,
                "plus",
                area.right_center() - vec2(32., 0.),
                21.,
                p.accent,
            );
            if hit.clicked() {
                result = Some(Choice::Edit(None));
            }
        }
        result
    }
}
