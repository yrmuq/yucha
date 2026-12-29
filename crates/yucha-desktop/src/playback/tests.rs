// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use std::io::Write;
use std::time::{Duration, Instant};

#[test]
fn temporary_mpv_duration_gaps_preserve_the_valid_timeline() {
    let metadata = Duration::from_secs(6815).as_secs_f64();
    assert_eq!(duration_or(0., metadata), 6815.);
    assert_eq!(duration_or(6814.75, metadata), 6814.75);
    for bad in [0., -1., f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(duration_or(bad, 6814.75), 6814.75);
        assert_eq!(duration_or(bad, bad), 0.);
    }
}

#[test]
fn files_and_render_bounds() {
    assert_eq!(
        local_file("https://example.test/clip.mkv"),
        Err(Error::InvalidFile)
    );
    assert_eq!(local_file("edl://foo"), Err(Error::InvalidFile));
    assert_eq!(local_file("."), Err(Error::InvalidFile));
    assert_eq!(resolution(egui::vec2(640., 360.), 2., 4096), [1280, 720]);
    assert_eq!(
        resolution(egui::vec2(7680., 4320.), 2., 16384),
        [3840, 2160]
    );
    assert_eq!(resolution(egui::vec2(0., 0.), 2., 4096), [16, 16]);
}

#[test]
#[ignore = "set YUCHA_TEST_VIDEO to a short local clip with sound and subtitles, requires libmpv"]
fn playback() {
    let ctx = Context::default();
    let mut player = Player::new(&ctx);
    assert!(player.available());
    player.subtitles(&Appearance::default()).unwrap();
    let load = Action::Load {
        path: std::env::var("YUCHA_TEST_VIDEO").unwrap(),
        paused: true,
        advance: false,
    };
    player.apply(&load).unwrap();
    let wait = |player: &mut Player, target: fn(&Player, &[Event]) -> bool| {
        let started = Instant::now();
        let mut seen = Vec::new();
        loop {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                seen.extend(player.poll(ui.ctx(), egui::vec2(320., 180.)));
            });
            output.textures_delta.clear();
            assert!(
                !seen.iter().any(|e| matches!(e, Event::Failed(_))),
                "{seen:?}"
            );
            if target(player, &seen) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "events {seen:?}, time {} / {}, paused {}, tracks {:?}",
                player.position,
                player.duration,
                player.paused,
                player.tracks
            );
            std::thread::sleep(Duration::from_millis(12));
        }
    };
    wait(&mut player, |p, seen| {
        seen.contains(&Event::Loaded) && p.frame().is_some()
    });
    assert_eq!(
        player.client().unwrap().get("hwdec").as_deref(),
        Some("auto-copy")
    );
    assert!(player.paused);
    assert!(player.display_aspect().is_some_and(|aspect| aspect > 0.));
    assert!(
        player
            .tracks
            .iter()
            .any(|track| !track.subtitle && track.selected)
    );
    let sub = player.tracks.iter().find(|t| t.subtitle).unwrap();
    player.select(true, Some(sub.id)).unwrap();
    wait(&mut player, |p, _| {
        p.tracks.iter().any(|t| t.subtitle && t.selected)
    });
    player.select(true, None).unwrap();
    wait(&mut player, |p, _| {
        p.tracks.iter().all(|t| !t.subtitle || !t.selected)
    });
    let external = |key: &str| {
        let mut file = tempfile::Builder::new().suffix(".vtt").tempfile().unwrap();
        writeln!(file, "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\n{key}\n").unwrap();
        CaptionFile {
            key: key.to_owned(),
            file,
        }
    };
    let first = external("first");
    let second = external("second");
    let count = |player: &Player| {
        track_list(player.client().unwrap())
            .iter()
            .filter(|track| track.subtitle)
            .count()
    };
    assert_eq!(player.caption(Some(&first)), Err(Error::Command));
    set_caption(player.client().unwrap(), Some(&first)).unwrap();
    assert_eq!(count(&player), 2);
    player.select(true, None).unwrap();
    set_caption(player.client().unwrap(), Some(&second)).unwrap();
    set_caption(player.client().unwrap(), Some(&second)).unwrap();
    assert_eq!(count(&player), 2);
    set_caption(player.client().unwrap(), None).unwrap();
    assert_eq!(count(&player), 1);
    set_caption(player.client().unwrap(), Some(&first)).unwrap();
    player.apply(&load).unwrap();
    assert!(player.frame().is_none());
    wait(&mut player, |p, seen| {
        seen.contains(&Event::Loaded) && p.frame().is_some()
    });
    assert_eq!(count(&player), 1);
    assert!(player.duration > 0.);
    player.set_volume(70.).unwrap();
    player.apply(&Action::ToggleMute).unwrap();
    player.apply(&Action::SeekAbsolute(1.)).unwrap();
    wait(&mut player, |p, _| {
        p.position > 0.8 && p.muted && p.volume == 70.
    });
    player.apply(&Action::TogglePause).unwrap();
    wait(&mut player, |_, seen| seen.contains(&Event::Ended));
    player.apply(&Action::Restart).unwrap();
    wait(&mut player, |p, _| p.position < 1. && !p.paused);
    player.apply(&Action::Stop).unwrap();
    assert!(!player.loaded && player.frame().is_none());
    drop(player);
    // Reopening clients must not unload code still used by retiring native threads.
    for _ in 0..3 {
        let next = Player::new(&ctx);
        assert!(next.available());
        drop(next);
    }
}

