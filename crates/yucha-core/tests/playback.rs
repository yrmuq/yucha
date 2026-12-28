// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::{Duration, Instant};
use yucha_core::{
    i18n::Catalog,
    player::{Action, Key, Shortcuts, Timeline, clock},
    playlist::{Playlist, Repeat, video_url},
    room::{Changes, Room},
};

const WATCH: &str = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
const SHORT: &str = "https://youtu.be/jNQXAC9IVRw?t=30";

fn load(path: &str, paused: bool, advance: bool) -> Option<Action> {
    Some(Action::Load {
        path: path.into(),
        paused,
        advance,
    })
}

#[test]
fn only_watch_id_is_shared() {
    for link in [
        WATCH,
        SHORT,
        "http://www.youtube.com/shorts/jNQXAC9IVRw",
        "https://m.youtube.com/watch?v=jNQXAC9IVRw&time=1",
        "https://music.youtube.com/embed/jNQXAC9IVRw",
        "https://youtube.com/live/jNQXAC9IVRw",
    ] {
        assert_eq!(video_url(link).as_deref(), Some(WATCH));
    }
    let mut list = Playlist::default();
    for invalid in [
        "/tmp/local.mkv",
        "file:///tmp/local.mkv",
        "https://youtube.com.evil.test/watch?v=jNQXAC9IVRw",
        "https://www.youtube.com/playlist?list=example",
        "https://example.test@youtube.com/watch?v=jNQXAC9IVRw",
        "https://youtube.com:443/watch?v=jNQXAC9IVRw",
        "https://youtu.be/jNQXAC9IVRw/more",
        "https://youtube.com/watch?v=jNQXAC9IVR%",
        "https://stream.googlevideo.com/videoplayback?expire=1",
        "http://127.0.0.1:1234/stream",
    ] {
        assert_eq!(list.add_shared(invalid), None);
        assert!(list.entries().is_empty());
    }
    assert_eq!(list.add_shared(SHORT), load(WATCH, true, false));
    assert_eq!(list.share_url(false, true), None);
    assert_eq!(list.share_url(true, false), None);
    assert_eq!(list.share_url(true, true).as_deref(), Some(WATCH));
    assert_eq!(list.add_shared(WATCH), None);
    assert_eq!(list.entries().len(), 1);
    list.rename_video(SHORT, "   A   title\n");
    assert_eq!(list.current().unwrap().name, "A title");
    assert_eq!(list.share_url(true, true).as_deref(), Some(WATCH));
}

#[test]
fn first_batch_sorts_naturally_and_opens_paused_later_additions_do_not_interrupt() {
    let mut list = Playlist::default();
    let action = list.add(["movie10.mkv", "movie2.mkv", "2.mkv", "movie10.mkv"]);
    assert_eq!(action, load("2.mkv", true, false));
    assert_eq!(list.observe("unrelated.mkv", 120.0, false, false), None);
    assert_eq!(list.observe("/tmp/2.mkv", 0.0, false, false), None);
    assert_eq!(
        list.observe("/tmp/2.mkv", 120.0, false, false),
        Some(Action::SetPaused(true))
    );
    assert_eq!(list.add(["file:///tmp/Episode%201.mkv", "2.mkv"]), None);
    assert_eq!(list.add_shared(SHORT), None);
    assert_eq!(list.observe("/tmp/2.mkv", 120.0, false, false), None);
    assert_eq!(list.current().unwrap().path, "2.mkv");
    let names: Vec<_> = list.entries().iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        ["2.mkv", "movie2.mkv", "movie10.mkv", "Episode 1.mkv", WATCH]
    );
}

#[test]
fn moving_and_removing_items_keeps_the_correct_selection() {
    let mut list = Playlist::default();
    list.add(["a", "b", "c"]);
    list.move_before(0, 3);
    assert_eq!(list.current().unwrap().path, "a");
    list.move_before(2, 0);
    assert_eq!(list.select(1), load("b", false, false));
    list.move_before(2, 0);
    assert_eq!(list.current().unwrap().path, "b");
    list.move_before(0, usize::MAX);
    assert_eq!(list.remove(0), None);
    assert_eq!(list.current().unwrap().path, "b");
    assert_eq!(list.remove(0), load("c", false, false));
    assert_eq!(list.remove(0), Some(Action::Stop));
    assert!(list.current().is_none());
    assert_eq!(list.remove(42), None);
}

#[test]
fn upcoming_follows_reordering_and_repeat_without_selecting_anything() {
    let mut list = Playlist::default();
    assert!(list.upcoming().is_none());
    list.add(["a", "b", "c"]);
    assert_eq!(list.upcoming().unwrap().path, "b");
    list.move_before(2, 1);
    assert_eq!(list.upcoming().unwrap().path, "c");
    assert_eq!(list.current().unwrap().path, "a");
    list.cycle_repeat();
    assert!(list.upcoming().is_none());
    list.select(2);
    list.cycle_repeat();
    assert_eq!(list.upcoming().unwrap().path, "a");
    list.cycle_repeat();
    assert!(list.upcoming().is_none());
    list.remove(1);
    list.remove(0);
    list.cycle_repeat();
    list.cycle_repeat();
    assert!(list.upcoming().is_none());
}

