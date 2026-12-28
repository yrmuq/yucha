// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    CHANNEL,
    network::{self, CoreStatus, Network},
    palette::Palette,
    settings::{self, Look, View},
};
use egui::{Align2, Event, Frame, Margin, Sense, Stroke, TextEdit, Ui, Vec2, vec2};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use syncplay_client::ProxyKind;
use yucha_core::i18n::Catalog;

const MODES: [&str; 3] = ["manual", "xray", "singbox"];
const PROTOCOLS: [&str; 3] = ["socks5", "http", "https"];

#[derive(Default, PartialEq)]
struct Manual {
    protocol: usize,
    host: String,
    port: String,
    username: String,
    password: String,
}

impl Manual {
    fn read(value: &str) -> Self {
        match network::manual(value) {
            Ok(proxy) => Self {
                protocol: match proxy.kind {
                    ProxyKind::Http => 1,
                    ProxyKind::Https => 2,
                    _ => 0,
                },
                host: proxy.host,
                port: proxy.port.to_string(),
                username: proxy.username,
                password: proxy.password,
            },
            Err(()) => Self {
                host: value.to_owned(),
                ..Self::default()
            },
        }
    }

    fn from_profile(value: &Value) -> Self {
        let url = value["manualUrl"].as_str().unwrap_or("");
        let draft = &value["manualDraft"];
        if !url.is_empty() || !draft.is_object() {
            return Self::read(url);
        }
        let read = |key: &str| draft[key].as_str().unwrap_or("").to_owned();
        Self {
            protocol: PROTOCOLS
                .iter()
                .position(|&s| draft["protocol"] == s)
                .unwrap_or(0),
            host: read("host"),
            port: read("port"),
            username: read("username"),
            password: read("password"),
        }
    }

    fn url(&self) -> Option<String> {
        let host = self.host.trim();
        let port = self.port.trim().parse::<u16>().ok()?;
        if port == 0 || host.is_empty() || host.contains(['/', '@', '#', '?', '\\']) {
            return None;
        }
        let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let auth = if self.username.is_empty() && self.password.is_empty() {
            String::new()
        } else {
            format!(
                "{}:{}@",
                utf8_percent_encode(&self.username, NON_ALPHANUMERIC),
                utf8_percent_encode(&self.password, NON_ALPHANUMERIC)
            )
        };
        let url = format!("{}://{auth}{host}:{port}", PROTOCOLS[self.protocol]);
        network::manual(&url).ok()?;
        Some(url)
    }

    fn store(&self, data: &mut Value, url: Option<String>) {
        if *self == Self::from_profile(data) {
            return;
        }
        // Keep incomplete fields editable without making them a live endpoint.
        if url.is_none() && *self != Self::default() {
            data["manualDraft"] = json!({
                "protocol": PROTOCOLS[self.protocol], "host": self.host, "port": self.port,
                "username": self.username, "password": self.password
            });
        } else if let Some(fields) = data.as_object_mut() {
            fields.remove("manualDraft");
        }
        data["manualUrl"] = url.unwrap_or_default().into();
    }

    fn take_address(events: &mut Vec<Event>) -> Option<Self> {
        let mut pasted = None;
        events.retain(|event| {
            if let Event::Paste(value) | Event::Text(value) = event
                && (value.contains("://")
                    || value.contains('@') && value.len() > 1
                    || value.matches(':').count() == 1 && network::manual(value).is_ok())
            {
                pasted = Some(Self::read(value.trim()));
                return false;
            }
            true
        });
        pasted
    }

