// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{protocol::Session, *};
use serde_json::{Value, json};

fn joined(version: &str, features: Value) -> Session {
    let mut session = Session::default();
    session.hello(&Login::new("localhost", "A", "r"), false);
    session.receive(json!({"Hello":{"username":"A","room":{"name":"r"},"realversion":version,"features":features}})).unwrap();
    session.events.clear();
    session.outgoing.clear();
    session
}

fn watching() -> Session {
    let mut session = joined("1.7.7", json!({}));
    session.command(Command::Media(Some(Media::new("file.mkv", 1000, 300.0))));
    session.outgoing.clear();
    session
}

#[test]
fn managed_room_password_never_leaks_into_public_room_or_hello() {
    let mut login = Login::new("localhost", "A", "+r:123456789012:XX-234-567");
    login.password = "test".into();
    let mut session = Session::default();
    session.hello(&login, true);
    let hello = &session.outgoing[0]["Hello"];
    assert_eq!(hello["version"], "1.2.255");
    assert_eq!(hello["room"]["name"], "+r:123456789012");
    assert_eq!(hello["password"], "098f6bcd4621d373cade4e832627b4f6");
    assert!(!hello.to_string().contains("XX-234-567"));
    session
        .receive(
            json!({"Hello":{"username":"A","room":{"name":"+r:123456789012"},"version":"1.7.6"}}),
        )
        .unwrap();
    assert!(
        session
            .outgoing
            .iter()
            .any(|m| m["Set"]["controllerAuth"]["password"] == "XX-234-567")
    );
    session.outgoing.clear();
    session.command(Command::Seek(10.0));
    assert!(session.outgoing.is_empty());
}

#[test]
fn nudges_require_explicit_server_and_peer_support() {
    for supported in [false, true] {
        let mut s = joined(
            "1.7.7",
            if supported {
                json!({"yuchaNudge":true})
            } else {
                json!({})
            },
        );
        s.receive(json!({"List":{"r":{"B":{"features":{"yuchaNudge":true}},"C":{}}}}))
            .unwrap();
        s.events.clear();
        s.command(Command::Nudge("C".into()));
        assert!(s.outgoing.is_empty());
        s.command(Command::Nudge("B".into()));
        s.receive(json!({"YuchaNudge":"B"})).unwrap();
        assert_eq!(s.outgoing.len(), usize::from(supported));
        assert_eq!(s.events.len(), usize::from(supported));
    }
}

#[test]
fn old_servers_negotiate_only_supported_features() {
    let mut legacy = joined("1.2.255", json!({}));
    legacy.command(Command::Chat("hello".into()));
    legacy.command(Command::Ready(true));
    legacy.command(Command::Playlist(vec!["episode.mkv".into()]));
    assert!(legacy.outgoing.is_empty());
    let mut custom = joined(
        "1.7.7",
        json!({"maxChatMessageLength":3,"sharedPlaylists":false}),
    );
    custom.command(Command::Chat("Пр\nи\rвет".into()));
    assert_eq!(custom.outgoing, vec![json!({"Chat":"При"})]);
    let mut fallback = joined("1.7.6", json!({"sharedPlaylists":false}));
    fallback.command(Command::Share("https://youtu.be/abcdefghijk?t=42".into()));
    assert_eq!(
        fallback.outgoing[0]["Chat"],
        "https://www.youtube.com/watch?v=abcdefghijk"
    );
}

#[test]
fn pre_login_messages_are_deferred_and_dummy_users_hidden() {
    let mut session = Session::default();
    session.hello(&Login::new("localhost", "A", "r"), false);
    session
        .receive(json!({"Set":{"playlistChange":{"user":"B","files":["episode.mkv"]}}}))
        .unwrap();
    assert!(session.events.is_empty());
    session
        .receive(json!({"Hello":{"username":"A2","room":{"name":"r"},"version":"1.7.6"}}))
        .unwrap();
    assert!(matches!(session.events[0], Event::Connected { .. }));
    assert!(
        session
            .events
            .iter()
            .any(|event| matches!(event, Event::Playlist { .. }))
    );
    session
        .receive(
            json!({"List":{"r":{"B":{},"A2":{"isReady":true}},"empty":{" ":{}}, "other":{"C":{}}}}),
        )
        .unwrap();
    assert!(session.events.iter().any(
        |event| matches!(event,Event::Users(users) if users.len()==2 && users[0].username=="A2")
    ));
    assert!(session.events.iter().any(
        |event| matches!(event,Event::Rooms(rooms) if rooms.len()==3 && rooms["empty"].is_empty())
    ));
}

