// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{
    App,
    playback::Track,
    video_url,
    youtube::{CaptionFile, CaptionJob, Error, Mode, Resolver, browser::Session},
};
use egui::Context;
use std::time::{Duration, Instant};
use syncplay_client::Command;

#[derive(Debug, PartialEq, Eq)]
enum Interruption {
    WaitForProxy,
    Recover,
    Report,
}

#[derive(Default)]
struct Recovery {
    used: bool,
    progress: Option<Progress>,
}

struct Progress {
    since: Instant,
    sampled: Instant,
    position: f64,
}

impl Recovery {
    fn interrupted(&mut self, error: Error, starting: bool) -> Interruption {
        // A single track can fail while another encoding is available for this session.
        let retry = !self.used
            && matches!(
                error,
                Error::Playback | Error::Network | Error::Timeout | Error::MediaDenied
            );
        if retry && starting {
            return Interruption::WaitForProxy;
        }
        self.used = true;
        self.progress = None;
        if retry {
            Interruption::Recover
        } else {
            Interruption::Report
        }
    }

    // Require sustained progress and allow for asynchronous position updates.
    fn observe(&mut self, now: Instant, playing: bool, position: f64, speed: f64) {
        if !self.used {
            return;
        }
        if !playing || !position.is_finite() || !speed.is_finite() || speed <= 0. {
            self.progress = None;
            return;
        }
        let progress = self.progress.get_or_insert(Progress {
            since: now,
            sampled: now,
            position,
        });
        let elapsed = now.duration_since(progress.sampled);
        if elapsed < Duration::from_secs(1) {
            return;
        }
        let expected = elapsed.as_secs_f64() * speed;
        let advance = position - progress.position;
        // A seek, suspended UI or stalled clock must not earn another retry.
        if elapsed > Duration::from_secs(3) || !(expected * 0.25..=expected * 2.).contains(&advance)
        {
            progress.since = now;
        }
        progress.sampled = now;
        progress.position = position;
        if now.duration_since(progress.since) >= Duration::from_secs(15) {
            *self = Self::default();
        }
    }
}

pub struct Video {
    pub(crate) resolver: Resolver,
    pub height: u16,
    qualities: Vec<u16>,
    caption: Option<CaptionFile>,
    caption_job: Option<(String, CaptionJob)>,
    paused: bool,
    switching: bool,
    recovery: Recovery,
    login_position: Option<f64>,
    login_audio: Option<String>,
    pub(crate) check_next: Instant,
}

impl Video {
    pub fn new(ctx: &Context) -> Self {
        Self {
            resolver: Resolver::new(ctx),
            height: 0,
            qualities: vec![],
            caption: None,
            caption_job: None,
            paused: true,
            switching: false,
            recovery: Recovery::default(),
            login_position: None,
            login_audio: None,
            check_next: Instant::now(),
        }
    }

    pub fn invalidate(&mut self) {
        self.caption_job = None;
        self.resolver.invalidate();
    }
    pub fn clear(&mut self) {
        self.caption_job = None;
        self.caption = None;
        self.resolver.cancel();
        self.height = 0;
        self.qualities.clear();
        self.switching = false;
        self.recovery = Recovery::default();
        self.login_position = None;
        self.login_audio = None;
    }
}

impl App {
    pub fn is_youtube(&self) -> bool {
        self.queue
            .current()
            .and_then(|item| video_url(&item.path))
            .is_some()
    }

    pub fn video_busy(&self) -> bool {
        self.video.resolver.pending()
    }

    pub fn quality(&self) -> u16 {
        if self.video.height == 0 {
            self.store.data().appearance.youtube_quality
        } else {
            self.video.height
        }
    }

    pub fn qualities(&self) -> Vec<u16> {
        self.video.qualities.clone()
    }

    pub fn share_video(&mut self) {
        if let Some(url) = self
            .queue
            .share_url(self.session.connected, self.player.loaded)
        {
            self.session.send(Command::Share(url), &self.lang);
        } else {
            self.session.warn(&self.lang, 204);
        }
    }

