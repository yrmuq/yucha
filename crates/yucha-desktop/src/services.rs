// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{
    Action, App, CHANNEL, VERSION,
    network::{self, Network},
    youtube,
};
use egui::{Context, Key, TextEdit};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    sync::mpsc,
    time::Duration,
};
use syncplay_client::Proxy;
use yucha_core::{i18n::Catalog, playlist::video_url};

enum Dialog {
    Link { url: String, focus: bool },
    Proxy(Box<Preferences>),
    Message(String, bool),
    Updating,
}

pub struct Services {
    network: Network,
    dialog: Option<Dialog>,
    closing: Option<Dialog>,
    checked: bool,
    check: Option<mpsc::Receiver<Option<String>>>,
    error: Option<u32>,
    pub connect_after_start: bool,
    pub video_after_start: Option<(u16, bool)>,
}
impl Services {
    pub fn new() -> Self {
        Self {
            network: Network::load(),
            dialog: None,
            closing: None,
            checked: false,
            check: None,
            error: None,
            connect_after_start: false,
            video_after_start: None,
        }
    }

    pub fn proxy(&mut self, room: bool) -> Result<Option<Proxy>, ()> {
        self.network.proxy(room)
    }

    pub fn starting(&self, room: bool) -> bool {
        self.network.starting.is_some() && (!room || self.network.config["routeSyncplay"] == true)
    }

    pub fn open_proxy(&mut self) {
        self.error = self.network.config.is_null().then_some(9308);
        self.dialog = Some(Dialog::Proxy(Box::new(Preferences::read(
            &self.network.config,
        ))));
    }

    pub fn update(&mut self, ctx: &Context) {
        self.dialog = Some(Dialog::Updating);
        self.start_check(ctx);
    }

    fn start_check(&mut self, ctx: &Context) {
        self.checked = true;
        let proxy = self.proxy(false);
        let (tx, rx) = mpsc::channel();
        self.check = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(proxy.ok().and_then(latest));
            ctx.request_repaint();
        });
    }
}