#[test]
fn private_file_identity_never_includes_path_or_extractor_url() {
    let mut file = Media::new("/home/user/Private/Film - 01.mkv", 12345, 100.0);
    let options = Options::default();
    let raw = file.wire(&options).unwrap();
    assert_eq!(raw["name"], "Film - 01.mkv");
    assert!(raw.get("path").is_none());
    let hidden = Options {
        filename_privacy: Privacy::Hidden,
        filesize_privacy: Privacy::Hidden,
        ..Options::default()
    };
    let hashed = Options {
        filename_privacy: Privacy::Hashed,
        filesize_privacy: Privacy::Hashed,
        ..Options::default()
    };
    let digest = file.wire(&hashed).unwrap();
    assert_eq!(digest["size"], "5994471abb01");
    assert_eq!(digest["name"].as_str().unwrap().len(), 12);
    let remote = Media::from_wire(&digest).unwrap();
    let raw = Media::from_wire(&raw).unwrap();
    assert!(raw.same_filename(&remote) && raw.same_media(&remote));
    assert!(raw.same_media(&Media::new("Different filename", 12345, 100.0)));
    file.name = "https://youtu.be/abcdefghijk?t=43".into();
    file.youtube = Some(Youtube {
        title: "Private\nTitle".into(),
        height: 720,
    });
    assert_eq!(
        file.wire(&options).unwrap()["name"],
        "https://www.youtube.com/watch?v=abcdefghijk"
    );
    assert_eq!(
        file.wire(&options).unwrap()["yucha_youtube"]["title"],
        "Private Title"
    );
    assert_eq!(
        file.wire(&hidden).unwrap(),
        json!({"name":"**Hidden filename**","size":0,"duration":100.0})
    );
    assert!(file.wire(&hashed).unwrap()["yucha_youtube"].is_null());
    for name in [
        "http://127.0.0.1:8080/stream/abc",
        "https://r1.googlevideo.com/videoplayback?sig=private",
        "https://@youtu.be/abcdefghijk",
        "https://youtu.be:443/abcdefghijk",
    ] {
        file.name = name.into();
        assert!(file.wire(&options).is_none());
    }
}

fn state(position: f64, paused: bool) -> Value {
    json!({"State":{"playstate":{"position":position,"paused":paused,"setBy":"B"},"ping":{"latencyCalculation":42.5}}})
}

#[test]
fn local_seek_suppresses_stale_state_until_ack_then_forced_state_wins() {
    let mut session = watching();
    session.receive(state(4.0, true)).unwrap();
    session.command(Command::Seek(10.0));
    session.command(Command::Seek(12.0));
    assert_eq!(
        session.outgoing.last().unwrap()["State"]["ignoringOnTheFly"]["client"],
        2
    );
    session.events.clear();
    let mut stale = state(5.0, false);
    stale["State"]["ignoringOnTheFly"] = json!({"client":1});
    session.receive(stale).unwrap();
    assert!(session.events.is_empty());
    assert!(session.outgoing.last().unwrap()["State"]["playstate"].is_null());
    let mut force = state(17.0, true);
    force["State"]["playstate"]["doSeek"] = json!(true);
    force["State"]["ignoringOnTheFly"] = json!({"server":5});
    session.receive(force).unwrap();
    assert!(
        session
            .events
            .contains(&Event::Player(PlayerAction::Seek(17.0)))
    );
    let reply = &session.outgoing.last().unwrap()["State"];
    assert_eq!(reply["ignoringOnTheFly"], json!({"server":5}));
    assert_eq!(reply["ping"]["latencyCalculation"], 42.5);
    assert_eq!(reply["playstate"]["position"], 17.0);
    assert!(reply["playstate"].get("doSeek").is_none());
}

