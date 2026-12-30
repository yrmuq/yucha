// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later
//! Syncplay room client. All network work runs on a private thread. The host owns the player.
//! Report periodic player observations with [Command::Playback]. Send [Command::Seek] and
//! [Command::Pause] only for local user actions, never to acknowledge a [PlayerAction].

#![forbid(unsafe_code)]

mod clock;
mod media;
mod network;
pub mod playlist;
mod protocol;
mod runtime;
pub mod watched;

pub use media::{Media, Privacy, Youtube};
pub use network::proxy_tunnel;
pub use runtime::Client;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Syncplay compatibility version advertised by the native room client.
pub const PROTOCOL_VERSION: &str = "1.7.7";

/// Password-bearing types intentionally have no Debug or Serialize implementation.
#[derive(Clone, PartialEq, Eq)]
pub struct Login {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub room: String,
    pub password: String,
    pub proxy: Option<Proxy>,
    pub tls: Tls,
    /// Optional PEM trust bundle in place of the built-in Mozilla roots.
    pub ca_file: Option<PathBuf>,
}

impl Login {
    pub fn new(
        host: impl Into<String>,
        username: impl Into<String>,
        room: impl Into<String>,
    ) -> Self {
        Self {
            host: host.into(),
            port: 8999,
            username: username.into(),
            room: room.into(),
            password: String::new(),
            proxy: None,
            tls: Tls::Prefer,
            ca_file: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tls {
    Off,
    #[default]
    Prefer,
    Require,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyKind {
    Socks5,
    Http,
    Https,
    /// The selected proxy is unavailable. Never try the server directly.
    Blocked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unpause {
    Always,
    IfReady,
    #[default]
    IfOthersReady,
    IfMinUsersReady,
}

/// Settings apply immediately, including when a room is already connected.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub pause_on_leave: bool,
    pub ready_at_start: bool,
    pub unpause: Unpause,
    pub autoplay: bool,
    pub min_users: usize,
    pub autoplay_delay: u32,
    pub require_same_files: bool,
    pub shared_playlists: bool,
    pub chat: bool,
    pub filename_privacy: Privacy,
    pub filesize_privacy: Privacy,
    pub offset: f64,
    pub slow_on_desync: bool,
    pub rewind_on_desync: bool,
    pub fastforward_on_desync: bool,
    pub dont_slow_down_with_me: bool,
    pub slow_threshold: f64,
    pub rewind_threshold: f64,
    pub fastforward_threshold: f64,
    pub reconnect_retries: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            pause_on_leave: true,
            ready_at_start: false,
            unpause: Unpause::IfOthersReady,
            autoplay: false,
            min_users: 2,
            autoplay_delay: 3,
            require_same_files: true,
            shared_playlists: true,
            chat: true,
            filename_privacy: Privacy::Raw,
            filesize_privacy: Privacy::Raw,
            offset: 0.0,
            slow_on_desync: true,
            rewind_on_desync: true,
            fastforward_on_desync: true,
            dont_slow_down_with_me: false,
            slow_threshold: 1.5,
            rewind_threshold: 4.0,
            fastforward_threshold: 5.0,
            reconnect_retries: 999,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Playback {
    pub position: f64,
    pub paused: bool,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            position: 0.0,
            paused: true,
        }
    }
}

#[derive(Clone)]
pub enum Command {
    Connect(Login),
    Reconnect,
    Disconnect,
    Update(Options),
    Room(String),
    List,
    Chat(String),
    Nudge(String),
    Ready(bool),
    ToggleReady,
    SetOtherReady {
        username: String,
        ready: bool,
    },
    CreateRoom(String),
    Identify(String),
    /// Pass the original media identity, never an extractor's signed playback URL.
    Media(Option<Media>),
    Playback(Playback),
    Seek(f64),
    UndoSeek,
    Pause(bool),
    Share(String),
    Playlist(Vec<String>),
    Index(usize),
    UndoPlaylist,
    Shuffle {
        remaining_only: bool,
    },
    /// Called once on EOF for hosts using the shared queue.
    Advance {
        repeat_one: bool,
        repeat_all: bool,
        remove_watched: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct User {
    pub username: String,
    pub room: String,
    pub controller: bool,
    pub ready: Option<bool>,
    pub file: Option<Media>,
    pub features: serde_json::Value,
}

impl User {
    pub fn can_control(&self) -> bool {
        self.controller || !protocol::controlled(&self.room)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Features {
    pub nudge: bool,
    pub chat: bool,
    pub shared_playlists: bool,
    pub readiness: bool,
    pub set_others_readiness: bool,
    pub managed_rooms: bool,
    pub persistent_rooms: bool,
    pub isolate_rooms: bool,
    pub max_chat_length: usize,
    pub max_username_length: usize,
    pub max_room_length: usize,
    pub max_filename_length: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlayerAction {
    Seek(f64),
    Pause(bool),
    Speed(f64),
}

/// RoomCreated carries a secret. Do not write it to logs or to a public history.
#[derive(Clone, PartialEq)]
pub enum Event {
    Connecting {
        attempt: u32,
    },
    Connected {
        username: String,
        room: String,
        version: String,
        features: Features,
        encrypted: bool,
    },
    Disconnected,
    Motd(String),
    Nudge(String),
    Chat {
        user: String,
        text: String,
    },
    Room(String),
    /// Current room, with the local user first.
    Users(Vec<User>),
    /// All rooms visible to this connection, including empty persistent rooms.
    Rooms(std::collections::BTreeMap<String, Vec<User>>),
    Ready {
        user: String,
        ready: Option<bool>,
        set_by: Option<String>,
        manual: bool,
    },
    RoomCreated {
        room: String,
        password: String,
    },
    Controller {
        room: String,
        user: String,
        success: bool,
    },
    Playlist {
        files: Vec<String>,
        user: Option<String>,
    },
    /// A remote selection is a request. Validate trust and local search roots before opening.
    Index {
        index: Option<usize>,
        user: Option<String>,
        reset_position: bool,
    },
    Shared {
        user: String,
        url: String,
    },
    ShareResult {
        url: String,
        sent: bool,
    },
    Player(PlayerAction),
    State {
        playback: Playback,
        user: Option<String>,
        seek: bool,
        rtt: f64,
    },
    Countdown(Option<u32>),
    Error {
        code: u16,
        detail: String,
        fatal: bool,
    },
}

impl Event {
    fn error(code: u16, detail: impl Into<String>) -> Self {
        Self::Error {
            code,
            detail: detail.into(),
            fatal: false,
        }
    }
}

#[cfg(test)]
mod tests;
