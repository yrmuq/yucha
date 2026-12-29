// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use std::time::{Duration, Instant};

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
    player
        .apply(&Action::Load {
            path: std::env::var("YUCHA_TEST_VIDEO").unwrap(),
            paused: true,
            advance: false,
        })
        .unwrap();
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
            .request(&url, quality, None, None, crate::youtube::Mode::Play)
            .unwrap();
        let stream = loop {
            if let Some(result) = resolver.poll() {
                break result.unwrap();
            }
            std::thread::sleep(Duration::from_millis(30));
        };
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
        player.stream(&stream, resume, false).unwrap();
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
            assert!(!stream.failed(), "delivery failed: {:?}", stream.failure());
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