fn latest(proxy: Option<Proxy>) -> Option<String> {
    let mut client = reqwest::blocking::Client::builder()
        .no_proxy()
        .https_only(true)
        .user_agent(concat!("yucha/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(12));
    if let Some(proxy) = proxy {
        client = client.proxy(reqwest::Proxy::all(youtube::route(proxy).ok()?).ok()?);
    }
    let response = client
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

fn youtube_cookies(data: &str) -> io::Result<String> {
    let mut session = String::from("# Netscape HTTP Cookie File\n");
    let mut found = false;
    for line in data.lines() {
        let row = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if row.starts_with('#') || row.is_empty() {
            continue;
        }
        let fields: Vec<_> = row.split('\t').collect();
        if fields.len() != 7
            || fields[5].is_empty()
            || fields[6].is_empty()
            || fields[4].parse::<u64>().is_err()
        {
            continue;
        }
        let domain = fields[0].trim_start_matches('.').to_ascii_lowercase();
        if ["youtube.com", "googlevideo.com", "youtu.be"]
            .iter()
            .any(|d| domain == *d || domain.ends_with(&format!(".{d}")))
        {
            session.push_str(line);
            session.push('\n');
            found = true;
        }
    }
    if !found {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(session)
}

fn change_cookies(path: Option<&Path>) -> io::Result<()> {
    let destination = CHANNEL.config_dir()?.join("youtube-cookies.txt");
    match path {
        None => match fs::remove_file(destination) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        },
        Some(path) => {
            if !path.is_file() || path.metadata()?.len() > 4 * 1024 * 1024 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let session = youtube_cookies(&fs::read_to_string(path)?)?;
            network::save_private(&destination, session.as_bytes())
        }
    }
}

impl App {
    pub fn modal_open(&self) -> bool {
        self.dialog.visible() || self.services.dialog.is_some() || self.services.closing.is_some()
    }
    pub fn add_link(&mut self) {
        self.popup = super::bar::Control::None;
        self.quick = false;
        self.services.error = None;
        self.services.dialog = Some(Dialog::Link {
            url: String::new(),
            focus: true,
        });
    }
    pub fn cookies(&mut self, path: Option<&Path>) {
        let id = if change_cookies(path).is_ok() {
            self.video.invalidate();
            if path.is_some() { 131 } else { 135 }
        } else {
            9304
        };
        self.services.dialog = Some(Dialog::Message(self.lang.tr(id).into_owned(), false));
    }

    fn network_changed(&mut self) {
        let reconnect = self.session.client.is_some() || self.services.connect_after_start;
        self.services.video_after_start = None;
        if self.is_youtube() {
            self.apply(Action::Stop);
        }
        self.video.invalidate();
        self.services.network = Network::load();
        if reconnect {
            self.connect();
        }
        let id = if self.services.starting(false) {
            191
        } else if self.services.network.config["enabled"] == true {
            9313
        } else {
            192
        };
        self.services.dialog = Some(Dialog::Message(self.lang.tr(id).into_owned(), false));
    }

    pub fn service_dialogs(&mut self, ctx: &Context) {
        if self.services.starting(false) {
            ctx.request_repaint_after(Duration::from_millis(100));
            if let Some(ready) = self.services.network.poll() {
                if ready {
                    if std::mem::take(&mut self.services.connect_after_start) {
                        self.connect();
                    }
                    if let Some((height, paused)) = self.services.video_after_start.take() {
                        self.resolve_video(height, paused, false);
                    }
                } else {
                    self.services.connect_after_start = false;
                    self.services.video_after_start = None;
                    self.session.warn(&self.lang, 9310);
                }
                if matches!(self.services.dialog, Some(Dialog::Message(..))) {
                    self.services.dialog = Some(Dialog::Message(
                        self.lang.tr(if ready { 190 } else { 9310 }).into_owned(),
                        false,
                    ));
                }
            }
        }
        if !self.services.checked
            && !self.services.starting(false)
            && self.store.data().appearance.check_updates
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
        let opacity = super::motion::ease(ctx, id.with("slide"), open, 0.16);
        if !open && opacity <= 0. {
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
        let mut cancel = false;
        let tr = |id| self.lang.tr(id);
        let Some(colors) = self.shown_theme else {
            return;
        };
        let compact = ctx.content_rect().height() < 500.;
        let frame = egui::Frame::new()
            .inner_margin(if compact { 14. } else { 20. })
            .corner_radius(16)
            .fill(colors.surface.gamma_multiply(opacity))
            .stroke(egui::Stroke::new(1., colors.border.gamma_multiply(opacity)));
        let area = egui::Modal::default_area(id).fade_in(false);
        let modal = egui::Modal::new(id)
            .area(area)
            .frame(frame)
            .backdrop_color(egui::Color32::from_black_alpha(135).gamma_multiply(opacity));
        let response = crate::corners::modal(ctx, modal).show(ctx, |ui| {
            if !open {
                ui.disable();
            }
            ui.set_opacity(opacity);
            ui.spacing_mut().interact_size.y = if compact { 24. } else { 30. };
            ui.visuals_mut().widgets.inactive.corner_radius = egui::CornerRadius::same(8);
            ui.visuals_mut().widgets.hovered.corner_radius = egui::CornerRadius::same(8);
            ui.set_width((ctx.content_rect().width() - 60.).clamp(240., 450.));
            ui.spacing_mut().item_spacing.y = if compact { 8. } else { 14. };
            match &mut dialog {
                Dialog::Link { url, focus } => {
                    ui.heading(tr(119).as_ref());
                    let edit = ui.add(
                        TextEdit::singleline(url)
                            .margin(egui::Margin::symmetric(12, 10))
                            .min_size(egui::vec2(100., 40.))
                            .hint_text("https://youtu.be/…")
                            .desired_width(f32::INFINITY)
                            .char_limit(4096),
                    );
                    if std::mem::take(focus) {
                        edit.request_focus();
                    }
                    if edit.changed() {
                        self.services.error = None;
                    }
                    submit = ui.input(|i| i.key_pressed(Key::Enter));
                }
                Dialog::Proxy(form) => {
                    let reserve = if compact { 114. } else { 144. };
                    egui::ScrollArea::vertical()
                        .id_salt("proxy-settings")
                        .auto_shrink(false)
                        .max_height((ctx.content_rect().height() - reserve).clamp(112., 360.))
                        .show(ui, |ui| form.show(ui, &self.lang, &colors));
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
                    format!("{} · YUCHA-{id}", tr(id)),
                );
            }
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 36.),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if !matches!(dialog, Dialog::Updating) {
                        let button = egui::Button::new(
                            egui::RichText::new(tr(43).as_ref()).color(colors.on_accent),
                        )
                        .corner_radius(8)
                        .fill(colors.accent)
                        .min_size(egui::vec2(62., 36.));
                        submit |= ui.add(button).clicked();
                    }
                    if !matches!(dialog, Dialog::Message(..)) {
                        cancel = ui
                            .add(
                                egui::Button::new(tr(44).as_ref())
                                    .corner_radius(8)
                                    .min_size(egui::vec2(84., 36.)),
                            )
                            .clicked();
                    }
                },
            );
        });
        if !open || cancel || response.should_close() {
            if matches!(dialog, Dialog::Updating) {
                self.services.check = None;
            }
            self.services.closing = Some(dialog);
            self.services.error = None;
            return;
        }
        if submit {
            self.services.error = None;
            match &dialog {
                Dialog::Link { url, .. } => {
                    if let Some(watch) = video_url(url.trim()) {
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
                Dialog::Proxy(form) => match form.save(&self.services.network.config) {
                    Ok(()) => {
                        self.network_changed();
                        return;
                    }
                    Err(id) => self.services.error = Some(id),
                },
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

struct Preferences {
    enabled: bool,
    room: bool,
    mode: String,
    manual: String,
    link: String,
    raw: String,
    use_raw: bool,
    reveal: bool,
}

impl Preferences {
    fn read(value: &Value) -> Self {
        let read = |field: &str| value[field].as_str().unwrap_or("").to_string();
        Self {
            enabled: value["enabled"] == true,
            room: value["routeSyncplay"] == true,
            mode: match value["mode"].as_str() {
                Some("singbox" | "xray") => read("mode"),
                _ => "manual".into(),
            },
            manual: read("manualUrl"),
            link: read("link"),
            raw: read("rawConfig"),
            use_raw: !read("rawConfig").is_empty(),
            reveal: false,
        }
    }
    fn show(&mut self, ui: &mut egui::Ui, lang: &Catalog, colors: &crate::palette::Palette) {
        ui.heading(lang.tr(179).as_ref());
        ui.checkbox(&mut self.enabled, lang.tr(180).as_ref());
        let group = |ui: &mut egui::Ui, key, selected, labels: &[(&str, &str)]| {
            let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 38.));
            crate::settings::pills(
                ui,
                rect,
                colors,
                ui.make_persistent_id(key),
                selected,
                labels,
            )
        };
        let modes = ["manual", "xray", "singbox"];
        let selected = modes.iter().position(|&id| self.mode == id).unwrap_or(0);
        let labels = [("HTTP / SOCKS5", ""), ("Xray", ""), ("sing-box", "")];
        if let Some(i) = group(ui, "proxy-mode", selected, &labels) {
            self.mode = modes[i].to_owned();
        }
        let manual = self.mode == "manual";
        if !manual {
            ui.label(lang.tr(9314).as_ref());
            let options = [(lang.tr(182), ""), (lang.tr(183), "")];
            let labels = options
                .each_ref()
                .map(|(name, icon)| (name.as_ref(), *icon));
            if let Some(i) = group(ui, "proxy-source", usize::from(self.use_raw), &labels) {
                self.use_raw = i == 1;
            }
        }
        let edit = if manual {
            TextEdit::singleline(&mut self.manual).hint_text("socks5://127.0.0.1:1080")
        } else if self.use_raw {
            TextEdit::multiline(&mut self.raw)
                .desired_rows(if ui.ctx().content_rect().height() < 450. {
                    2
                } else {
                    4
                })
                .hint_text("{ … }")
        } else {
            TextEdit::singleline(&mut self.link).hint_text("vless://…")
        };
        ui.add(
            edit.password(!self.reveal)
                .desired_width(f32::INFINITY)
                .char_limit(1_000_000),
        );
        ui.checkbox(&mut self.reveal, lang.tr(9315).as_ref());
        ui.checkbox(&mut self.room, lang.tr(189).as_ref());
    }
    fn save(&self, old: &Value) -> Result<(), u32> {
        if self.enabled {
            let valid = if self.mode == "manual" {
                network::manual(&self.manual).is_ok()
            } else if self.use_raw {
                serde_json::from_str::<Value>(&self.raw).is_ok_and(|v| v.is_object())
            } else {
                url::Url::parse(self.link.trim()).is_ok()
            };
            if !valid {
                return Err(9309);
            }
        }
        let mut data = if old.is_object() {
            old.clone()
        } else {
            json!({})
        };
        data["enabled"] = self.enabled.into();
        data["mode"] = self.mode.clone().into();
        data["manualUrl"] = self.manual.trim().into();
        data["routeSyncplay"] = self.room.into();
        data["link"] = if self.use_raw { "" } else { self.link.trim() }.into();
        data["rawConfig"] = if self.use_raw { self.raw.trim() } else { "" }.into();
        let file = CHANNEL
            .config_dir()
            .map_err(|_| 9122u32)?
            .join("proxy.json");
        network::save_private(
            &file,
            &serde_json::to_vec_pretty(&data).map_err(|_| 9122u32)?,
        )
        .map_err(|_| 9122)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cookies_are_limited_to_video_domains() {
        let sites = [
            "notyoutube.com",
            "youtube.com.attacker.invalid",
            "accounts.google.com",
            "#HttpOnly_.youtube.com",
        ];
        let data = sites
            .map(|s| format!("{s}\tTRUE\t/\tTRUE\t0\ttest\tvalue\n"))
            .join("");
        let text = youtube_cookies(&data).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("#HttpOnly_.youtube.com"));
        assert!(youtube_cookies("bad data").is_err());
    }
    #[test]
    fn compare_release_versions_numerically() {
        assert!(version("1.10.2") > version("1.9.9-dev.5"));
        assert_eq!(version("invalid"), None);
    }
}
