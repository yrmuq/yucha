// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{
    App,
    playback::Track,
    video_url,
    youtube::{CaptionFile, CaptionJob, Error, Mode, Resolver, browser::Session},
};
use egui::Context;
use std::{
    borrow::Cow,
    time::{Duration, Instant},
};
use syncplay_client::Command;

pub struct Video {
    pub(crate) resolver: Resolver,
    pub height: u16,
    qualities: Vec<u16>,
    caption: Option<CaptionFile>,
    caption_job: Option<(String, CaptionJob)>,
    paused: bool,
    switching: bool,
    recovering: bool,
    login_position: Option<f64>,
    login_audio: Option<String>,
    check_next: Instant,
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
            recovering: false,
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
        self.recovering = false;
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

    pub fn track_choices(&self) -> Cow<'_, [Track]> {
        let Some(stream) = self.player.youtube() else {
            return Cow::Borrowed(&self.player.tracks);
        };
        let audio = stream
            .audio
            .iter()
            .enumerate()
            .map(|(index, language)| Track {
                id: index as i64 + 1,
                title: language.label.clone(),
                subtitle: false,
                selected: stream.selected == index,
            });
        let captions = stream
            .captions
            .iter()
            .enumerate()
            .map(|(index, caption)| Track {
                id: index as i64 + 1,
                title: if caption.automatic {
                    self.lang.trf(9316, &[&caption.label])
                } else {
                    caption.label.clone()
                },
                subtitle: true,
                selected: self
                    .video
                    .caption
                    .as_ref()
                    .is_some_and(|c| c.key == caption.key),
            });
        Cow::Owned(audio.chain(captions).collect())
    }

    pub fn select_track(&mut self, subtitle: bool, id: Option<i64>) {
        let Some(stream) = self.player.youtube() else {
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

    pub fn set_quality(&mut self, height: u16) {
        if self.is_youtube() && self.video.qualities.contains(&height) {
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
        self.video.recovering = false;
        self.request_video(height, self.player.paused, true, audio);
    }

    pub fn resolve_video(&mut self, height: u16, paused: bool) {
        self.video.recovering = false;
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
        let mode = if self.video.recovering {
            let Some(stream) = self.player.youtube_source() else {
                return;
            };
            stream.recovery()
        } else if switching {
            Mode::Switch
        } else {
            Mode::Play
        };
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
        let broken = self.video.recovering && self.interrupted_video().is_some();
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
        if self.video.recovering && self.interrupted_video().is_some() {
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
        let Some(next) = self
            .queue
            .upcoming()
            .filter(|e| e.path.starts_with("https://"))
        else {
            self.video.resolver.cancel_preparation();
            return;
        };
        if now < self.video.check_next {
            ctx.request_repaint_after(self.video.check_next - now);
            return;
        }
        self.video.check_next = now + Duration::from_secs(1);
        ctx.request_repaint_after(Duration::from_secs(1));
        if !self.player.loaded || self.services.starting(false) {
            self.video.resolver.cancel_preparation();
            return;
        }
        let Ok(route) = self.services.proxy(false) else {
            self.video.resolver.cancel_preparation();
            return;
        };
        if self.player.youtube_source().is_some()
            && !self.player.buffered_ranges().iter().any(|&(start, end)| {
                start <= self.player.position + 0.1
                    && (end >= self.player.position + 10. || end >= self.player.duration - 0.5)
            })
        {
            self.video.resolver.defer_preparation();
            return;
        }
        let height = self.store.data().appearance.youtube_quality;
        if let Ok(Some(title)) = self.video.resolver.prepare_next(&next.path, height, route) {
            self.queue.rename_video(&next.path.clone(), &title);
        }
    }

    pub fn poll_video(&mut self, ctx: &Context) {
        self.poll_caption();
        if !self.video_busy() {
            self.prepare_next_video(ctx);
            let Some(stream) = self.player.youtube_source() else {
                return;
            };
            ctx.request_repaint_after(Duration::from_millis(500));
            if let Some(error) = self.interrupted_video() {
                if !self.video.recovering {
                    self.video.recovering = true;
                    let audio = (stream.audio.len() > 1)
                        .then(|| stream.audio.get(stream.selected))
                        .flatten()
                        .map(|lang| lang.key.clone());
                    self.request_video(stream.height, self.player.paused, true, audio);
                } else {
                    self.resolve_error(ctx, error);
                }
            }
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        match self.video.resolver.poll() {
            Some(Ok(stream)) => {
                let Some(item) = self.queue.current() else {
                    return;
                };
                let (at, paused) =
                    if self.video.switching && (self.player.loaded || self.video.recovering) {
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
                    format!("YouTube  ·  {}p", stream.height)
                };
                if stream.fps > 0 {
                    status.push_str(&format!("  ·  {} fps", stream.fps));
                }
                self.session.say("", status, "play");
            }
            Some(Err(error)) => self.resolve_error(ctx, error),
            None => (),
        }
    }
}