#[test]
fn positive_offset_is_local_and_slowdown_restores_normal_speed() {
    let mut session = watching();
    session.command(Command::Update(Options {
        offset: 3.0,
        ..Options::default()
    }));
    session.receive(state(10.0, false)).unwrap();
    assert!(
        session
            .events
            .contains(&Event::Player(PlayerAction::Seek(13.0)))
    );
    session.command(Command::Playback(Playback {
        position: 15.5,
        paused: false,
    }));
    session.receive(state(10.0, false)).unwrap();
    assert!(
        session
            .events
            .contains(&Event::Player(PlayerAction::Speed(0.95)))
    );
    session.receive(state(12.5, false)).unwrap();
    assert!(
        session
            .events
            .contains(&Event::Player(PlayerAction::Speed(1.0)))
    );
    session.receive(state(2.0, true)).unwrap();
    assert_eq!(
        session.outgoing.last().unwrap()["State"]["playstate"]["position"],
        2.0
    );
}

#[test]
fn conditional_autoplay_and_pause_on_leave() {
    let mut session = watching();
    session.command(Command::Update(Options {
        autoplay: true,
        autoplay_delay: 0,
        ..Options::default()
    }));
    let file = json!({"name":"file.mkv","size":1000,"duration":300.0});
    session.receive(json!({"List":{"r":{"A":{"isReady":true,"file":file},"B":{"isReady":false,"file":file}}}})).unwrap();
    session.tick();
    assert!(
        !session
            .events
            .contains(&Event::Player(PlayerAction::Pause(false)))
    );
    session
        .receive(json!({"Set":{"ready":{"username":"B","isReady":true}}}))
        .unwrap();
    session.tick();
    assert!(
        session
            .events
            .contains(&Event::Player(PlayerAction::Pause(false)))
    );
    session
        .receive(json!({"Set":{"user":{"B":{"room":{"name":"r"},"event":{"left":true}}}}}))
        .unwrap();
    assert!(
        session
            .events
            .contains(&Event::Player(PlayerAction::Pause(true)))
    );
    assert!(session.outgoing.last().unwrap()["State"]["playstate"]["paused"] == true);
}

#[test]
fn playlist_edits_undo_and_remove_only_after_own_advance_echo() {
    let mut session = joined("1.7.6", json!({}));
    session.command(Command::Playlist(vec!["/tmp/a".into(), "b".into()]));
    session.command(Command::Playlist(vec!["a".into()]));
    session.command(Command::UndoPlaylist);
    assert_eq!(
        session.outgoing[4]["Set"]["playlistChange"]["files"],
        json!(["a", "b"])
    );
    session.outgoing.clear();
    session.command(Command::Advance {
        repeat_one: false,
        repeat_all: false,
        remove_watched: true,
    });
    assert_eq!(
        session.outgoing,
        vec![json!({"Set":{"playlistIndex":{"index":1}}})]
    );
    session
        .receive(json!({"Set":{"playlistIndex":{"user":"A","index":1}}}))
        .unwrap();
    assert_eq!(
        session.outgoing[1]["Set"]["playlistChange"]["files"],
        json!(["b"])
    );
}

#[test]
fn trusted_playlist_sources_exclude_untrusted_schemes_paths_and_hosts() {
    let patterns = vec!["youtube.com".into(), "*.example.org/media/".into()];
    assert!(playlist::trusted_url(
        "https://www.youtube.com/watch?v=abcdefghijk",
        &patterns,
        true
    ));
    assert!(playlist::trusted_url(
        "https://tv.example.org/media/first.mkv",
        &patterns,
        true
    ));
    for url in [
        "file:///tmp/file",
        "https://youtube.com.evil.example",
        "https://tv.example.org/private",
        "https://x.tv.example.org/media/a",
        "https://youtube.com@evil.example",
    ] {
        assert!(!playlist::trusted_url(url, &patterns, true));
    }
    assert!(!playlist::trusted_url(
        "file:///etc/hosts",
        &patterns,
        false
    ));
}

