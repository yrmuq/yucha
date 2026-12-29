// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    Command, Event, Features, Login, Media, Options, PlayerAction, Unpause, User,
    clock::{Clock, SyncMode},
    media::{public_name, video_url},
    network::Failure,
    playlist::{self, Queue},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

pub(crate) fn controlled(name: &str) -> bool {
    name.starts_with('+')
        && name.rsplit_once(':').is_some_and(|(_, hash)| {
            hash.len() == 12 && hash.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}

fn split_room(room: &str) -> (&str, Option<&str>) {
    if let Some((name, password)) = room.rsplit_once(':')
        && controlled(name)
    {
        (name, Some(password))
    } else {
        (room, None)
    }
}

fn auth_password(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_ascii_uppercase()
}

fn generated_password() -> String {
    let a = rand::random_range(b'A'..=b'Z') as char;
    let b = rand::random_range(b'A'..=b'Z') as char;
    format!(
        "{a}{b}-{:03}-{:03}",
        rand::random_range(0..1000),
        rand::random_range(0..1000)
    )
}

impl Features {
    fn negotiate(version: &str, values: &Value) -> Self {
        let mut parts = version
            .split('.')
            .map(|s| s.parse::<u32>().unwrap_or_default());
        let ver = (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        );
        let flag = |name: &str, default: bool| values[name].as_bool().unwrap_or(default);
        let limit = |name: &str, default: usize| {
            values[name]
                .as_u64()
                .map_or(default, |n| n.min(16_000) as usize)
        };
        Self {
            nudge: flag("yuchaNudge", false),
            chat: flag("chat", ver >= (1, 5, 0)),
            shared_playlists: flag("sharedPlaylists", ver >= (1, 4, 0)),
            readiness: flag("readiness", ver >= (1, 3, 0)),
            set_others_readiness: flag("setOthersReadiness", ver >= (1, 7, 2)),
            managed_rooms: flag("managedRooms", ver >= (1, 3, 0)),
            persistent_rooms: flag("persistentRooms", false),
            isolate_rooms: flag("isolateRooms", false),
            max_chat_length: limit("maxChatMessageLength", 50),
            max_username_length: limit("maxUsernameLength", 16),
            max_room_length: limit("maxRoomNameLength", 35),
            max_filename_length: limit("maxFilenameLength", 250),
        }
    }
}

impl Default for Features {
    fn default() -> Self {
        Self::negotiate("", &Value::Null)
    }
}

#[derive(Default)]
pub(crate) struct Session {
    pub options: Options,
    pub logged: bool,
    pub events: Vec<Event>,
    pub outgoing: Vec<Value>,
    pub room: String,
    username: String,
    encrypted: bool,
    pending: Vec<Value>,
    server: Features,
    users: BTreeMap<String, User>,
    rooms: BTreeSet<String>,
    passwords: BTreeMap<String, String>,
    creating: Option<String>,
    ready: Option<bool>,
    file: Option<Media>,
    clock: Clock,
    starting_video: bool,
    queue: Queue,
    countdown: Option<(Instant, u32)>,
}

impl Session {
    fn features(&self) -> Value {
        json!({"yuchaNudge":true, "yuchaShare":true, "sharedPlaylists":self.options.shared_playlists,"chat":self.options.chat,
            "uiMode":"GUI","featureList":true,"readiness":true,"managedRooms":true,
            "persistentRooms":true,"setOthersReadiness":true})
    }

    pub fn reset(&mut self, fresh: bool) {
        self.outgoing.clear();
        self.pending.clear();
        self.users.clear();
        self.rooms.clear();
        self.creating = None;
        self.countdown = None;
        self.starting_video = false;
        self.clock.reset(&mut self.events);
        if self.logged {
            if self.options.pause_on_leave && self.file.is_some() {
                self.clock.pause(true);
                self.events.push(Event::Player(PlayerAction::Pause(true)));
            }
            self.events.push(Event::Disconnected);
        }
        self.logged = false;
        if fresh {
            self.room.clear();
            self.passwords.clear();
            self.queue = Queue::default();
            self.ready = None;
        } else {
            self.queue.restore = !self.queue.files.is_empty() && self.can_control();
            self.queue.had_index = false;
            self.queue.received_playlist = false;
            self.queue.awaiting_echo = false;
        }
    }

    pub fn hello(&mut self, login: &Login, encrypted: bool) {
        self.encrypted = encrypted;
        self.username = login.username.trim().into();
        if self.room.is_empty() {
            self.remember_room(login.room.trim());
        }
        let mut hello = json!({"username":self.username,"room":{"name":self.room},
            "version":"1.2.255","realversion":crate::PROTOCOL_VERSION,"features":self.features()});
        if !login.password.is_empty() {
            // Syncplay's legacy server password field is the hexadecimal MD5 of its UTF-8 bytes.
            hello["password"] = json!(format!("{:x}", md5::compute(login.password.as_bytes())));
        }
        self.outgoing.push(json!({"Hello":hello}));
    }

    fn remember_room(&mut self, raw: &str) {
        let (room, password) = split_room(raw);
        if let Some(password) = password {
            self.passwords.insert(room.into(), auth_password(password));
        }
        self.room = room.to_owned();
    }

    fn identify(&mut self) {
        if self.server.managed_rooms
            && controlled(&self.room)
            && let Some(password) = self.passwords.get(&self.room)
        {
            self.outgoing
                .push(json!({"Set":{"controllerAuth":{"room":self.room,"password":password}}}));
        }
    }

    fn room(&mut self, raw: &str) {
        if raw.trim().is_empty() {
            self.events.push(Event::error(46, "Room name is empty"));
            return;
        }
        let old = self.room.clone();
        self.remember_room(raw.trim());
        if self.room != old {
            self.queue = Queue::default();
            self.starting_video = false;
            self.clock.reset(&mut self.events);
            self.countdown = None;
            if let Some(me) = self.users.get_mut(&self.username) {
                me.room.clone_from(&self.room);
                me.controller = false;
            }
            self.events.push(Event::Room(self.room.clone()));
        }
        self.outgoing
            .push(json!({"Set":{"room":{"name":self.room}}}));
        self.identify();
        self.list();
    }

    fn list(&mut self) {
        self.outgoing.push(json!({"List":null}));
    }

    fn send_media(&mut self) {
        let file = self
            .file
            .as_ref()
            .and_then(|f| f.wire(&self.options))
            .unwrap_or_else(|| json!({"name":"","size":0,"duration":0}));
        self.outgoing.push(json!({"Set":{"file":file}}));
        self.list();
    }

    fn joined(&mut self, hello: &Value) -> Result<(), Failure> {
        let malformed = || Failure::fatal(305, "Incomplete Syncplay greeting");
        let username = text(&hello["username"])
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(malformed)?;
        let room = text(&hello["room"]["name"])
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(malformed)?;
        let version = text(&hello["realversion"])
            .or_else(|| text(&hello["version"]))
            .ok_or_else(malformed)?;
        self.server = Features::negotiate(&version, &hello["features"]);
        self.username.clone_from(&username);
        if room != self.room {
            self.queue = Queue::default();
        }
        self.room.clone_from(&room);
        self.logged = true;
        self.events.push(Event::Connected {
            username,
            room,
            version,
            features: self.server.clone(),
            encrypted: self.encrypted,
        });
        if let Some(motd) = text(&hello["motd"]).filter(|s| !s.is_empty()) {
            self.events.push(Event::Motd(motd));
        }
        let ready = self.ready.unwrap_or(self.options.ready_at_start);
        self.ready = Some(ready);
        if self.server.readiness {
            self.send_ready(ready, false, None);
        }
        self.identify();
        if self.file.is_some() {
            self.send_media();
        } else {
            self.list();
        }
        Ok(())
    }

    pub fn receive(&mut self, packet: Value) -> Result<(), Failure> {
        if let Some(message) = packet["Error"]["message"].as_str() {
            return Err(Failure::fatal(
                306,
                message.chars().take(1000).collect::<String>(),
            ));
        }
        if packet.get("Hello").is_some() {
            if self.logged {
                return Err(Failure::fatal(305, "Second Syncplay greeting"));
            }
            self.joined(&packet["Hello"])?;
            for msg in std::mem::take(&mut self.pending) {
                self.dispatch(&msg);
            }
        } else if !self.logged {
            // The original server sends Set and List messages while adding the watcher, before Hello.
            if self.pending.len() >= 64 || packet.to_string().len() > 65_536 {
                return Err(Failure::fatal(305, "Excess data before login"));
            }
            self.pending.push(packet);
            return Ok(());
        }
        self.dispatch(&packet);
        Ok(())
    }

    fn dispatch(&mut self, msg: &Value) {
        if let Some(list) = msg["List"].as_object() {
            self.users.clear();
            self.rooms.clear();
            for (room, people) in list {
                self.rooms.insert(room.clone());
                let Some(people) = people.as_object() else {
                    continue;
                };
                for (name, data) in people {
                    // Space-only names are placeholders for empty persistent rooms.
                    if name.trim().is_empty() {
                        continue;
                    }
                    let ready = data["isReady"].as_bool();
                    if name == &self.username {
                        self.ready = ready;
                    }
                    self.users.insert(
                        name.clone(),
                        User {
                            username: name.clone(),
                            room: room.clone(),
                            controller: data["controller"].as_bool().unwrap_or(false),
                            ready,
                            file: Media::from_wire(&data["file"]),
                            features: data["features"].clone(),
                        },
                    );
                }
            }
            self.publish_users();
        }
        if let Some(set) = msg.get("Set") {
            self.settings(set);
        }
        if self.options.chat
            && let (Some(user), Some(message)) = (
                text(&msg["Chat"]["username"]),
                text(&msg["Chat"]["message"]),
            )
        {
            self.events.push(Event::Chat {
                user,
                text: message,
            });
        }
        if self.server.nudge
            && let Some(from) = text(&msg["YuchaNudge"])
            && from != self.username
            && self.users.get(&from).is_some_and(|u| u.room == self.room)
        {
            self.events.push(Event::Nudge(from));
        }
        if let Some(state) = msg.get("State") {
            let mode = self.sync_mode(state);
            if matches!(mode, SyncMode::Follow) {
                self.starting_video = false;
            }
            let response = self.clock.receive(
                state,
                &self.username,
                mode,
                self.can_control(),
                &self.options,
                &mut self.events,
            );
            self.outgoing.push(response);
        }
    }

    fn peers_with_media(&self) -> impl Iterator<Item = (&str, &Media)> {
        self.users
            .values()
            .filter(|u| u.room == self.room && u.username != self.username)
            .filter_map(|u| Some((u.username.as_str(), u.file.as_ref()?)))
    }

    fn sync_mode(&self, state: &Value) -> SyncMode {
        // Syncplay sends a room time without a media ID. Bind it to the sender's current file.
        let by = state["playstate"]["setBy"].as_str();
        let mut peers = self.peers_with_media();
        let source = if let Some(name) = by {
            peers.find(|(user, _)| *user == name)
        } else {
            peers
                .next()
                .filter(|(_, file)| peers.all(|(_, other)| other.name == file.name))
        };
        let Some(file) = &self.file else {
            return SyncMode::Observe(source.and_then(|(_, f)| video_url(&f.name)));
        };
        let Some(video) = video_url(&file.name) else {
            return SyncMode::Follow;
        };
        if source.is_some_and(|(_, f)| f.name == video) {
            return SyncMode::Follow;
        }
        if self.current_user().is_some_and(User::can_control)
            && self.peers_with_media().all(|(_, f)| f.name == video)
        {
            SyncMode::Publish
        } else {
            SyncMode::Wait
        }
    }

    fn current_user(&self) -> Option<&User> {
        self.users
            .get(&self.username)
            .filter(|me| me.room == self.room)
    }

    fn can_control(&self) -> bool {
        !controlled(&self.room) || self.current_user().is_some_and(|me| me.controller)
    }

    fn publish_users(&mut self) {
        // The first viewer establishes a fresh room time once nobody is watching another file.
        if self.starting_video
            && let Some(file) = &self.file
            && let Some(me) = self.current_user()
            && me.can_control()
            && me.file.as_ref().is_some_and(|f| f.same_media(file))
            && self.peers_with_media().all(|(_, f)| f.same_media(file))
        {
            self.starting_video = false;
            self.outgoing.push(self.clock.change(&self.options, true));
        }
        let mut rooms: BTreeMap<String, Vec<User>> = self
            .rooms
            .iter()
            .map(|name| (name.clone(), Vec::new()))
            .collect();
        for user in self.users.values() {
            rooms
                .entry(user.room.clone())
                .or_default()
                .push(user.clone());
        }
        let mut users = rooms.get(&self.room).cloned().unwrap_or_default();
        users.sort_by_key(|u| (u.username != self.username, !u.controller));
        self.events.push(Event::Users(users));
        self.events.push(Event::Rooms(rooms));
    }

    fn user_changes(&mut self, changes: &serde_json::Map<String, Value>) {
        for (name, data) in changes {
            let room = text(&data["room"]["name"]).unwrap_or_else(|| self.room.clone());
            let left = data["event"].get("left").is_some();
            let was_here = self.users.get(name).is_some_and(|u| u.room == self.room);
            if name != &self.username
                && was_here
                && (left || room != self.room)
                && self.options.pause_on_leave
            {
                self.pause_on_leave();
            }
            if left {
                self.users.remove(name);
                continue;
            }
            let user = self.users.entry(name.clone()).or_insert_with(|| User {
                username: name.clone(),
                ..User::default()
            });
            if user.room != room {
                user.controller = false;
            }
            user.room = room.clone();
            if name == &self.username && self.room != room {
                self.queue = Queue::default();
                self.room = room;
                self.events.push(Event::Room(self.room.clone()));
            }
            if let Some(features) = data["event"].get("features") {
                user.features = features.clone();
            }
            if let Some(file) = data.get("file") {
                user.file = Media::from_wire(file);
            }
        }
        self.publish_users();
    }

    fn settings(&mut self, set: &Value) {
        if let Some(room) = text(&set["room"]["name"])
            && room != self.room
        {
            self.queue = Queue::default();
            self.room = room.clone();
            self.events.push(Event::Room(room));
        }
        if let Some(changes) = set["user"].as_object() {
            self.user_changes(changes);
        }
        if let Some(name) = text(&set["features"]["username"])
            && let Some(user) = self.users.get_mut(&name)
        {
            user.features = set["features"]["features"].clone();
            self.publish_users();
        }
        let ready = &set["ready"];
        if let Some(user) = text(&ready["username"]) {
            let value = ready["isReady"].as_bool();
            if user == self.username {
                self.ready = value;
            }
            let entry = self.users.entry(user.clone()).or_insert_with(|| User {
                username: user.clone(),
                room: self.room.clone(),
                ..User::default()
            });
            entry.ready = value;
            self.events.push(Event::Ready {
                user,
                ready: value,
                set_by: text(&ready["setBy"]),
                manual: ready["manuallyInitiated"].as_bool().unwrap_or(true),
            });
            self.publish_users();
        }
        let auth = &set["controllerAuth"];
        if let (Some(user), Some(room), Some(success)) = (
            text(&auth["user"]),
            text(&auth["room"]),
            auth["success"].as_bool(),
        ) {
            if success
                && let Some(entry) = self.users.get_mut(&user)
                && entry.room == room
            {
                entry.controller = true;
                self.publish_users();
            } else if !success && user == self.username {
                self.passwords.remove(&room);
            }
            self.events.push(Event::Controller {
                room,
                user,
                success,
            });
        }
        let created = &set["newControlledRoom"];
        if let (Some(room), Some(password)) =
            (text(&created["roomName"]), text(&created["password"]))
            && controlled(&room)
            && self.creating.as_ref() == Some(&password)
        {
            self.creating = None;
            self.passwords.insert(room.clone(), password.clone());
            self.events.push(Event::RoomCreated {
                room: room.clone(),
                password,
            });
            self.room(&room);
        }
        self.playlist_messages(set);
    }

    fn playlists(&self) -> bool {
        self.server.shared_playlists && self.options.shared_playlists
    }

    fn playlist_messages(&mut self, set: &Value) {
        if !self.playlists() {
            return;
        }
        let change = &set["playlistChange"];
        if let Some(values) = change["files"].as_array() {
            let Some(mut files) = values.iter().map(text).collect::<Option<Vec<_>>>() else {
                return;
            };
            let user = text(&change["user"]);
            // Syncplay sends the saved playlist with its previous author's name on every join.
            let live = std::mem::replace(&mut self.queue.received_playlist, true);
            let share = files.last_mut().and_then(|last| {
                let (url, token) = last.split_once("#yucha-share=")?;
                let token = token.parse::<u64>().ok()?;
                if video_url(url).as_deref() != Some(url) {
                    return None;
                }
                last.truncate(url.len());
                Some(token)
            });
            let repeated = share.is_some() && share == self.queue.last_share;
            if share.is_some() {
                self.queue.last_share = share;
            }
            // An earlier change may echo after the next local edit but before its index command.
            if self.queue.awaiting_echo
                && user.as_ref() == Some(&self.username)
                && self.queue.files != files
            {
                return;
            }
            self.queue.awaiting_echo = false;
            let restore = std::mem::take(&mut self.queue.restore);
            if restore && user.is_none() && files.is_empty() && self.can_control() {
                self.send_queue(self.queue.files.clone(), self.queue.index);
                return;
            }
            if files.len() > 250 || files.iter().map(String::len).sum::<usize>() > 40_000 {
                return;
            }
            if live
                && !repeated
                && let Some(sender) = &user
                && !sender.is_empty()
                && sender != &self.username
                && let Some(url) = files.last().and_then(|s| video_url(s))
            {
                // Older clients send a single link or append their currently playing video.
                let legacy = share.is_none()
                    && files.last() == Some(&url)
                    && (files.len() == 1 || files[..files.len() - 1] == self.queue.files)
                    && !self.queue.files.contains(&url)
                    && self.users.get(sender).is_some_and(|peer| {
                        peer.room == self.room
                            && peer.features["yuchaShare"] != true
                            && peer.file.as_ref().is_some_and(|media| {
                                media.name == url
                                    && media.youtube.as_ref().is_some_and(|info| {
                                        info.height > 0 || !info.title.is_empty()
                                    })
                            })
                    });
                if share.is_some() || legacy {
                    self.events.push(Event::Shared {
                        user: sender.clone(),
                        url,
                    });
                }
            }
            self.queue.replace(files.clone());
            self.events.push(Event::Playlist { files, user });
        }
        if let Some(selection) = set.get("playlistIndex") {
            let user = text(&selection["user"]);
            let index = selection["index"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok());
            let reset_position = self.queue.had_index && self.queue.index != index;
            let remove = self
                .queue
                .confirm(index, user.as_ref() == Some(&self.username));
            self.events.push(Event::Index {
                index: self.queue.index,
                user,
                reset_position,
            });
            if let Some(files) = remove
                && self.can_control()
            {
                self.send_queue(files, None);
            }
        }
    }

    fn send_index(&mut self, index: usize) {
        self.outgoing
            .push(json!({"Set":{"playlistIndex":{"index":index}}}));
    }

    fn send_queue(&mut self, files: Vec<String>, index: Option<usize>) -> bool {
        let Some(files) = playlist::checked(files) else {
            self.events
                .push(Event::error(307, "Invalid or oversized shared playlist"));
            return false;
        };
        self.publish_playlist(files, index, false)
    }

    fn publish_playlist(
        &mut self,
        files: Vec<String>,
        index: Option<usize>,
        sharing: bool,
    ) -> bool {
        let mut wire = files.clone();
        if sharing && let Some(last) = wire.last_mut() {
            // A new click must work even when this URL is already last in the room snapshot.
            let token = rand::random::<u64>();
            last.push_str(&format!("#yucha-share={token}"));
            self.queue.last_share = Some(token);
        }
        self.queue.replace(files);
        self.queue.awaiting_echo = true;
        self.outgoing
            .push(json!({"Set":{"playlistChange":{"files":wire}}}));
        if let Some(index) = index
            .or(self.queue.index)
            .filter(|i| *i < self.queue.files.len())
        {
            self.send_index(index);
        }
        true
    }

    fn send_ready(&mut self, ready: bool, manual: bool, user: Option<String>) {
        let mut payload = json!({"isReady":ready,"manuallyInitiated":manual});
        if let Some(name) = user {
            payload["username"] = json!(name);
        }
        self.outgoing.push(json!({"Set":{"ready":payload}}));
    }

    fn chat(&mut self, message: String) -> bool {
        if !self.options.chat || !self.server.chat {
            return false;
        }
        let line: String = message
            .chars()
            .filter(|c| !matches!(c, '\n' | '\r'))
            .take(self.server.max_chat_length)
            .collect();
        if line.is_empty() || line.len() > 16_000 {
            return false;
        }
        self.outgoing.push(json!({"Chat":line}));
        true
    }
    fn pause_on_leave(&mut self) {
        self.countdown = None;
        if self.file.is_some() && !self.clock.current().paused {
            self.clock.pause(true);
            self.events.push(Event::Player(PlayerAction::Pause(true)));
            if self.can_control() {
                self.outgoing.push(self.clock.change(&self.options, false));
            }
        }
    }

    fn others_ready(&self, same_files: bool) -> bool {
        self.users
            .values()
            .filter(|u| u.room == self.room && u.username != self.username)
            .all(|u| {
                (u.file.is_none() || u.ready != Some(false))
                    && (!same_files
                        || self
                            .file
                            .as_ref()
                            .zip(u.file.as_ref())
                            .is_some_and(|(mine, theirs)| mine.same_filename(theirs)))
            })
    }

    fn enough_people(&self) -> bool {
        self.users.values().filter(|u| u.room == self.room).count() >= self.options.min_users.max(1)
    }

    fn can_start(&self) -> bool {
        !self.server.readiness
            || self.ready == Some(true)
            || match self.options.unpause {
                Unpause::Always => true,
                Unpause::IfReady => false,
                Unpause::IfOthersReady => self.others_ready(false),
                Unpause::IfMinUsersReady => self.others_ready(false) && self.enough_people(),
            }
    }

    fn pause(&mut self, paused: bool) {
        if !self.can_control() || (!paused && !self.can_start()) {
            self.clock
                .match_global(self.options.offset, &mut self.events);
            if self.server.readiness {
                self.send_ready(!paused, true, None);
            }
            return;
        }
        self.clock.pause(paused);
        self.events.push(Event::Player(PlayerAction::Pause(paused)));
        if self.server.readiness && self.ready == Some(paused) {
            self.send_ready(!paused, false, None);
        }
        self.outgoing.push(self.clock.change(&self.options, false));
    }

    fn seek(&mut self, position: f64) {
        if !position.is_finite() {
            return;
        }
        if !self.can_control() {
            self.clock
                .match_global(self.options.offset, &mut self.events);
            return;
        }
        self.clock.seek(position);
        self.events
            .push(Event::Player(PlayerAction::Seek(position.max(0.0))));
        self.outgoing.push(self.clock.change(&self.options, true));
    }

    pub fn tick(&mut self) {
        let start = self.logged
            && self.server.readiness
            && self.can_control()
            && self.options.autoplay
            && self.clock.current().paused
            && self.file.is_some()
            && self.ready == Some(true)
            && self.enough_people()
            && self.others_ready(self.options.require_same_files);
        if !start {
            if self.countdown.take().is_some() {
                self.events.push(Event::Countdown(None));
            }
            return;
        }
        let delay = self.options.autoplay_delay.min(3600);
        let (deadline, previous) = self
            .countdown
            .get_or_insert_with(|| (Instant::now() + Duration::from_secs(delay as u64), u32::MAX));
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
            .ceil() as u32;
        if left != *previous {
            *previous = left;
            self.events.push(Event::Countdown(Some(left)));
        }
        if left == 0 {
            self.countdown = None;
            self.pause(false);
            self.events.push(Event::Countdown(None));
        }
    }

    fn share(&mut self, raw: String) {
        let Some(url) = public_name(&raw).filter(|url| url.contains("://")) else {
            self.events.push(Event::error(307, "Invalid shared URL"));
            return;
        };
        let sent = if !self.logged {
            false
        } else if self.playlists() && self.can_control() {
            let mut files = self.queue.files.clone();
            if files.last() != Some(&url) {
                files.push(url.clone());
            }
            if video_url(&url).is_some() {
                playlist::checked(files)
                    .is_some_and(|files| self.publish_playlist(files, None, true))
            } else {
                self.send_queue(files, None)
            }
        } else if url.chars().count() <= self.server.max_chat_length {
            self.chat(url.clone())
        } else {
            false
        };
        self.events.push(Event::ShareResult { url, sent });
    }

    fn update(&mut self, options: Options) {
        if ![
            options.offset,
            options.slow_threshold,
            options.rewind_threshold,
            options.fastforward_threshold,
        ]
        .iter()
        .all(|n| n.is_finite())
        {
            self.events
                .push(Event::error(308, "Invalid synchronization threshold"));
            return;
        }
        let old = std::mem::replace(&mut self.options, options);
        if !self.logged {
            return;
        }
        if self.options.offset != old.offset && self.file.is_some() {
            self.clock
                .match_global(self.options.offset, &mut self.events);
        }
        if self.options.filename_privacy != old.filename_privacy
            || self.options.filesize_privacy != old.filesize_privacy
        {
            self.send_media();
        }
        if self.options.chat != old.chat || self.options.shared_playlists != old.shared_playlists {
            self.outgoing
                .push(json!({"Set":{"features":self.features()}}));
        }
    }

    pub fn command(&mut self, command: Command) {
        match command {
            Command::Update(options) => self.update(options),
            Command::Playback(state) => self.clock.observe(state),
            Command::Media(media) => {
                let changed =
                    self.file.as_ref().map(|m| &m.name) != media.as_ref().map(|m| &m.name);
                self.file = media;
                if changed {
                    self.starting_video = false;
                    if let Some(video) = self.file.as_ref().and_then(|f| video_url(&f.name)) {
                        let shared = self.peers_with_media().any(|(_, f)| f.name == video);
                        self.starting_video =
                            !shared && self.current_user().is_some_and(User::can_control);
                        self.clock
                            .start_video(shared.then_some(video.as_str()), &mut self.events);
                    }
                }
                if self.logged {
                    self.send_media();
                    if changed && self.file.is_some() {
                        self.clock
                            .match_global(self.options.offset, &mut self.events);
                        if self.playlists()
                            && self.can_control()
                            && let Some(name) =
                                self.file.as_ref().and_then(|f| public_name(&f.name))
                            && let Some(index) = self.queue.files.iter().position(|f| *f == name)
                            && self.queue.index != Some(index)
                        {
                            self.send_index(index);
                        }
                    }
                }
            }
            Command::Share(url) => self.share(url),
            _ if !self.logged => self.events.push(Event::error(204, "No active room")),
            Command::Room(room) => self.room(&room),
            Command::List => self.list(),
            Command::Nudge(target) => {
                if self.server.nudge
                    && target != self.username
                    && self
                        .users
                        .get(&target)
                        .is_some_and(|u| u.room == self.room && u.features["yuchaNudge"] == true)
                {
                    self.outgoing.push(json!({"YuchaNudge":target}));
                }
            }
            Command::Chat(message) => {
                if !self.chat(message) {
                    self.events.push(Event::error(309, "Chat is unavailable"));
                }
            }
            Command::ToggleReady if self.server.readiness => {
                self.send_ready(self.ready != Some(true), true, None)
            }
            Command::Ready(ready) if self.server.readiness => self.send_ready(ready, true, None),
            Command::SetOtherReady { username, ready }
                if self.server.readiness
                    && self.server.set_others_readiness
                    && self.can_control() =>
            {
                self.send_ready(ready, true, Some(username));
            }
            Command::CreateRoom(room)
                if self.server.managed_rooms && !room.trim().is_empty() && !controlled(&room) =>
            {
                let password = generated_password();
                self.creating = Some(password.clone());
                self.outgoing
                    .push(json!({"Set":{"controllerAuth":{"room":room,"password":password}}}));
            }
            Command::Identify(password) if self.server.managed_rooms && controlled(&self.room) => {
                self.passwords
                    .insert(self.room.clone(), auth_password(&password));
                self.identify();
            }
            Command::Pause(paused) => self.pause(paused),
            Command::Seek(position) => self.seek(position),
            Command::UndoSeek => {
                if let Some(position) = self.clock.undo() {
                    self.seek(position);
                }
            }
            _ if !self.playlists() || !self.can_control() => self.events.push(Event::error(
                310,
                "Action unavailable for this room or user",
            )),
            Command::Playlist(files) => {
                self.send_queue(files, None);
            }
            Command::Index(index) if index < self.queue.files.len() => self.send_index(index),
            Command::UndoPlaylist => {
                if let Some(files) = self.queue.previous.clone() {
                    self.send_queue(files, None);
                }
            }
            Command::Shuffle { remaining_only } => {
                let files = self.queue.shuffled(remaining_only);
                self.send_queue(files, (!remaining_only).then_some(0));
            }
            Command::Advance {
                repeat_one,
                repeat_all,
                remove_watched,
            } => {
                if let Some(index) = self.queue.advance(repeat_one, repeat_all, remove_watched) {
                    if self.queue.index == Some(index) {
                        self.seek(0.0);
                        self.pause(false);
                    } else {
                        self.send_index(index);
                    }
                }
            }
            _ => self.events.push(Event::error(
                310,
                "Action unavailable for this room or user",
            )),
        }
    }
}
