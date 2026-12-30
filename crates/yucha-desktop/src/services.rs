// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

mod youtube_ui;
use youtube_ui::YouTube;

use super::{
    App, VERSION,
    settings::{Look, View},
    youtube,
    youtube::browser::Session,
};
use egui::{Context, Key, TextEdit};
use serde_json::Value;
use std::{io::Read, sync::mpsc, time::Duration};
use yucha_core::playlist::video_input;

enum Dialog {
    Link { url: String, focus: bool },
    Youtube(Box<YouTube>),
    Message(String, bool),
    Updating,
}

pub struct Services {
    dialog: Option<Dialog>,
    closing: Option<Dialog>,
    checked: bool,
    check: Option<mpsc::Receiver<Option<String>>>,
    error: Option<u32>,
}
impl Services {
    pub fn new() -> Self {
        Self {
            dialog: None,
            closing: None,
            checked: false,
            check: None,
            error: None,
        }
    }

    pub fn message(&mut self, text: String) {
        self.dialog = Some(Dialog::Message(text, false));
    }

    pub fn open_youtube(&mut self, ctx: &Context) {
        self.error = None;
        self.dialog = Some(Dialog::Youtube(Box::new(YouTube::new(ctx))));
    }

    pub fn prompt_login(&mut self, ctx: &Context, watch: &str, reason: youtube::Error) -> bool {
        if self.dialog.is_some() {
            return false;
        }
        let mut form = YouTube::new(ctx);
        form.retry = Some(watch.to_owned());
        form.media_denied = reason == youtube::Error::MediaDenied;
        self.error = None;
        self.closing = None;
        self.dialog = Some(Dialog::Youtube(Box::new(form)));
        ctx.request_repaint();
        true
    }

    pub fn update(&mut self, ctx: &Context) {
        self.dialog = Some(Dialog::Updating);
        self.start_check(ctx);
    }

    fn start_check(&mut self, ctx: &Context) {
        self.checked = true;
        let (tx, rx) = mpsc::channel();
        self.check = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(latest());
            ctx.request_repaint();
        });
    }
}

fn latest() -> Option<String> {
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .https_only(true)
        .user_agent(concat!("yucha/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(12))
        .build()
        .ok()?
        .get("https://api.github.com/repos/yrmuq/yucha/releases/latest")
        .send()
        .ok()?
        .error_for_status()
        .ok()?;
    let data: Value = serde_json::from_reader(response.take(512 * 1024)).ok()?;
    let tag = data["tag_name"].as_str()?.trim_start_matches('v');
    version(tag)?;
    Some(tag.to_owned())
}

fn version(tag: &str) -> Option<[u32; 3]> {
    tag.split('-')
        .next()?
        .split('.')
        .map(|s| s.parse().ok())
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}

fn link_field(
    ui: &mut egui::Ui,
    url: &mut String,
    focus: &mut bool,
    error: &mut Option<u32>,
) -> bool {
    let mut edit = TextEdit::singleline(url)
        .align(egui::Align2::LEFT_CENTER)
        .margin(egui::Margin::symmetric(12, 10))
        .min_size(egui::vec2(100., 40.))
        .hint_text("https://youtu.be/…")
        .desired_width(f32::INFINITY)
        .char_limit(4096)
        .show(ui);
    let paste = edit.response.secondary_clicked();
    if std::mem::take(focus) || paste {
        edit.response.request_focus();
    }
    if paste {
        // Select first so an empty clipboard leaves the previous link intact.
        edit.state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::select_all(&edit.galley)));
        edit.state.store(ui.ctx(), edit.response.id);
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }
    if edit.response.changed() {
        *error = None;
    }
    ui.input(|i| i.key_pressed(Key::Enter))
}