#[test]
fn older_playlist_echo_cannot_discard_latest_index() {
    let mut session = joined("1.7.6", json!({}));
    session.command(Command::Playlist(vec!["first.mkv".into()]));
    session.command(Command::Playlist(vec![
        "first.mkv".into(),
        "second.mkv".into(),
    ]));
    session
        .receive(json!({"Set":{"playlistChange":{"user":"A","files":["first.mkv"]}}}))
        .unwrap();
    session.command(Command::Index(1));
    assert_eq!(
        session.outgoing.last().unwrap()["Set"]["playlistIndex"]["index"],
        1
    );
}

const VIDEO: &str = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
const OTHER: &str = "https://www.youtube.com/watch?v=aqz-KE-bpkQ";

#[test]
fn new_youtube_video_does_not_inherit_the_previous_position() {
    for duration in [20., 900.] {
        let mut s = watching();
        s.receive(json!({"List":{"r":{"A":{}}}})).unwrap();
        s.receive(state(280., true)).unwrap();
        s.command(Command::Seek(295.));
        s.command(Command::Media(None));
        s.events.clear();
        s.outgoing.clear();
        s.command(Command::Media(Some(Media::new(VIDEO, 0, duration))));
        s.command(Command::UndoSeek);
        let mut late = state(295., true);
        late["State"]["playstate"]["setBy"] = json!("A");
        late["State"]["playstate"]["doSeek"] = json!(true);
        late["State"]["ignoringOnTheFly"] = json!({"server":3});
        s.receive(late).unwrap();
        assert!(!s.events.iter().any(|e| matches!(e, Event::Player(_))));
        let reply = &s.outgoing.last().unwrap()["State"];
        assert_eq!(reply["ignoringOnTheFly"]["server"], 3);
        assert_eq!(reply["playstate"]["position"], 0.);
        assert!(reply["playstate"]["doSeek"].is_null());
        s.command(Command::Seek(12.));
        assert!(s.events.contains(&Event::Player(PlayerAction::Seek(12.))));
    }
}

#[test]
fn youtube_joins_only_the_same_video_in_this_room() {
    let mut s = joined("1.7.7", json!({}));
    s.command(Command::Media(Some(Media::new(VIDEO, 0, 100.))));
    s.receive(state(200., true)).unwrap();
    assert!(s.outgoing.last().unwrap()["State"]["playstate"].is_null());
    s.receive(json!({"List":{"r":{"A":{"file":{"name":VIDEO}},"B":{"file":{"name":OTHER}}},"other":{"C":{"file":{"name":VIDEO}}}}})).unwrap();
    let mut late = state(210., false);
    late["State"]["playstate"]["doSeek"] = json!(true);
    late["State"]["ignoringOnTheFly"] = json!({"server":4});
    s.receive(late).unwrap();
    let reply = &s.outgoing.last().unwrap()["State"];
    assert_eq!(reply["ignoringOnTheFly"]["server"], 4);
    assert_eq!(reply["ping"]["latencyCalculation"], 42.5);
    assert!(reply["playstate"].is_null());
    s.receive(json!({"Set":{"user":{"B":{"file":{"name":"https://youtu.be/aqz-KE-bpKQ?t=2","yucha_youtube":{"height":480}}}}}})).unwrap();
    assert!(!s.events.iter().any(|e| matches!(e, Event::Player(_))));
    s.receive(state(35., false)).unwrap();
    assert!(s.events.contains(&Event::Player(PlayerAction::Seek(35.))));
    assert!(
        s.events
            .contains(&Event::Player(PlayerAction::Pause(false)))
    );
    s.events.clear();
    let mut hd = Media::new(VIDEO, 0, 100.);
    hd.youtube = Some(Youtube {
        height: 1080,
        ..Default::default()
    });
    s.command(Command::Media(Some(hd)));
    assert!(s.events.is_empty());
    let mut seek = state(70., true);
    seek["State"]["playstate"]["doSeek"] = json!(true);
    s.receive(seek).unwrap();
    assert!(s.events.contains(&Event::Player(PlayerAction::Seek(70.))));
    assert!(s.events.contains(&Event::Player(PlayerAction::Pause(true))));
}

