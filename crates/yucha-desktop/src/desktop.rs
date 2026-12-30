// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! The compositor tracks an inhibitor by the D-Bus sender, so keep its
//! connection alive until pause or shutdown. No D-Bus calls on the UI thread.

use std::{collections::HashMap, time::Duration};
use tokio::sync::{mpsc, watch};
use yucha_core::i18n::Catalog;
use zbus::{Connection, OwnedObjectPath, Variant, connection::Builder};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const SAVER: &str = "org.freedesktop.ScreenSaver";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const TIMEOUT: Duration = Duration::from_millis(800);

pub struct Desktop {
    playback: watch::Sender<bool>,
    messages: mpsc::Sender<(String, String, bool)>,
    active: bool,
}

impl Default for Desktop {
    fn default() -> Self {
        let (playback, state) = watch::channel(false);
        let (messages, rx) = mpsc::channel(4);
        let _ = std::thread::Builder::new()
            .name("yucha-desktop".into())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(run(state, rx));
                }
            });
        Self {
            playback,
            messages,
            active: false,
        }
    }
}

impl Desktop {
    pub fn playing(&mut self, active: bool) {
        if self.active != active {
            self.active = active;
            let _ = self.playback.send(active);
        }
    }

    pub fn notify(&mut self, name: &str, text: &str) {
        self.notification(name, text, false);
    }

    pub fn attention(&mut self, name: &str, text: &str) {
        self.notification(name, text, true);
    }

    fn notification(&mut self, name: &str, text: &str, attention: bool) {
        let title: String = name.chars().filter(|c| !c.is_control()).take(128).collect();
        let body: String = text
            .chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .take(1024)
            .collect();
        if !body.trim().is_empty() {
            let _ = self.messages.try_send((title, body, attention));
        }
    }
}

async fn run(mut state: watch::Receiver<bool>, mut rx: mpsc::Receiver<(String, String, bool)>) {
    let mut held = None;
    let reason = Catalog::bundled("System").tr(53).into_owned();
    loop {
        tokio::select! {
            biased;
            changed = state.changed() => {
                if changed.is_err() { break; }
                let active = *state.borrow_and_update();
                if !active {
                    release(held.take()).await;
                } else if held.is_none() && let Some(bus) = connect().await
                    && let Some(lock) = inhibit(&bus, &reason).await {
                    held = Some((bus, lock));
                }
            }
            msg = rx.recv() => {
                let Some((title, body, attention)) = msg else { break };
                if let Some((bus, _)) = &held {
                    notify(bus, &title, &body, attention).await;
                } else if let Some(bus) = connect().await {
                    notify(&bus, &title, &body, attention).await;
                }
            }
        }
    }
    release(held).await;
}

async fn connect() -> Option<Connection> {
    let builder = Builder::session().method_timeout(TIMEOUT);
    tokio::time::timeout(TIMEOUT, builder.build())
        .await
        .ok()?
        .ok()
}

enum Inhibitor {
    Portal(OwnedObjectPath),
    ScreenSaver(u32),
}

async fn inhibit(bus: &Connection, reason: &str) -> Option<Inhibitor> {
    // Inhibit automatic suspend (4) and idle blanking (8) during playback.
    let options = HashMap::from([("reason", Variant::new(reason))]);
    if let Ok(msg) = bus
        .call_method(
            Some(PORTAL),
            DESKTOP,
            Some("org.freedesktop.portal.Inhibit"),
            "Inhibit",
            &("", 4u32 | 8, options),
        )
        .await
        && let Ok(path) = msg.body().deserialize::<OwnedObjectPath>()
    {
        return Some(Inhibitor::Portal(path));
    }
    let msg = bus
        .call_method(
            Some(SAVER),
            "/org/freedesktop/ScreenSaver",
            Some(SAVER),
            "Inhibit",
            &(crate::CHANNEL.display_name(), reason),
        )
        .await
        .ok()?;
    msg.body().deserialize().ok().map(Inhibitor::ScreenSaver)
}

async fn release(held: Option<(Connection, Inhibitor)>) {
    let Some((bus, lock)) = held else { return };
    match lock {
        Inhibitor::Portal(path) => {
            let _ = bus
                .call_method(
                    Some(PORTAL),
                    path.as_str(),
                    Some("org.freedesktop.portal.Request"),
                    "Close",
                    &(),
                )
                .await;
        }
        Inhibitor::ScreenSaver(cookie) => {
            let _ = bus
                .call_method(
                    Some(SAVER),
                    "/org/freedesktop/ScreenSaver",
                    Some(SAVER),
                    "UnInhibit",
                    &(cookie,),
                )
                .await;
        }
    }
}

async fn notify(bus: &Connection, title: &str, body: &str, attention: bool) {
    let mut contents =
        HashMap::from([("title", Variant::new(title)), ("body", Variant::new(body))]);
    if attention {
        contents.insert("sound", Variant::new("default"));
        contents.insert("priority", Variant::new("high"));
    }
    let id = if attention { "attention" } else { "chat" };
    // Replacing the previous chat notification avoids flooding the desktop.
    if bus
        .call_method(
            Some(PORTAL),
            DESKTOP,
            Some("org.freedesktop.portal.Notification"),
            "AddNotification",
            &(id, contents),
        )
        .await
        .is_ok()
    {
        return;
    }
    // The freedesktop service may interpret arbitrary incoming text as markup.
    let escaped = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut hints = HashMap::from([("desktop-entry", Variant::new(crate::APP_ID))]);
    if attention {
        hints.insert("sound-name", Variant::new("message-new-instant"));
    }
    let _ = bus
        .call_method(
            Some(NOTIFICATIONS),
            "/org/freedesktop/Notifications",
            Some(NOTIFICATIONS),
            "Notify",
            &(
                crate::CHANNEL.display_name(),
                0u32,
                crate::APP_ID,
                title,
                escaped,
                Vec::<&str>::new(),
                hints,
                5000i32,
            ),
        )
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_flood_does_not_delay_pause() {
        let (playback, mut state) = watch::channel(false);
        let (messages, mut rx) = mpsc::channel(1);
        let mut desktop = Desktop {
            playback,
            messages,
            active: false,
        };
        desktop.playing(true);
        assert!(*state.borrow_and_update());
        desktop.playing(true);
        assert!(!state.has_changed().unwrap());
        desktop.notify("a\0\nb", " \n");
        desktop.notify("a\0\nb", "chat\0 message");
        desktop.notify("a", "second");
        desktop.playing(false);
        assert!(!*state.borrow());
        assert_eq!(
            rx.try_recv().unwrap(),
            ("ab".into(), "chat message".into(), false)
        );
        desktop.attention("a", "ping");
        assert_eq!(rx.try_recv().unwrap(), ("a".into(), "ping".into(), true));
        assert!(rx.try_recv().is_err());
    }
}