    pub fn track_choices(&self) -> Vec<Track> {
        use crate::tracks::{self, Kind};
        let Some(stream) = self.player.youtube().filter(|s| s.backup().is_none()) else {
            return self
                .player
                .tracks
                .iter()
                .cloned()
                .map(|mut track| {
                    let kind = tracks::kind(&track.title, track.subtitle);
                    if !track.language.is_empty() && track.language != "und" {
                        track.title =
                            tracks::label(&self.lang, &track.language, &track.title, kind);
                    }
                    track
                })
                .collect();
        };
        let original = stream
            .audio
            .iter()
            .find(|a| !a.key.is_empty() && tracks::kind(&a.label, false) == Some(Kind::Original))
            .map(|a| a.key.as_str());
        let audio = stream
            .audio
            .iter()
            .enumerate()
            .map(|(index, language)| Track {
                id: index as i64 + 1,
                language: language.key.clone(),
                title: tracks::label(
                    &self.lang,
                    &language.key,
                    &language.label,
                    tracks::kind(&language.label, false),
                ),
                subtitle: false,
                selected: stream.selected == index,
            });
        let captions = stream
            .captions
            .iter()
            .enumerate()
            .map(|(index, caption)| Track {
                id: index as i64 + 1,
                language: caption.key.clone(),
                title: tracks::label(
                    &self.lang,
                    &caption.key,
                    &caption.label,
                    caption.kind(original),
                ),
                subtitle: true,
                selected: self
                    .video
                    .caption
                    .as_ref()
                    .is_some_and(|c| c.key == caption.key),
            });
        captions.chain(audio).collect()
    }

    pub fn select_track(&mut self, subtitle: bool, id: Option<i64>) {
        let Some(stream) = self.player.youtube().filter(|s| s.backup().is_none()) else {
            if let Err(e) = self.player.select(subtitle, id) {
                self.player_error(e);
            }
            return;
        };
        let index = id.and_then(|id| usize::try_from(id).ok()?.checked_sub(1));
        if !subtitle {
            if let Some(i) = index
                && i != stream.selected
                && let Some(language) = stream.audio.get(i)
            {
                self.switch_video(stream.height, Some(language.key.clone()));
            }
            return;
        }
        self.video.caption_job = None;
        let Some(i) = index else {
            if self.player.caption(None).is_ok() {
                self.video.caption = None;
            } else {
                self.session.warn(&self.lang, 9108);
            }
            return;
        };
        let Some(caption) = stream.captions.get(i) else {
            return;
        };
        if self
            .video
            .caption
            .as_ref()
            .is_some_and(|c| c.key == caption.key)
        {
            return;
        }
        let Ok(route) = self.services.proxy(false) else {
            self.session.warn(&self.lang, 9310);
            return;
        };
        match self.video.resolver.caption(caption.clone(), route) {
            Ok(job) => self.video.caption_job = Some((stream.video_id.clone(), job)),
            Err(Error::Proxy) => self.session.warn(&self.lang, 9310),
            Err(_) => self.session.warn(&self.lang, 9317),
        }
    }

    pub fn restore_caption(&mut self) {
        if let Some(caption) = &self.video.caption
            && self.player.caption(Some(caption)).is_err()
        {
            self.video.caption = None;
            self.session.warn(&self.lang, 9317);
        }
    }