#[test]
fn youtube_opens_at_the_position_of_an_existing_viewer() {
    let mut s = joined("1.7.7", json!({}));
    s.receive(json!({"List":{"r":{"B":{"file":{"name":VIDEO}}}}}))
        .unwrap();
    s.receive(state(37., true)).unwrap();
    s.command(Command::Media(Some(Media::new(VIDEO, 0, 80.))));
    assert!(s.events.contains(&Event::Player(PlayerAction::Seek(37.))));
}

#[test]
fn joining_rejoining_and_switching_rooms_never_open_the_saved_playlist() {
    let mut guest = Session::default();
    let video = "https://www.youtube.com/watch?v=abcdefghijk";
    let login = Login::new("localhost", "A", "r");
    let stored =
        json!({"Set":{"playlistChange":{"user":"B","files":[format!("{video}#yucha-share=27")]}}});
    for fresh in [true, false] {
        guest.reset(fresh);
        guest.hello(&login, false);
        guest.receive(stored.clone()).unwrap();
        guest
            .receive(json!({"Hello":{"username":"A","room":{"name":"r"},"version":"1.7.7"}}))
            .unwrap();
        guest.receive(stored.clone()).unwrap();
        assert!(
            !guest
                .events
                .iter()
                .any(|e| matches!(e, Event::Shared { .. }))
        );
        assert!(
            guest
                .events
                .iter()
                .any(|e| matches!(e,Event::Playlist{files,..} if files==&[video]))
        );
    }
    guest.command(Command::Room("another".into()));
    guest.receive(stored).unwrap();
    guest
        .receive(json!({"Set":{"playlistChange":{"user":"B","files":["episode",video]}}}))
        .unwrap();
    guest
        .receive(json!({"Set":{"playlistChange":{"user":"B","files":[video,"episode"]}}}))
        .unwrap();
    assert!(
        !guest
            .events
            .iter()
            .any(|e| matches!(e, Event::Shared { .. }))
    );
}

#[test]
fn a_new_share_can_resend_the_current_video_without_replaying_old_clicks() {
    let mut alice = joined("1.7.7", json!({}));
    let mut bob = joined("1.7.7", json!({}));
    let url = "https://www.youtube.com/watch?v=abcdefghijk";
    bob.receive(json!({"Set":{"playlistChange":{"user":"B","files":[url]}}}))
        .unwrap();
    for _ in 0..2 {
        alice.command(Command::Share(url.into()));
        let mut packet = alice.outgoing.remove(0);
        alice.outgoing.clear();
        packet["Set"]["playlistChange"]["user"] = json!("B");
        bob.events.clear();
        bob.receive(packet.clone()).unwrap();
        bob.receive(packet).unwrap();
        assert_eq!(
            bob.events
                .iter()
                .filter(|e| matches!(e, Event::Shared{user,url:link} if user=="B" && link==url))
                .count(),
            1
        );
    }
    bob.receive(json!({"Set":{"playlistChange":{"user":"B","files":["https://example.com/not-youtube#yucha-share=1"]}}})).unwrap();
    assert_eq!(
        bob.events
            .iter()
            .filter(|e| matches!(e, Event::Shared { .. }))
            .count(),
        1
    );
}

#[test]
fn restored_playlists_from_current_clients_are_not_share_clicks() {
    let url = "https://www.youtube.com/watch?v=abcdefghijk";
    for (marker, has_details, expected) in [
        (true, true, false),
        (false, false, false),
        (false, true, true),
    ] {
        let mut guest = joined("1.7.7", json!({}));
        let info = if has_details {
            json!({"title":"Sample","height":720})
        } else {
            json!({})
        };
        guest
            .receive(json!({"List":{"r":{"B":{
                "features":{"yuchaShare":marker},
                "file":{"name":url, "yucha_youtube":info}
            }}}}))
            .unwrap();
        guest
            .receive(json!({"Set":{"playlistChange":{"user":null,"files":[]}}}))
            .unwrap();
        guest
            .receive(json!({"Set":{"playlistChange":{"user":"B","files":[url]}}}))
            .unwrap();
        assert_eq!(
            guest
                .events
                .iter()
                .any(|e| matches!(e, Event::Shared { .. })),
            expected
        );
    }
}