impl App {
    pub fn modal_open(&self) -> bool {
        self.dialog.visible() || self.services.dialog.is_some() || self.services.closing.is_some()
    }
    pub fn add_link(&mut self) {
        self.diagnostics.record("YouTube link dialog opened", None);
        self.video
            .resolver
            .warm_link(self.store.data().appearance.youtube_quality);
        self.popup = super::bar::Control::None;
        self.quick = false;
        self.services.error = None;
        self.services.dialog = Some(Dialog::Link {
            url: String::new(),
            focus: true,
        });
    }
    pub fn service_dialogs(&mut self, ctx: &Context) {
        if self.services.check.is_none()
            && (matches!(self.services.dialog, Some(Dialog::Updating))
                || !self.services.checked && self.store.data().appearance.check_updates)
        {
            self.services.start_check(ctx);
        }
        if let Some(rx) = &self.services.check
            && let Ok(result) = rx.try_recv()
        {
            let newer = result
                .as_ref()
                .is_some_and(|tag| version(tag) > version(VERSION));
            let message = match result {
                Some(tag) if newer => self.lang.trf(64, &[&tag]),
                Some(_) => self.lang.tr(63).into_owned(),
                None => self.lang.tr(65).into_owned(),
            };
            self.services.check = None;
            if matches!(self.services.dialog, Some(Dialog::Updating)) {
                self.services.dialog = Some(Dialog::Message(message, newer));
            } else if newer {
                self.session.say("", message, "info");
            }
        }

        let open = self.services.dialog.is_some();
        let id = egui::Id::unique("tools");
        let bounce = crate::settings::Bounce::new(ctx, id, open);
        if bounce.finished() {
            self.services.closing = None;
            return;
        }
        let Some(mut dialog) = self
            .services
            .dialog
            .take()
            .or_else(|| self.services.closing.take())
        else {
            return;
        };
        let mut submit = false;
        let mut remove = false;
        let mut cancel = false;
        let tr = |id| self.lang.tr(id);
        let Some(colors) = self.shown_theme else {
            return;
        };
        let compact = ctx.content_rect().height() < 500.;
        let view = View {
            p: &colors,
            lang: &self.lang,
        };
        let title = match dialog {
            Dialog::Youtube(_) => Some(124),
            Dialog::Link { .. } => Some(119),
            _ => None,
        };
        let frame = egui::Frame::new()
            .inner_margin(if compact { 14. } else { 20. })
            .corner_radius(16)
            .fill(colors.surface)
            .stroke(egui::Stroke::new(1., colors.border));
        let modal = egui::Modal::new(id)
            .frame(frame)
            .backdrop_color(egui::Color32::from_black_alpha(135));
        let close = bounce.show(ctx, modal, |ui| {
            ui.spacing_mut().interact_size.y = if compact { 24. } else { 30. };
            ui.visuals_mut().widgets.inactive.corner_radius = egui::CornerRadius::same(8);
            ui.visuals_mut().widgets.hovered.corner_radius = egui::CornerRadius::same(8);
            ui.set_width((ctx.content_rect().width() - 60.).clamp(240., 500.));
            ui.visuals_mut().override_text_color = Some(colors.text);
            view.style_controls(ui);
            ui.style_mut().override_font_id = Some(egui::FontId::proportional(14.));
            ui.spacing_mut().item_spacing.y = if compact { 8. } else { 14. };
            if let Some(title) = title {
                let (_, r) = ui.allocate_space(egui::vec2(ui.available_width(), 32.));
                ui.painter().text(
                    r.left_center(),
                    egui::Align2::LEFT_CENTER,
                    tr(title),
                    crate::sidebar::bold(20.),
                    colors.text,
                );
                let close = r.with_min_x(r.right() - 32.);
                cancel = view.button(ui, close, 140, "x", Look::Icon).clicked();
            }
            let error_space = if self.services.error.is_some() {
                52.
            } else {
                0.
            };
            let reserve = if compact { 132. } else { 174. } + error_space;
            let scroll = egui::ScrollArea::vertical()
                .id_salt(title)
                .auto_shrink([false, matches!(dialog, Dialog::Youtube(_))])
                .max_height((ctx.content_rect().height() - reserve).clamp(68., 415.));
            match &mut dialog {
                Dialog::Link { url, focus } => {
                    submit = link_field(ui, url, focus, &mut self.services.error);
                }
                Dialog::Youtube(form) => {
                    scroll.show(ui, |ui| {
                        remove = form.show(ui, &view, &mut self.services.error);
                    });
                }
                Dialog::Message(text, newer) => {
                    ui.label(text.as_str());
                    if *newer {
                        ui.hyperlink_to(
                            tr(68).as_ref(),
                            "https://github.com/yrmuq/yucha/releases/latest",
                        );
                    }
                }
                Dialog::Updating => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr(9311).as_ref());
                    });
                }
            }
            if !matches!(dialog, Dialog::Updating | Dialog::Message(..))
                && let Some(id) = self.services.error
            {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("{} (YUCHA-{id})", tr(id)),
                );
            }
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 36.),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if !matches!(dialog, Dialog::Updating) {
                        let (button, width, allowed) = match &dialog {
                            Dialog::Youtube(form) => (9515, 138., form.candidate().is_some()),
                            _ => (43, 76., true),
                        };
                        ui.add_enabled_ui(allowed, |ui| {
                            let (_, r) = ui.allocate_space(egui::vec2(width, 36.));
                            submit |= view.button(ui, r, button, "", Look::Primary).clicked();
                        });
                    }
                    if !matches!(dialog, Dialog::Message(..)) {
                        let (_, r) = ui.allocate_space(egui::vec2(88., 36.));
                        cancel |= view.button(ui, r, 44, "", Look::Outline).clicked();
                    }
                },
            );
        });
        if !open || cancel || close {
            if let Dialog::Youtube(form) = &mut dialog {
                form.checking = None;
            }
            if open {
                ctx.request_repaint();
            }
            if matches!(dialog, Dialog::Updating) {
                self.services.check = None;
            }
            self.services.closing = Some(dialog);
            self.services.error = None;
            return;
        }
        let mut imported = None;
        if let Dialog::Youtube(form) = &mut dialog
            && let Some(result) = form.checked()
        {
            match result {
                Ok(choice) => imported = Some(choice),
                Err(id) => {
                    self.services.error = Some(id);
                    ctx.request_repaint();
                }
            }
        }
        if submit || remove || imported.is_some() {
            self.services.error = None;
            match &mut dialog {
                Dialog::Link { url, .. } => {
                    if let Some(watch) = video_input(url.trim()) {
                        self.diagnostics.record("YouTube link submitted", None);
                        let fresh = self.queue.entries().len();
                        self.add_files(vec![watch.into()]);
                        if self.queue.entries().len() == fresh {
                            self.session
                                .say("", self.lang.tr(9312).into_owned(), "info");
                        }
                        self.services.closing = Some(dialog);
                        return;
                    }
                    self.services.error = Some(9301);
                }
                Dialog::Youtube(form) => {
                    if remove || imported.is_some() {
                        let saved = match &mut imported {
                            Some(login) => login.save(),
                            None => Session::apply(None).map(|_| true),
                        };
                        if let Ok(account) = saved {
                            let retry = form.retry_target(self.queue.current()).map(str::to_owned);
                            self.video.invalidate();
                            if !account {
                                form.saved = Session::selection();
                                self.services.error = Some(142);
                                self.services.dialog = Some(dialog);
                                ctx.request_repaint();
                                return;
                            }
                            self.services.closing = Some(dialog);
                            if let (Some(watch), Some(login)) = (retry, imported) {
                                self.retry_after_login(&watch, login);
                            }
                            ctx.request_repaint();
                            return;
                        }
                        self.services.error = Some(9344);
                    } else if let Some(choice) = form.candidate().cloned() {
                        match self.video.resolver.check_profile(choice) {
                            Ok(check) => form.checking = Some(check),
                            Err(error) => self.services.error = Some(youtube_ui::error_id(error)),
                        }
                        ctx.request_repaint();
                    }
                }
                _ => {
                    self.services.closing = Some(dialog);
                    ctx.request_repaint();
                    return;
                }
            }
        }
        self.services.dialog = Some(dialog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput, Theme, ViewportCommand, ViewportId};

    #[test]
    fn right_click_replaces_the_link_only_on_paste_and_waits_for_enter() {
        for (theme, width, scale) in [(Theme::Light, 240., 1.7), (Theme::Dark, 500., 1.)] {
            let ctx = Context::default();
            ctx.set_theme(theme);
            ctx.set_pixels_per_point(scale);
            let mut url = "Старая неверная ссылка".to_owned();
            let mut error = Some(9301);
            let mut focus = false;
            let mut frame = |events| {
                let mut submit = false;
                let mut output = ctx.run_ui(
                    RawInput {
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        ui.set_width(width);
                        submit = link_field(ui, &mut url, &mut focus, &mut error);
                    },
                );
                output.textures_delta.clear();
                let paste = output.viewport_output[&ViewportId::ROOT]
                    .commands
                    .contains(&ViewportCommand::RequestPaste);
                (url.clone(), error, paste, submit)
            };
            let pos = egui::pos2(width * 0.5, 20.);
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            };
            let original = frame(vec![]);
            assert_eq!(
                frame(vec![Event::PointerMoved(pos), button(true)]),
                original
            );
            assert_eq!(
                frame(vec![button(false)]),
                (original.0.clone(), Some(9301), true, false)
            );
            assert_eq!(frame(vec![]), original);
            frame(vec![button(true)]);
            assert!(frame(vec![button(false)]).2);
            let new_url = "https://youtu.be/abcdefghijk";
            assert_eq!(
                frame(vec![Event::Paste(new_url.into())]),
                (new_url.into(), None, false, false)
            );
            let keyboard = frame(vec![Event::Paste("?t=2".into())]);
            assert_eq!(keyboard.0, format!("{new_url}?t=2"));
            let enter = Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            };
            assert!(frame(vec![enter]).3);
        }
    }

    #[test]
    fn compare_release_versions_numerically() {
        assert!(version("1.10.2") > version("1.9.9-dev.5"));
        assert_eq!(version("invalid"), None);
    }
}
