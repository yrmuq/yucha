// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::{HashMap, VecDeque},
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
    pub nudge: bool,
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

impl Session {
    pub fn connect(
        &mut self,
        data: &Settings,
        proxy: Option<syncplay_client::Proxy>,
        lang: &Catalog,
    ) {
        let Some(login) = data.room_login(proxy) else {
            self.warn(lang, 46);
            return;
        };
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
    fn history(&mut self, message: Message) {
        if self.chat.len() >= 300 {
            self.chat.pop_front();
        }
        self.chat.push_back(message);
    }

    fn status(&mut self, name: &str, text: String) {
        if !text.trim().is_empty() {
            self.history(Message {
                name: name.into(),
                text,
                icon: "info",
                at: Instant::now(),
            });
        }
    }

    pub fn say(&mut self, name: &str, text: String, icon: &'static str) {
        if text.trim().is_empty() {
            return;
        }
        let message = Message {
            name: name.into(),
            text,
            icon,
            at: Instant::now(),
        };
        self.history(message.clone());
        if self.notices.len() >= 6 {
            self.notices.pop_front();
        }
        self.notices.push_back(message);
    }

    fn enter_room(&mut self, room: String, lang: &Catalog) {
        if self.room != room {
            self.users.clear();
            self.chat.clear();
            self.notices.clear();
            self.ready_since.clear();
            self.changes = Room::default();
            self.paused = None;
            self.room = room;
        }
        self.status("", lang.trf(9605, &[&self.room]));
    }

    pub fn warn(&mut self, lang: &Catalog, id: u32) {
        self.say("", format!("{} (YUCHA-{id})", lang.tr(id)), "info");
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
                self.nudge = features.nudge;
                self.name = username;
                self.enter_room(room, lang);
                self.readiness = features.readiness;
                if !encrypted {
                    self.say("", lang.tr(9127).into_owned(), "info");
                }
            }
            Event::Disconnected => {
                if self.connected {
                    self.status("", lang.tr(9606).into_owned());
                }
                self.connected = false;
                self.nudge = false;
                self.connecting = false;
                self.paused = None;
                self.users.clear();
                self.changes = Room::default();
                self.ready_since.clear();
            }
            Event::Room(room) if room != self.room => self.enter_room(room, lang),
            Event::Motd(text) => self.status(&lang.tr(9609), text),
            Event::Ready {
                user,
                ready: Some(ready),
                manual: true,
                ..
            } if self
                .users
                .iter()
                .any(|u| u.username == user && u.ready != Some(ready)) =>
            {
                self.status(&user, lang.tr(if ready { 87 } else { 88 }).into_owned());
            }
            Event::Countdown(Some(left)) if left > 0 => {
                self.status("", lang.trf(9608, &[&left.to_string()]))
            }
            Event::Users(users) => {
                let current: std::collections::HashSet<_> =
                    users.iter().map(|u| u.username.as_str()).collect();
                let departed: Vec<_> = self
                    .users
                    .iter()
                    .filter(|u| u.username != self.name && !current.contains(u.username.as_str()))
                    .map(|u| u.username.clone())
                    .collect();
                for name in departed {
                    self.say("", lang.trf(9603, &[&name]), "users");
                }
                for u in &users {
                    if let Some(file) = &u.file
                        && self
                            .users
                            .iter()
                            .find(|old| old.username == u.username)
                            .and_then(|old| old.file.as_ref())
                            .is_none_or(|old| {
                                old.name != file.name
                                    || old.youtube.as_ref().map(|y| &y.title)
                                        != file.youtube.as_ref().map(|y| &y.title)
                            })
                    {
                        let title = file
                            .youtube
                            .as_ref()
                            .map(|yt| yt.title.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&file.name);
                        if !title.is_empty() {
                            self.status(&u.username, lang.trf(9607, &[title]));
                        }
                    }
                }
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
            Event::Chat { user, text } => self.say(&user, text, ""),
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
                        self.say(&name, lang.trf(9604, &[&clock(playback.position)]), "seek");
                    } else if changed {
                        self.playback_note(&name, playback.paused, playback.position, lang);
                    }
                }
            }
            Event::Error { code, .. } => {
                self.say(
                    "",
                    format!(
                        "{} (YUCHA-{code})",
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
    fn history_keeps_room_notices_and_each_chat_message_once() {
        let lang = Catalog::bundled("English");
        let mut s = Session::default();
        let person = User {
            username: "Guest".into(),
            ready: Some(false),
            ..Default::default()
        };
        s.changed(Event::Users(vec![person]), &lang);
        s.changed(
            Event::Ready {
                user: "Guest".into(),
                ready: Some(true),
                set_by: None,
                manual: true,
            },
            &lang,
        );
        s.changed(
            Event::Chat {
                user: "Guest".into(),
                text: "message".into(),
            },
            &lang,
        );
        s.changed(Event::Users(vec![]), &lang);
        assert!(s.chat.iter().any(|m| m.text == "Ready"));
        assert!(s.chat.iter().any(|m| m.text.contains("left the room")));
        assert_eq!(s.chat.iter().filter(|m| m.text == "message").count(), 1);
        for i in 0..305 {
            s.say("", i.to_string(), "info");
        }
        assert_eq!(s.chat.len(), 300);
        assert_eq!(s.notices.len(), 6);
        assert_eq!(s.chat.front().unwrap().text, "5");
        s.changed(Event::Room("new".into()), &lang);
        assert_eq!(s.chat.len(), 1);
        assert!(s.notices.is_empty());
    }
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
}