#[test]
fn video_failure_prevents_autoplay_while_local_failure_is_reported() {
    let mut events = vec![Event::Loaded, Event::Ended];
    record_failure(&mut events, true);
    assert!(events.is_empty());
    record_failure(&mut events, false);
    assert_eq!(events, vec![Event::Failed(Error::Playback)]);
}

#[test]
fn video_failure_survives_mpv_unloading_until_clear() {
    let mut player = Player::with_client(None);
    assert!(!player.waiting_for_video());
    player.video_failed = true;
    player.position = 37.;
    assert!(player.waiting_for_video());
    assert!(!player.loaded);
    assert!(player.paused);
    player.clear();
    assert!(!player.waiting_for_video());
    assert_eq!(player.position, 0.);
}

#[test]
fn recovery_requires_six_seconds_without_buffer_progress() {
    let mut buffer = Buffering::default();
    let start = Instant::now();
    let mut sample = |seconds, fill| {
        buffer.update(start + Duration::from_secs(seconds), fill);
        buffer.stalled
    };
    assert!(!sample(0, Some(0)));
    assert!(!sample(5, Some(0)));
    assert!(!sample(6, Some(35)));
    assert!(!sample(11, Some(35)));
    assert!(sample(12, Some(35)));
    assert!(!sample(13, Some(65)));
    assert!(!sample(14, None));
    assert!(!sample(25, Some(65)));
}

