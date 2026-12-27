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
}
