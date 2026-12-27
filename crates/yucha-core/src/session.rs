// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Boundaries between desktop settings, the room and the embedded player.

use crate::{
    config::Settings,
    player::Action,
    playlist::{Playlist, video_url},
};
use syncplay_client::{Event, Login, Media, Options, PlayerAction, Proxy, Youtube};

impl Settings {
    /// A failed configured proxy must be passed as ProxyKind::Blocked, never as direct.
    pub fn room_login(&self, proxy: Option<Proxy>) -> Option<Login> {
        let c = &self.connection;
        if !c.configured() {
            return None;
        }
        let mut login = Login::new(c.host.trim(), c.name.trim(), c.room.trim());
        login.port = c.port;
        login.password.clone_from(&c.password);
        login.proxy = proxy;
        Some(login)
    }

    pub fn sync_options(&self) -> Options {
        Options {
            fastforward_on_desync: self.appearance.fastforward_on_desync,
            slow_on_desync: self.appearance.slow_on_desync,
            ..Options::default()
        }
    }
}

impl Playlist {
    /// Build the room identity from the original entry, independent of the selected stream.
    pub fn room_media(&self, size: u64, duration: f64, height: u16) -> Option<Media> {
        let entry = self.current()?;
        if !duration.is_finite() || duration <= 0.0 {
            return None;
        }
        if let Some(url) = video_url(&entry.path) {
            let mut media = Media::new(url, 0, duration);
            media.youtube = Some(Youtube {
                title: if entry.name == entry.path {
                    String::new()
                } else {
                    entry.name.clone()
                },
                height,
            });
            Some(media)
        } else {
            Some(Media::new(entry.name.clone(), size, duration))
        }
    }

    /// Apply these corrections locally, without sending a second seek or pause back to the room.
    pub fn room_action(&mut self, event: &Event) -> Option<Action> {
        match event {
            Event::Shared { url, .. } => self.add_shared(url),
            Event::Player(action) if self.current().is_some() => Some(match action {
                PlayerAction::Seek(position) => Action::SeekAbsolute(*position),
                PlayerAction::Pause(paused) => Action::SetPaused(*paused),
                PlayerAction::Speed(speed) => Action::SetSpeed(*speed),
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syncplay_client::ProxyKind;

    #[test]
    fn room_settings_preserve_login_and_routing() {
        assert!(Settings::default().room_login(None).is_none());
        let settings = Settings::from_json(br#"{
            "connection":{"host":" host ","port":9001,"name":" me ","room":" room ","password":" a "},
            "appearance":{"fastforwardOnDesync":false,"slowOnDesync":false}
        }"#).unwrap();
        let proxy = Proxy {
            kind: ProxyKind::Blocked,
            host: String::new(),
            port: 0,
            username: String::new(),
            password: String::new(),
        };
        let login = settings.room_login(Some(proxy)).unwrap();
        assert_eq!(login.host, "host");
        assert_eq!(login.port, 9001);
        assert_eq!(login.username, "me");
        assert_eq!(login.room, "room");
        assert_eq!(login.password, " a ");
        assert_eq!(login.proxy.unwrap().kind, ProxyKind::Blocked);
        let options = settings.sync_options();
        assert!(
            options.pause_on_leave && !options.slow_on_desync && !options.fastforward_on_desync
        );
    }

    #[test]
    fn received_links_do_not_interrupt_or_expose_local_files() {
        let mut playlist = Playlist::default();
        let share = |url: &str| Event::Shared {
            user: "Bob".into(),
            url: url.into(),
        };
        assert_eq!(
            playlist.room_action(&share("file:///private/movie.mkv")),
            None
        );
        assert_eq!(
            playlist.room_action(&share("http://127.0.0.1/s/example")),
            None
        );
        assert!(playlist.entries().is_empty());
        playlist.add(["/private/movie.mkv"]);
        assert_eq!(
            playlist.room_action(&share("https://youtu.be/aqz-KE-bpKQ?t=25")),
            None
        );
        assert_eq!(
            playlist.room_media(1000, 60., 1080),
            Some(Media::new("movie.mkv", 1000, 60.))
        );
        assert_eq!(playlist.entries().len(), 2);
        assert_eq!(
            playlist.room_action(&Event::Player(PlayerAction::Speed(0.95))),
            Some(Action::SetSpeed(0.95))
        );
    }

    #[test]
    fn viewers_can_play_the_same_video_at_different_qualities() {
        let mut playlist = Playlist::default();
        let url = "https://youtu.be/aqz-KE-bpKQ?t=20";
        let action = playlist.room_action(&Event::Shared {
            user: "Bob".into(),
            url: url.into(),
        });
        assert!(matches!(action, Some(Action::Load { paused: true, .. })));
        playlist.rename_video(url, "Test");
        let a = playlist.room_media(1, 60., 2160).unwrap();
        let b = playlist.room_media(2, 59.9, 720).unwrap();
        assert!(a.same_media(&b));
        assert_eq!(a.name, "https://www.youtube.com/watch?v=aqz-KE-bpKQ");
        assert_eq!(a.size, 0);
        assert_eq!(a.youtube.unwrap().title, "Test");
    }
}