    fn show(&mut self, ui: &mut Ui, view: &View<'_>, reveal: &mut bool) -> bool {
        let mut changed = false;
        let width = (ui.available_width() - 150.).max(236.);
        view.row(ui, 9320, width, |ui| {
            if let Some(i) = pills(
                ui,
                view.p,
                "protocol",
                self.protocol,
                &["SOCKS5", "HTTP", "HTTPS"],
            ) {
                changed |= self.protocol != i;
                self.protocol = i;
            }
        });
        view.row(ui, 17, width, |ui| {
            let id = ui.make_persistent_id("proxy-host");
            // Split pasted credentials before TextEdit can paint or remember the URL.
            if ui.memory(|m| m.has_focus(id))
                && let Some(fields) = ui.input_mut(|input| Self::take_address(&mut input.events))
            {
                *self = fields;
                *reveal = false;
                changed = true;
            }
            let hidden = self.host.contains('@') || self.host.contains("://");
            changed |= ui
                .add(
                    single(&mut self.host)
                        .id(id)
                        .password(hidden)
                        .hint_text(view.lang.tr(9331).into_owned()),
                )
                .changed();
        });
        view.row(ui, 18, width, |ui| {
            let hint = ["1080", "80", "443"][self.protocol];
            changed |= ui.add(single(&mut self.port).hint_text(hint)).changed();
        });
        view.row(ui, 9321, width, |ui| {
            changed |= ui
                .add(single(&mut self.username).hint_text(view.lang.tr(9322).into_owned()))
                .changed();
        });
        view.row(ui, 20, width, |ui| {
            eye(ui, view, reveal, 9323, 9324);
            changed |= ui
                .add(
                    single(&mut self.password)
                        .password(!*reveal)
                        .hint_text(view.lang.tr(9322).into_owned()),
                )
                .changed();
        });
        changed
    }
}

fn single(value: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(value)
        .desired_width(f32::INFINITY)
        .min_size(vec2(0., 34.))
        .margin(Margin::symmetric(10, 4))
        .align(Align2::LEFT_CENTER)
        .char_limit(1_000_000)
}

fn eye(ui: &mut Ui, view: &View<'_>, reveal: &mut bool, show: u32, hide: u32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(32.), Sense::hover());
    let (id, icon) = if *reveal {
        (hide, "eye-off")
    } else {
        (show, "eye")
    };
    if view.button(ui, rect, id, icon, Look::Icon).clicked() {
        *reveal = !*reveal;
    }
}

fn pills(ui: &mut Ui, p: &Palette, key: &str, active: usize, labels: &[&str]) -> Option<usize> {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
    let labels: Vec<_> = labels.iter().map(|name| (*name, "")).collect();
    settings::pills(ui, rect, p, ui.make_persistent_id(key), active, &labels)
}

pub(super) struct Preferences {
    enabled: bool,
    room: bool,
    mode: usize,
    manual: Manual,
    link: String,
    raw: String,
    use_raw: bool,
    reveal: bool,
    status: Option<(Instant, CoreStatus)>,
}