#[test]
#[ignore = "public YouTube playback with libmpv"]
fn online() {
    let ctx = Context::default();
    let mut player = Player::new(&ctx);
    let mut resolver = crate::youtube::Resolver::new(&ctx);
    let url = std::env::var("YUCHA_TEST_URL")
        .unwrap_or_else(|_| "https://youtu.be/aqz-KE-bpKQ".to_owned());
    assert!(player.available());
    for (quality, position) in [(720, 5.), (1080, 0.), (720, 80.)] {
        if position == 80. && player.duration < 85. {
            break;
        }
        let start = Instant::now();
        resolver
            .request(&url, quality, None, None, None, crate::youtube::Mode::Play)
            .unwrap();
        let wait_for_stream = |resolver: &mut crate::youtube::Resolver| loop {
            if let Some(result) = resolver.poll() {
                break result.unwrap();
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        let mut stream = wait_for_stream(&mut resolver);
        let mut recovered = false;
        let resume = if position == 0. {
            player.position
        } else {
            position
        };
        eprintln!(
            "{}p {}fps, position={resume:.2}, resolution {:?}",
            stream.height,
            stream.fps,
            start.elapsed()
        );
        let previous = player.frame().map(TextureHandle::id);
        player.stream(&stream, resume, false).unwrap();
        if position == 0. {
            assert_eq!(player.frame().map(TextureHandle::id), previous);
        } else {
            assert!(player.frame().is_none());
        }
        if stream.duration.is_some_and(|duration| !duration.is_zero()) {
            assert!(player.duration.is_finite() && player.duration > 0.);
        }
        let loading = Instant::now();
        loop {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let events = player.poll(ui.ctx(), egui::vec2(640., 360.));
                assert!(
                    !events.iter().any(|e| matches!(e, Event::Failed(_))),
                    "{events:?}"
                );
            });
            output.textures_delta.clear();
            if stream.failed() || player.waiting_for_video() {
                assert!(!recovered, "delivery failed: {:?}", stream.failure());
                recovered = true;
                let language =
                    (stream.audio.len() > 1).then(|| stream.audio[stream.selected].key.clone());
                eprintln!(
                    "delivery interrupted: {:?}, trying one replacement",
                    stream.failure()
                );
                resolver
                    .request(&url, stream.height, language, None, None, stream.recovery())
                    .unwrap();
                stream = wait_for_stream(&mut resolver);
                player
                    .stream(&stream, player.position.max(resume), false)
                    .unwrap();
                continue;
            }
            if player.loaded && player.frame().is_some() && player.position > resume + 0.3 {
                assert!(
                    player
                        .tracks
                        .iter()
                        .any(|track| !track.subtitle && track.selected)
                );
                assert!(
                    player
                        .client()
                        .unwrap()
                        .get("audio-params/samplerate")
                        .is_some()
                );
                eprintln!(
                    "decoded both after {:?}, position={:.2}",
                    start.elapsed(),
                    player.position
                );
                break;
            }
            assert!(
                loading.elapsed() < Duration::from_secs(30),
                "loaded={}, time={}, tracks={:?}",
                player.loaded,
                player.position,
                player.tracks
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

#[test]
fn buffered_ranges_are_clipped_without_filling_gaps() {
    let state = r#"{"seekable-ranges":[{"start":-0.1,"end":3.5},{"start":9,"end":7},{"start":14,"end":55}],"cache-end":55}"#;
    assert_eq!(cache_ranges(Some(state), 4., 50.), [(0., 3.5), (14., 50.)]);
    assert_eq!(
        cache_ranges(Some(r#"{"cache-end":22}"#), 15., 50.),
        [(15., 22.)]
    );
    assert!(cache_ranges(None, 0., 0.).is_empty());
}

#[test]
#[ignore = "requires libmpv and isolated yt-dlp and qjs test doubles beside the test binary"]
fn youtube_backup() {
    assert_eq!(
        std::env::var("YUCHA_TEST_MPV_HOOK").as_deref(),
        Ok("fixture")
    );
    let ctx = Context::default();
    let mut player = Player::new(&ctx);
    assert!(player.available());
    let mut resolver = crate::youtube::Resolver::new(&ctx);
    let mut cookie = tempfile::NamedTempFile::new().unwrap();
    cookie
        .write_all(
            b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tfixture_cookie\n",
        )
        .unwrap();
    let session = crate::youtube::browser::Session::Imported(cookie.path().into());
    resolver
        .request(
            "https://www.youtube.com/watch?v=abcdefghijk",
            720,
            None,
            None,
            Some(session),
            crate::youtube::Mode::Play,
        )
        .unwrap();
    let start = Instant::now();
    let stream = loop {
        if let Some(result) = resolver.poll() {
            break result.unwrap();
        }
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(stream.backup().is_some());
    player.stream(&stream, 0., false).unwrap();
    while player.position < 0.25 {
        let mut output = ctx.run_ui(Default::default(), |_| {
            player.poll(&ctx, egui::vec2(320., 180.));
        });
        output.textures_delta.clear();
        assert!(!player.video_failed);
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(player.loaded);
    assert_eq!(player.youtube().unwrap().title, "Backup fixture");
}