    fn poll_caption(&mut self) {
        use tokio::sync::oneshot::error::TryRecvError;
        let Some((video_id, job)) = &mut self.video.caption_job else {
            return;
        };
        if !self.player.loaded {
            return;
        }
        if self
            .player
            .youtube()
            .is_none_or(|s| s.video_id != *video_id)
        {
            self.video.caption_job = None;
            return;
        }
        match job.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Ok(caption)) if self.player.caption(Some(&caption)).is_ok() => {
                self.video.caption = Some(caption);
            }
            _ => self.session.warn(&self.lang, 9317),
        }
        self.video.caption_job = None;
    }

    pub(crate) fn backup_loaded(&mut self) {
        if let Some(stream) = self.player.youtube().filter(|s| s.backup().is_some()) {
            self.video.height = stream.height;
            self.video.qualities.clone_from(&stream.qualities);
            self.queue.rename_video(
                &format!("https://www.youtube.com/watch?v={}", stream.video_id),
                &stream.title,
            );
        }
    }

    pub fn set_quality(&mut self, height: u16) {
        if self.is_youtube() && self.video.qualities.contains(&height) {
            if self.player.youtube().is_some_and(|s| s.backup().is_some()) {
                match self.player.select_height(height) {
                    Ok(()) => self.video.height = height,
                    Err(error) => self.player_error(error),
                }
                return;
            }
            let audio = self
                .player
                .youtube()
                .filter(|s| s.audio.len() > 1)
                .and_then(|s| s.audio.get(s.selected))
                .map(|l| l.key.clone());
            self.switch_video(height, audio);
        }
    }

    fn switch_video(&mut self, height: u16, audio: Option<String>) {
        self.video.recovery = Recovery::default();
        self.request_video(height, self.player.paused, true, audio);
    }

    pub fn resolve_video(&mut self, height: u16, paused: bool) {
        self.video.recovery = Recovery::default();
        self.request_video(height, paused, false, None);
    }

    fn request_video(&mut self, height: u16, paused: bool, switching: bool, audio: Option<String>) {
        let Some(item) = self.queue.current() else {
            return;
        };
        if self.services.starting(false) {
            if switching {
                self.session.warn(&self.lang, 9310);
            } else {
                self.services.video_after_start = Some((height, paused));
            }
            return;
        }
        let Ok(route) = self.services.proxy(false) else {
            self.video_error(Error::Proxy);
            return;
        };
        self.video.login_position = None;
        self.video.login_audio = None;
        self.video.switching = switching;
        self.video.paused = paused;
        let session = if item.guest_only {
            None
        } else {
            Session::current()
        };
        let mode = if self.video.recovery.used {
            let Some(stream) = self.player.youtube_source() else {
                return;
            };
            stream.recovery()
        } else if switching {
            Mode::Switch
        } else {
            Mode::Play
        };
        self.diagnostics.record("YouTube lookup started", None);
        if let Err(e) = self
            .video
            .resolver
            .request(&item.path, height, audio, route, session, mode)
        {
            self.video_error(e);
        }
    }

    pub fn retry_after_login(&mut self, watch: &str, login: crate::youtube::Verified) {
        if self.player.loaded {
            return;
        }
        let height = self.quality();
        let proxy = self.services.proxy(false).map_err(|_| Error::Proxy);
        let audio = self.video.login_audio.take();
        if let Err(e) = proxy.and_then(|proxy| {
            self.video
                .resolver
                .after_login(watch, height, proxy, login, audio)
        }) {
            self.video_error(e);
        }
    }

    fn interrupted_video(&self) -> Option<Error> {
        self.player
            .youtube_source()?
            .failure()
            .or_else(|| self.player.waiting_for_video().then_some(Error::Playback))
    }

    fn resolve_error(&mut self, ctx: &Context, error: Error) {
        let broken = self.video.recovery.used && self.interrupted_video().is_some();
        let position = if broken {
            self.player.position.max(0.)
        } else {
            0.
        };
        if matches!(error, Error::LoginRequired | Error::MediaDenied)
            && (broken || (!self.player.loaded && !self.video.switching))
            && self.video.login_position.is_none()
            && !self.dialog.visible()
            && let Some(item) = self.queue.current()
            && !item.guest_only
            && self.services.prompt_login(ctx, &item.path, error, position)
        {
            if broken {
                let (height, paused) = (self.video.height, self.player.paused);
                let audio = self
                    .player
                    .youtube_source()
                    .filter(|s| s.audio.len() > 1)
                    .and_then(|s| s.audio.get(s.selected))
                    .map(|language| language.key.clone());
                let caption = self.video.caption.take();
                self.apply(yucha_core::player::Action::Stop);
                self.video.login_audio = audio;
                self.video.caption = caption;
                self.video.height = height;
                self.video.paused = paused;
            }
            // Retry only once, and only if the dialog confirms this same local selection.
            self.video.login_position = Some(position);
            self.queue.load_failed();
            let id = if error == Error::MediaDenied {
                9357
            } else {
                9348
            };
            self.diagnostics.record("video error", Some(id));
            return;
        }
        self.video_error(error);
    }

    fn video_error(&mut self, error: Error) {
        if self.video.recovery.used && self.interrupted_video().is_some() {
            self.apply(yucha_core::player::Action::Stop);
        }
        if !self.player.loaded {
            self.queue.load_failed();
        }
        let id = match error {
            Error::InvalidUrl => 9301,
            Error::Proxy => 9310,
            Error::Unavailable | Error::Playback if self.video.switching && self.player.loaded => {
                9318
            }
            Error::Unavailable => 9302,
            Error::LoginRequired if self.queue.current().is_some_and(|item| item.guest_only) => {
                9354
            }
            Error::LoginRequired => 9348,
            Error::Verification => 9349,
            Error::Network => 9350,
            Error::Blocked => 9351,
            Error::TryLater => 9352,
            Error::Player => 9353,
            Error::Profile => 133,
            Error::Cookies => 9304,
            Error::Playback => 9305,
            Error::MediaDenied => 9357,
            Error::Timeout => 9306,
        };
        self.diagnostics.record("video error", Some(id));
        self.session.warn(&self.lang, id);
    }

    fn prepare_next_video(&mut self, ctx: &Context) {
        let now = Instant::now();
        let next = self
            .queue
            .upcoming()
            .filter(|e| e.path.starts_with("https://"));
        if next.is_none() {
            self.video.resolver.cancel_preparation();
            if !self.video.resolver.has_queue() {
                return;
            }
        }
        if now < self.video.check_next {
            ctx.request_repaint_after(self.video.check_next - now);
            return;
        }
        self.video.check_next = now + Duration::from_secs(1);
        ctx.request_repaint_after(Duration::from_secs(1));
        if self.services.starting(false) {
            return;
        }
        let Ok(route) = self.services.proxy(false) else {
            self.video.resolver.cancel_preparation();
            return;
        };
        let height = self.store.data().appearance.youtube_quality;
        if let Some(next) = next {
            let session = if next.guest_only {
                None
            } else {
                Session::current()
            };
            if let Ok(Some(title)) =
                self.video
                    .resolver
                    .prepare_next(&next.path, height, route.clone(), session)
            {
                self.queue.rename_video(&next.path.clone(), &title);
            }
        }
        if self.video.resolver.has_queue() {
            let local = |watch: &str| {
                self.queue.current().is_none_or(|e| e.path != watch)
                    && self
                        .queue
                        .entries()
                        .iter()
                        .any(|e| e.path == watch && !e.guest_only)
            };
            if let Some((watch, title)) =
                self.video
                    .resolver
                    .prepare_added(height, route, Session::current(), local)
            {
                self.queue.rename_video(&watch, &title);
            }
        }
    }

    pub fn poll_video(&mut self, ctx: &Context) {
        self.poll_caption();
        self.prepare_next_video(ctx);
        if !self.video_busy() {
            if let Some(stream) = self.player.youtube_source() {
                ctx.request_repaint_after(Duration::from_millis(500));
                if let Some(error) = self.interrupted_video() {
                    self.video.resolver.cancel_preparation();
                    let starting = self.services.starting(false);
                    match self.video.recovery.interrupted(error, starting) {
                        Interruption::WaitForProxy => (),
                        Interruption::Recover => {
                            let audio = (stream.audio.len() > 1)
                                .then(|| stream.audio.get(stream.selected))
                                .flatten()
                                .map(|lang| lang.key.clone());
                            self.request_video(stream.height, self.player.paused, true, audio);
                        }
                        Interruption::Report => self.resolve_error(ctx, error),
                    }
                    return;
                }
                self.video.recovery.observe(
                    Instant::now(),
                    self.player.loaded && !self.player.paused && !self.eof,
                    self.player.position,
                    self.player.speed,
                );
            }
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        match self.video.resolver.poll() {
            Some(Ok(stream)) => {
                self.diagnostics.record("YouTube tracks ready", None);
                let Some(item) = self.queue.current() else {
                    return;
                };
                let (at, paused) =
                    if self.video.switching && (self.player.loaded || self.video.recovery.used) {
                        (self.player.position, self.player.paused)
                    } else {
                        (
                            self.video.login_position.take().unwrap_or(0.),
                            self.video.paused,
                        )
                    };
                if let Err(e) = self.player.stream(&stream, at, paused) {
                    self.player_error(e);
                    return;
                }
                self.queue.rename_video(&item.path.clone(), &stream.title);
                self.video.switching = false;
                self.video.height = stream.height;
                self.video.qualities = stream.qualities;
                let mut status = if stream.height == 0 {
                    "YouTube".to_owned()
                } else {
                    format!("YouTube {}p", stream.height)
                };
                if stream.fps > 0 {
                    status.push_str(&format!(", {} fps", stream.fps));
                }
                self.session.say("", status, "play");
            }
            Some(Err(error)) => self.resolve_error(ctx, error),
            None => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Interruption::{Recover, Report, WaitForProxy};

    #[test]
    fn recovery_is_available_again_only_after_sustained_playback() {
        let start = Instant::now();
        let mut recovery = Recovery::default();
        assert_eq!(recovery.interrupted(Error::Playback, false), Recover);
        for i in 0..=30 {
            let elapsed = Duration::from_millis(i * 500);
            let position = 80. + elapsed.as_secs_f64() * 1.5;
            recovery.observe(start + elapsed, true, position, 1.5);
            assert_eq!(recovery.used, i < 30);
        }
        assert_eq!(recovery.interrupted(Error::Network, false), Recover);
        assert_eq!(recovery.interrupted(Error::Timeout, false), Report);
    }

    #[test]
    fn pause_stall_seek_and_sleep_break_the_playback_window() {
        let start = Instant::now();
        for (playing, position, time) in [
            (false, 15., 15),
            (true, 14., 15),
            (true, 120., 15),
            (true, 0., 15),
            (true, 60., 60),
        ] {
            let mut recovery = Recovery::default();
            recovery.interrupted(Error::Playback, false);
            for i in 0..15 {
                recovery.observe(start + Duration::from_secs(i), true, i as f64, 1.);
            }
            let now = start + Duration::from_secs(time);
            recovery.observe(now, playing, position, 1.);
            recovery.observe(now + Duration::from_secs(1), true, position + 1., 1.);
            assert_eq!(recovery.interrupted(Error::Playback, false), Report);
        }
    }

    #[test]
    fn proxy_startup_preserves_the_single_attempt_for_a_failed_track() {
        let mut recovery = Recovery::default();
        for _ in 0..3 {
            assert_eq!(recovery.interrupted(Error::MediaDenied, true), WaitForProxy);
        }
        assert_eq!(recovery.interrupted(Error::MediaDenied, false), Recover);
        assert_eq!(recovery.interrupted(Error::MediaDenied, false), Report);
    }

    #[test]
    fn access_and_rate_limits_are_terminal_even_during_proxy_startup() {
        for error in [
            Error::LoginRequired,
            Error::Verification,
            Error::Blocked,
            Error::TryLater,
        ] {
            for starting in [false, true] {
                assert_eq!(Recovery::default().interrupted(error, starting), Report);
            }
        }
    }
}
