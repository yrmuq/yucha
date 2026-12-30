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
    pub born: Instant,
    pub at: Instant,
}

#[derive(Default)]
pub struct RoomOutcome {
    pub start_playback: bool,
    pub join_notice: Option<String>,
    pub connected_now: bool,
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
            let now = Instant::now();
            self.history(Message {
                name: name.into(),
                text,
                icon: "info",
                born: now,
                at: now,
            });
        }
    }

    pub fn say(&mut self, name: &str, text: String, icon: &'static str) {
        if text.trim().is_empty() {
            return;
        }
        let now = Instant::now();
        let message = Message {
            name: name.into(),
            text,
            icon,
            born: now,
            at: now,
        };
        self.history(message.clone());
        if self.notices.len() >= 6 {
            self.notices.pop_front();
        }
        self.notices.push_back(message);
    }

    /// Update the newest visible seek toast instead of stacking rapid seeks.
    pub fn say_seek(&mut self, name: &str, text: String) {
        if text.trim().is_empty() {
            return;
        }
        let now = Instant::now();
        let message = Message {
            name: name.into(),
            text: text.clone(),
            icon: "seek",
            born: now,
            at: now,
        };
        self.history(message.clone());
        if let Some(last) = self.notices.back_mut()
            && last.icon == "seek"
            && now.saturating_duration_since(last.at) < NOTICE
        {
            last.name = name.into();
            last.text = text;
            last.at = now;
            return;
        }
        if self.notices.len() >= 6 {
            self.notices.pop_front();
        }
        self.notices.push_back(message);
    }

    pub fn note_local_pause(&mut self, paused: bool) {
        self.paused = Some(paused);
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
    pub fn changed(&mut self, event: Event, lang: &Catalog) -> RoomOutcome {
        let mut outcome = RoomOutcome::default();
        match event {
            Event::Connecting { .. } => self.connecting = true,
            Event::Connected {
                username,
                room,
                encrypted,
                features,
                ..
            } => {
                outcome.connected_now = !self.connected;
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
                    self.say("", note.clone(), "users");
                    outcome.join_notice = Some(note);
                }
                if updates.alone_on_entry {
                    self.say("", lang.tr(110).into_owned(), "users");
                }
                outcome.start_playback = updates.start_playback;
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
                        self.say_seek(&name, lang.trf(9604, &[&clock(playback.position)]));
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
        outcome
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

    #[test]
    fn rapid_seek_toasts_replace_in_place_without_resetting_born() {
        let mut s = Session::default();
        s.say_seek("A", "0:10 → 0:15".into());
        assert_eq!(s.notices.len(), 1);
        let born = s.notices[0].born;
        std::thread::sleep(Duration::from_millis(5));
        s.say_seek("A", "0:15 → 0:20".into());
        assert_eq!(s.notices.len(), 1);
        assert_eq!(s.notices[0].text, "0:15 → 0:20");
        assert_eq!(s.notices[0].born, born);
        assert!(s.notices[0].at >= born);
        assert_eq!(s.chat.len(), 2);

        s.say("A", "hello".into(), "");
        s.say_seek("A", "0:20 → 0:25".into());
        assert_eq!(s.notices.len(), 3);
    }

    #[test]
    fn room_outcome_signals_autoplay_on_all_ready_and_join_notices() {
        let lang = Catalog::bundled("English");
        let mut s = Session {
            name: "Me".into(),
            ..Default::default()
        };
        let me_unready = User {
            username: "Me".into(),
            ready: Some(false),
            ..Default::default()
        };
        let out = s.changed(Event::Users(vec![me_unready]), &lang);
        assert!(!out.start_playback);
        assert!(out.join_notice.is_none());

        let me_ready = User {
            username: "Me".into(),
            ready: Some(true),
            ..Default::default()
        };
        let out = s.changed(Event::Users(vec![me_ready.clone()]), &lang);
        assert!(out.start_playback);

        let friend_unready = User {
            username: "Friend".into(),
            ready: Some(false),
            ..Default::default()
        };
        let out = s.changed(Event::Users(vec![me_ready.clone(), friend_unready]), &lang);
        assert!(!out.start_playback);
        assert_eq!(out.join_notice.as_deref(), Some("Friend joined"));

        // Departure must not trigger autoplay even if remaining user is ready.
        let out = s.changed(Event::Users(vec![me_ready]), &lang);
        assert!(!out.start_playback);
    }
}
