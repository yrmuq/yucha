// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::{HashMap, VecDeque},
    fs, io,
    path::Path,
    time::{Duration, Instant},
};
use syncplay_client::{Client, Command, Event, User};
use yucha_core::{config::Settings, i18n::Catalog, player::clock, room::Room};

pub const NOTICE: Duration = Duration::from_secs(5);
pub const READY: Duration = Duration::from_secs(2);
pub const FADE: Duration = Duration::from_millis(200);

#[derive(Clone)]
pub struct Message {
    pub name: String,
    pub text: String,
    pub icon: &'static str,
    pub at: Instant,
}

#[derive(Default)]
pub struct Session {
    pub client: Option<Client>,
    pub connected: bool,
    pub connecting: bool,
    pub name: String,
    pub room: String,
    pub users: Vec<User>,
    pub ready_since: HashMap<String, Instant>,
    pub chat: VecDeque<Message>,
    pub notices: VecDeque<Message>,
    pub readiness: bool,
    changes: Room,
    paused: Option<bool>,
}

fn direct_allowed(path: &Path) -> bool {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice::<serde_json::Value>(&data)
            .is_ok_and(|v| v.is_object() && (v["enabled"] != true || v["routeSyncplay"] != true)),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

impl Session {
    pub fn connect(&mut self, data: &Settings, dir: &Path, lang: &Catalog) {
        let Some(login) = data.room_login(None) else {
            self.warn(lang, 46);
            return;
        };
        if !direct_allowed(&dir.join("proxy.json")) {
            self.warn(lang, 9124);
            return;
        }
        let Ok(client) = Client::new() else {
            self.warn(lang, 166);
            return;
        };
        self.client = Some(client);
        self.connecting = true;
        self.send(Command::Update(data.sync_options()), lang);
        self.send(Command::Connect(login), lang);
    }
    pub fn send(&mut self, cmd: Command, lang: &Catalog) {
        if let Some(client) = &self.client
            && client.send(cmd).is_err()
        {
            self.warn(lang, 9123);
        }
    }
    pub fn say(&mut self, name: &str, text: String, icon: &'static str) {
        if self.notices.len() >= 6 {
            self.notices.pop_front();
        }
        self.notices.push_back(Message {
            name: name.into(),
            text,
            icon,
            at: Instant::now(),
        });
    }
    pub fn warn(&mut self, lang: &Catalog, id: u32) {
        self.say("", format!("{} · YUCHA-{id}", lang.tr(id)), "info");
    }
    pub fn ready(&self) -> bool {
        !self.readiness
            || self
                .users
                .iter()
                .any(|u| u.username == self.name && u.ready == Some(true))
    }
    pub fn changed(&mut self, event: Event, lang: &Catalog) {
        match event {
            Event::Connecting { .. } => self.connecting = true,
            Event::Connected {
                username,
                room,
                encrypted,
                features,
                ..
            } => {
                self.connecting = false;
                self.connected = true;
                self.name = username;
                self.room = room;
                self.readiness = features.readiness;
                if !encrypted {
                    self.say("", lang.tr(9127).into_owned(), "info");
                }
            }
            Event::Disconnected => {
                self.connected = false;
                self.connecting = false;
                self.paused = None;
                self.users.clear();
                self.changes = Room::default();
                self.ready_since.clear();
            }
            Event::Room(room) => {
                if self.room != room {
                    self.users.clear();
                    self.chat.clear();
                    self.notices.clear();
                    self.ready_since.clear();
                    self.changes = Room::default();
                    self.room = room;
                }
            }
            Event::Users(users) => {
                let updates = self.changes.update(
                    &self.name,
                    users
                        .iter()
                        .map(|u| (u.username.as_str(), u.ready == Some(true))),
                );
                if let Some(note) = updates.join_notice(lang) {
                    self.say("", note, "users");
                }
                if updates.alone_on_entry {
                    self.say("", lang.tr(110).into_owned(), "users");
                }
                self.ready_since.retain(|n, _| {
                    users
                        .iter()
                        .any(|u| &u.username == n && u.ready == Some(true))
                });
                for u in &users {
                    if u.ready == Some(true) {
                        self.ready_since
                            .entry(u.username.clone())
                            .or_insert_with(Instant::now);
                    }
                }
                self.users = users;
            }
            Event::Chat { user, text } => {
                self.say(&user, text, "");
                if self.chat.len() >= 200 {
                    self.chat.pop_front();
                }
                self.chat.push_back(self.notices.back().unwrap().clone());
            }
            Event::State {
                user,
                playback,
                seek,
                ..
            } => {
                let changed = self
                    .paused
                    .replace(playback.paused)
                    .is_some_and(|p| p != playback.paused);
                if let Some(name) = user
                    && name != self.name
                {
                    if seek {
                        self.say(&name, clock(playback.position), "seek");
                    } else if changed {
                        self.playback_note(&name, playback.paused, playback.position, lang);
                    }
                }
            }
            Event::Error { code, .. } => {
                self.say(
                    "",
                    format!(
                        "{} · YUCHA-{code}",
                        lang.tr(if self.connected { 9123 } else { 8 })
                    ),
                    "info",
                );
            }
            _ => {}
        }
    }
    pub fn playback_note(&mut self, name: &str, paused: bool, position: f64, lang: &Catalog) {
        if paused {
            self.say(name, lang.trf(9110, &[&clock(position)]), "pause");
        } else {
            self.say(name, lang.tr(9111).into_owned(), "play");
        }
    }
    pub fn mismatch(&self) -> bool {
        let mut files = self.users.iter().filter_map(|u| u.file.as_ref());
        files
            .next()
            .is_some_and(|a| files.any(|b| !a.same_media(b)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syncplay_client::Media;
    #[test]
    fn unrelated_updates_do_not_restart_the_ready_timer() {
        let mut s = Session::default();
        let lang = Catalog::bundled("Russian");
        let a = User {
            username: "A".into(),
            ready: Some(true),
            file: Some(Media::new("one", 42, 35.)),
            ..Default::default()
        };
        let mut b = User {
            username: "B".into(),
            ready: Some(false),
            file: Some(Media::new("two", 42, 35.)),
            ..Default::default()
        };
        s.changed(Event::Users(vec![a.clone(), b.clone()]), &lang);
        let at = s.ready_since["A"];
        assert!(!s.mismatch());
        b.file.as_mut().unwrap().size += 1;
        s.changed(Event::Users(vec![a, b]), &lang);
        assert!(s.mismatch());
        assert_eq!(s.ready_since["A"], at);
        s.changed(Event::Disconnected, &lang);
        assert!(s.ready_since.is_empty() && s.users.is_empty());
    }
    #[test]
    fn a_required_proxy_must_never_turn_into_a_direct_connection() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("proxy.json");
        assert!(direct_allowed(&path));
        fs::write(&path, br#"{"enabled":true,"routeSyncplay":true}"#).unwrap();
        assert!(!direct_allowed(&path));
        fs::write(&path, b"{").unwrap();
        assert!(!direct_allowed(&path));
    }
}