impl Preferences {
    pub(super) fn read(value: &Value) -> Self {
        let read = |key: &str| value[key].as_str().unwrap_or("");
        let inactive = &value["inactiveSource"];
        let source = |key: &str| {
            if read(key).is_empty() {
                inactive[key].as_str().unwrap_or("").to_owned()
            } else {
                read(key).to_owned()
            }
        };
        Self {
            enabled: value["enabled"] == true,
            room: value["routeSyncplay"] == true,
            mode: MODES
                .iter()
                .position(|&mode| mode == read("mode"))
                .unwrap_or(0),
            manual: Manual::from_profile(value),
            link: source("link"),
            raw: source("rawConfig"),
            use_raw: !read("rawConfig").is_empty()
                || read("link").is_empty() && inactive["link"].is_string(),
            reveal: false,
            status: None,
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        lang: &Catalog,
        colors: &Palette,
        network: &mut Network,
    ) -> bool {
        let view = View { p: colors, lang };
        ui.spacing_mut().item_spacing.y = 12.;
        ui.visuals_mut().extreme_bg_color = colors.bg;
        let card = Frame::new()
            .fill(colors.raised)
            .corner_radius(10)
            .stroke(Stroke::new(1., colors.border));
        let mut changed = false;
        card.inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.;
            changed |= settings::toggle(ui, colors, &lang.tr(180), &mut self.enabled).changed();
            changed |= settings::toggle(ui, colors, &lang.tr(189), &mut self.room).changed();
        });
        if let Some(mode) = pills(
            ui,
            colors,
            "proxy-mode",
            self.mode,
            &[&lang.tr(9345), "Xray", "sing-box"],
        ) && mode != self.mode
        {
            self.mode = mode;
            self.reveal = false;
            self.status = None;
            changed = true;
        }
        if self.mode == 0 {
            card.show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                changed |= self.manual.show(ui, &view, &mut self.reveal);
            });
        } else {
            self.show_status(ui, &view, network);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.;
                ui.allocate_ui(vec2(ui.available_width() - 40., 38.), |ui| {
                    let source = pills(
                        ui,
                        colors,
                        "proxy-source",
                        usize::from(self.use_raw),
                        &[&lang.tr(182), &lang.tr(183)],
                    );
                    if let Some(i) = source
                        && self.use_raw != (i == 1)
                    {
                        self.use_raw = i == 1;
                        self.reveal = false;
                        changed = true;
                    }
                });
                eye(ui, &view, &mut self.reveal, 9315, 9325);
            });
            let edit = if self.use_raw {
                TextEdit::multiline(&mut self.raw)
                    .desired_rows(5)
                    .hint_text("{ … }")
                    .margin(10)
                    .desired_width(f32::INFINITY)
                    .char_limit(1_000_000)
            } else {
                single(&mut self.link).hint_text("vless://…")
            };
            let source = if self.use_raw { 183 } else { 182 };
            ui.name_inputs(lang.tr(source), |ui| {
                changed |= ui
                    .add(edit.id_salt(source).password(!self.reveal))
                    .changed();
            });
        }
        changed
    }

    fn show_status(&mut self, ui: &mut Ui, view: &View<'_>, network: &mut Network) {
        let interval = Duration::from_secs(1);
        let status = match self.status {
            Some((time, status)) if time.elapsed() < interval => status,
            _ => {
                let current = network.core_status(MODES[self.mode]);
                self.status = Some((Instant::now(), current));
                current
            }
        };
        ui.ctx().request_repaint_after(interval);
        let (id, color) = match status {
            CoreStatus::Installed => (9326, view.p.accent),
            CoreStatus::Missing => (9327, view.p.muted),
            CoreStatus::Running => (9328, view.p.accent),
            CoreStatus::Failed => (9329, ui.visuals().error_fg_color),
            CoreStatus::Starting => (9330, view.p.secondary),
        };
        let name = if self.mode == 1 { "Xray" } else { "sing-box" };
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4., color);
            ui.label(view.lang.trf(id, &[name]));
        });
    }

    fn encode(&self, old: &Value) -> Result<Vec<u8>, u32> {
        let manual = self.manual.url();
        if self.enabled {
            let valid = if self.mode == 0 {
                manual.is_some()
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
        data["mode"] = MODES[self.mode].into();
        self.manual.store(&mut data, manual);
        data["routeSyncplay"] = self.room.into();
        // Legacy readers select any nonempty rawConfig before trying the link.
        let (active, value, inactive, draft) = if self.use_raw {
            ("rawConfig", &self.raw, "link", &self.link)
        } else {
            ("link", &self.link, "rawConfig", &self.raw)
        };
        data[active] = value.trim().into();
        data[inactive] = "".into();
        data["inactiveSource"] = json!({ (inactive): draft });
        let bytes = serde_json::to_vec_pretty(&data).map_err(|_| 9122u32)?;
        if bytes.len() as u64 > network::MAX_SETTINGS_BYTES {
            return Err(9332);
        }
        Ok(bytes)
    }

    pub(super) fn save(&self, old: &Value) -> Result<(), u32> {
        let bytes = self.encode(old)?;
        let file = CHANNEL
            .config_dir()
            .map_err(|_| 9122u32)?
            .join("proxy.json");
        network::save_private(&file, &bytes).map_err(|_| 9122)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_both_sources_and_legacy_selection_after_restart() {
        let link = "vless://example.invalid:443";
        let raw = r#"{"outbounds":[{"protocol":"freedom"}]}"#;
        let mut saved = json!({
            "enabled": true, "mode": "xray", "link": link, "rawConfig": raw,
            "manualUrl": "socks5h://localhost:1080", "extra": 7,
        });
        let mut form = Preferences::read(&saved);
        assert!(form.use_raw);
        for use_raw in [false, true, false] {
            form.use_raw = use_raw;
            saved = serde_json::from_slice(&form.encode(&saved).unwrap()).unwrap();
            assert_eq!(saved["link"], if use_raw { "" } else { link });
            assert_eq!(saved["rawConfig"], if use_raw { raw } else { "" });
            assert_eq!(saved["manualUrl"], "socks5h://localhost:1080");
            assert_eq!(saved["extra"], 7);
            form = Preferences::read(&saved);
            assert_eq!(form.use_raw, use_raw);
            assert_eq!(form.link, link);
            assert_eq!(form.raw, raw);
            assert!(!form.reveal);
        }
    }

    #[test]
    fn disabled_empty_source_remembers_selection_without_activating_a_draft() {
        for use_raw in [true, false] {
            let old = json!({"enabled":false, "mode":"singbox"});
            let mut form = Preferences::read(&old);
            form.use_raw = use_raw;
            if use_raw {
                form.link = "vless://example.invalid:443".to_owned();
            } else {
                form.raw = "{}".to_owned();
            }
            let saved: Value = serde_json::from_slice(&form.encode(&old).unwrap()).unwrap();
            assert_eq!(saved["link"], "");
            assert_eq!(saved["rawConfig"], "");
            let mut restored = Preferences::read(&saved);
            assert_eq!(restored.use_raw, use_raw);
            assert_eq!(restored.link, form.link);
            assert_eq!(restored.raw, form.raw);
            restored.enabled = true;
            assert_eq!(restored.encode(&saved).unwrap_err(), 9309);
        }
    }

    #[test]
    fn editing_proxy_fields_preserves_escaped_credentials_and_ipv6() {
        let mut input = vec![Event::Paste("https://a%40b:x%2Fy%25%3A@[::1]:8443".into())];
        let mut fields = Manual::take_address(&mut input).unwrap();
        assert!(input.is_empty());
        assert_eq!(fields.host, "::1");
        assert_eq!(fields.username, "a@b");
        assert_eq!(fields.password, "x/y%:");
        fields.port = "9443".into();
        assert!(Manual::read(&fields.url().unwrap()) == fields);
        assert_eq!(Manual::read("127.0.0.1:1080").protocol, 0);
        assert_eq!(Manual::read("http://localhost").port, "80");
    }

    #[test]
    fn incomplete_manual_fields_can_be_finished_after_reopening() {
        let mut form = Preferences::read(&Value::Null);
        form.manual.protocol = 2;
        form.manual.host = "::1".into();
        let saved: Value = serde_json::from_slice(&form.encode(&Value::Null).unwrap()).unwrap();
        assert_eq!(saved["manualUrl"], "");
        let mut restored = Preferences::read(&saved);
        assert!(restored.manual == form.manual);
        restored.enabled = true;
        assert_eq!(restored.encode(&saved).unwrap_err(), 9309);
        restored.manual.port = "443".into();
        let complete: Value = serde_json::from_slice(&restored.encode(&saved).unwrap()).unwrap();
        assert_eq!(complete["manualUrl"], "https://[::1]:443");
        assert!(complete.get("manualDraft").is_none());
    }

    #[test]
    fn oversized_combined_profile_is_rejected_before_writing() {
        let mut form = Preferences::read(&Value::Null);
        form.raw = "\n".repeat(900_000);
        form.link = "a".repeat(250_000);
        assert_eq!(form.encode(&Value::Null).unwrap_err(), 9332);
    }
}