#[test]
fn advance_and_repeat_ignore_duplicate_eof_and_stale_file_events() {
    let mut list = Playlist::default();
    list.add(["a", "b", "c"]);
    assert_eq!(list.observe("a", 100.0, true, false), None);
    list.observe("a", 100.0, false, false);
    assert_eq!(
        list.observe("a", 100.0, true, false),
        load("b", true, false)
    );
    assert_eq!(list.observe("a", 100.0, true, false), None);
    assert_eq!(
        list.observe("b", 100.0, false, false),
        Some(Action::SetPaused(true))
    );
    assert_eq!(list.observe("b", 100.0, true, true), load("c", false, true));
    list.observe("c", 100.0, false, false);
    assert_eq!(list.observe("c", 100.0, true, true), None);
    assert_eq!(list.cycle_repeat(), Repeat::One);
    list.observe("c", 100.0, false, false);
    assert_eq!(list.observe("c", 100.0, true, false), Some(Action::Restart));
    assert_eq!(list.observe("c", 100.0, true, false), None);
    assert_eq!(list.cycle_repeat(), Repeat::All);
    list.observe("c", 100.0, false, false);
    assert_eq!(
        list.observe("c", 100.0, true, false),
        load("a", false, true)
    );
    assert_eq!(list.cycle_repeat(), Repeat::Off);
}

#[test]
fn replay_and_user_toggle_do_not_restore_a_stale_pause_request() {
    let mut list = Playlist::default();
    list.add(["/media/movie.mkv"]);
    assert_eq!(list.toggle_pause("movie.mkv", false), Action::TogglePause);
    assert_eq!(list.observe("movie.mkv", 20.0, false, false), None);
    assert_eq!(list.toggle_pause("movie.mkv", true), Action::Restart);
    assert_eq!(
        Some(list.toggle_pause("/other/movie.mkv", false)),
        load("/media/movie.mkv", false, false)
    );
    list.load_failed();
    assert_eq!(list.observe("movie.mkv", 20.0, false, false), None);
}

#[test]
fn space_readies_first_and_physical_keys_respect_text_entry_and_auto_repeat() {
    let mut controls = Shortcuts::default();
    assert_eq!(controls.press(Key::Space, false), Some(Action::TogglePause));
    controls.connected = true;
    assert_eq!(
        controls.press(Key::Space, false),
        Some(Action::SetReady(true))
    );
    controls.ready = true;
    assert_eq!(controls.press(Key::Space, false), Some(Action::TogglePause));
    assert_eq!(controls.press(Key::Space, true), None);
    assert_eq!(
        controls.press(Key::Left, true),
        Some(Action::SeekRelative(-5.0))
    );
    for (code, action) in [
        (27, Action::CycleRepeat),
        (33, Action::TogglePip),
        (58, Action::ToggleMute),
    ] {
        let key = Key::from_xkb(code).unwrap();
        assert_eq!(controls.press(key, false), Some(action));
        assert_eq!(controls.press(key, true), None);
    }
    controls.typing = true;
    assert_eq!(controls.press(Key::Space, false), None);
    assert_eq!(controls.press(Key::Right, false), None);
    controls.typing = false;
    controls.modal = true;
    assert_eq!(controls.press(Key::P, false), None);
}

#[test]
fn paused_scrubs_seek_once_and_hiding_a_window_cancels_the_preview() {
    let mut timeline = Timeline::default();
    let now = Instant::now();
    let later = now + Duration::from_secs(2);
    timeline.observe(now, 10.0, 100.0, 1.5, false);
    assert_eq!(timeline.position(later), 13.0);
    timeline.preview(0.75);
    timeline.observe(later, 14.0, 100.0, 1.0, true);
    assert_eq!(timeline.position(later), 75.0);
    assert_eq!(timeline.release(later), Some(Action::SeekAbsolute(75.0)));
    assert_eq!(timeline.release(later), None);
    timeline.preview(0.2);
    timeline.cancel_preview();
    assert_eq!(timeline.release(later), None);
    assert_eq!(timeline.position(later + Duration::from_secs(1)), 75.0);
    assert_eq!(
        timeline.seek_by(later, 10.0),
        Some(Action::SeekRelative(10.0))
    );
    assert_eq!(timeline.position(later), 85.0);
    assert_eq!(
        timeline.buffered(&[(-5.0, 12.0), (80.0, 120.0), (9.0, 3.0), (f64::NAN, 9.0)]),
        vec![(0.0, 0.12), (0.8, 1.0)]
    );
    timeline.observe(later, 2.0, f64::NAN, 1.0, false);
    timeline.preview(0.4);
    assert_eq!(timeline.release(later), None);
    assert_eq!(clock(-1.0), "0:00");
    assert_eq!(clock(70.9), "1:10");
    assert_eq!(clock(3661.0), "1:01:01");
}

#[test]
fn first_roster_is_silent_and_a_departure_does_not_count_as_readiness() {
    let mut room = Room::default();
    let ru = Catalog::bundled("Russian");
    assert_eq!(room.update("me", []), Changes::default());
    let first = room.update("me", [("me", false)]);
    assert!(first.alone_on_entry);
    assert!(first.join_notice(&ru).is_none());
    let joined = room.update("me", [("me", true), ("B", false), ("A", true)]);
    assert_eq!(joined.join_notice(&ru).as_deref(), Some("A и B зашли"));
    let remaining = [("me", true), ("A", true)];
    assert!(!room.update("me", remaining).start_playback);
    assert!(!room.update("me", remaining).start_playback);
    room.update("me", [("me", false), ("A", true)]);
    assert!(room.update("me", remaining).start_playback);
    assert!(!room.update("me", remaining).start_playback);
}
