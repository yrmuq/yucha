// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! One embedded player shared by the main window and picture-in-picture.

mod gl;
mod mpv;

use crate::youtube::{CaptionFile, Chapter, Stream};
use eframe::{egui_glow, glow};
use egui::{Context, Rect, TextureHandle, TextureOptions, Ui, Vec2};
use mpv::{Change, Client, GetProcAddress};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use yucha_core::{config::Appearance, player::Action};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    InvalidFile,
    Command,
    Playback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Loaded,
    Ended,
    Failed(Error),
}

fn record_failure(events: &mut Vec<Event>, video_failed: bool) {
    if video_failed {
        // A pending EOF from this batch must not advance the queue during recovery.
        events.retain(|event| !matches!(event, Event::Loaded | Event::Ended));
    } else {
        events.push(Event::Failed(Error::Playback));
    }
}

#[derive(Debug, Clone)]
pub struct Track {
    pub id: i64,
    pub subtitle: bool,
    pub language: String,
    pub selected: bool,
    pub title: String,
}

#[derive(Default)]
struct Buffering {
    waiting: Option<(u8, Instant)>,
    stalled: bool,
}

impl Buffering {
    fn update(&mut self, now: Instant, fill: Option<u8>) {
        if let (Some((previous, since)), Some(current)) = (self.waiting, fill)
            && current == previous
        {
            self.stalled = now.duration_since(since) >= Duration::from_secs(6);
        } else {
            self.waiting = fill.map(|percent| (percent, now));
            self.stalled = false;
        }
    }
}

pub struct Player {
    client: Option<Client>,
    stream: Option<Stream>,
    video_failed: bool,
    next_cache_poll: Instant,
    buffering: Buffering,
    buffered: Vec<(f64, f64)>,
    chapters: Vec<Chapter>,
    position_at: Instant,
    texture: Option<TextureHandle>,
    keep_gl_frame: bool,
    ended: bool,
    rotation: i32,
    aspect: Option<f32>,
    pub loaded: bool,
    pub paused: bool,
    pub position: f64,
    pub duration: f64,
    pub speed: f64,
    pub volume: f64,
    pub muted: bool,
    pub tracks: Vec<Track>,
}

fn switch(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn duration_or(reported: f64, fallback: f64) -> f64 {
    [reported, fallback]
        .into_iter()
        .find(|value| value.is_finite() && *value > 0.)
        .unwrap_or_default()
}

fn local_file(path: &str) -> Result<String, Error> {
    if path.contains("://") {
        return Err(Error::InvalidFile);
    }
    let file = Path::new(path)
        .canonicalize()
        .map_err(|_| Error::InvalidFile)?;
    if !file.is_file() {
        return Err(Error::InvalidFile);
    }
    file.into_os_string()
        .into_string()
        .map_err(|_| Error::InvalidFile)
}

fn track_indices(client: &Client) -> std::ops::Range<usize> {
    let count = client
        .get("track-list/count")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or_default();
    0..count.min(256)
}

fn rotation_filter(angle: i32) -> &'static str {
    match angle {
        90 => "lavfi=[transpose=clock]",
        180 => "lavfi=[hflip,vflip]",
        270 => "lavfi=[transpose=cclock]",
        _ => "",
    }
}

fn display_aspect(client: &Client, rotation: i32) -> Option<f32> {
    // Display dimensions account for non-square pixels, before video filters.
    let width = number(client, "video-params/dw", 0.);
    let height = number(client, "video-params/dh", 0.);
    if width <= 0. || height <= 0. {
        return None;
    }
    Some(if matches!(rotation, 90 | 270) {
        height / width
    } else {
        width / height
    } as f32)
}

fn track_list(client: &Client) -> Vec<Track> {
    track_indices(client)
        .filter_map(|index| {
            let field = |key| client.get(&format!("track-list/{index}/{key}"));
            let subtitle = match field("type")?.as_str() {
                "sub" => true,
                "audio" => false,
                _ => return None,
            };
            let id = field("id")?.parse().ok()?;
            let language = field("lang").unwrap_or_default();
            let title = field("title").unwrap_or_default();
            Some(Track {
                id,
                subtitle,
                selected: field("selected").as_deref() == Some("yes"),
                language,
                title,
            })
        })
        .collect()
}

fn set_caption(client: &Client, caption: Option<&CaptionFile>) -> Result<(), Error> {
    // sid can be "no" or "auto" even when an external subtitle is still attached.
    let attached: Vec<_> = track_indices(client)
        .filter_map(|index| {
            let field = |key| client.get(&format!("track-list/{index}/{key}"));
            if field("type")? != "sub" || field("external")? != "yes" {
                return None;
            }
            let id = field("id")?.parse::<i64>().ok()?;
            Some((id, field("external-filename")))
        })
        .collect();
    let mut keep = None;
    if let Some(caption) = caption {
        let path = caption.file.path().to_str().ok_or(Error::InvalidFile)?;
        if let Some((id, _)) = attached
            .iter()
            .find(|(_, file)| file.as_deref() == Some(path))
        {
            client.set("sid", &id.to_string())?;
            keep = Some(*id);
        } else {
            client.command(&["sub-add", path, "select"])?;
        }
    } else {
        client.set("sid", "no")?;
    }
    for (id, _) in attached {
        if Some(id) != keep {
            client.command(&["sub-remove", &id.to_string()])?;
        }
    }
    Ok(())
}

// Bound the software buffer on large or unusually shaped displays.
fn resolution(points: Vec2, density: f32, limit: usize) -> [usize; 2] {
    let side = limit.clamp(16, 3840) as f32;
    let scale = density
        .min(side / points.max_elem())
        .min((8_294_400.0 / (points.x * points.y)).sqrt());
    [points.x, points.y].map(|v| ((v * scale).round() as usize).clamp(16, side as usize))
}

impl Player {
    pub fn new(ctx: &Context) -> Self {
        Self::with_client(Client::open(ctx).ok())
    }

    pub fn new_gl(
        ctx: &Context,
        gl: Option<&Arc<glow::Context>>,
        get_proc_address: Option<GetProcAddress>,
    ) -> Self {
        let client = match (gl, get_proc_address) {
            (Some(gl), Some(gpa)) => Client::open_gl(ctx, gl, gpa).ok(),
            _ => Client::open(ctx).ok(),
        };
        Self::with_client(client)
    }

    pub fn shutdown_gl(&mut self, gl: Option<&glow::Context>) {
        if let Some(client) = &mut self.client {
            client.shutdown_gl(gl);
        }
    }

    pub fn set_pip_active(&self, active: bool) {
        if let Some(client) = &self.client {
            client.set_pip_active(active);
        }
    }

    fn with_client(client: Option<Client>) -> Self {
        Self {
            client,
            stream: None,
            video_failed: false,
            next_cache_poll: Instant::now(),
            buffering: Buffering::default(),
            buffered: Vec::new(),
            chapters: Vec::new(),
            position_at: Instant::now(),
            texture: None,
            keep_gl_frame: false,
            rotation: 0,
            aspect: None,
            loaded: false,
            ended: false,
            paused: true,
            position: 0.,
            duration: 0.,
            speed: 1.,
            volume: 100.,
            muted: false,
            tracks: Vec::new(),
        }
    }

    pub fn display_aspect(&self) -> Option<f32> {
        self.aspect
    }

    pub fn available(&self) -> bool {
        self.client.is_some()
    }

    pub fn is_opengl(&self) -> bool {
        self.client.as_ref().is_some_and(Client::is_opengl)
    }

    pub fn youtube_source(&self) -> Option<&Stream> {
        self.stream.as_ref()
    }

    pub fn waiting_for_video(&self) -> bool {
        self.video_failed || (self.loaded && !self.paused && !self.ended && self.buffering.stalled)
    }

    pub fn buffered_ranges(&self) -> &[(f64, f64)] {
        &self.buffered
    }

    pub fn is_buffering(&self) -> bool {
        self.buffering.waiting.is_some()
    }

    pub fn chapters(&self) -> &[Chapter] {
        if let Some(stream) = self.youtube()
            && !stream.chapters.is_empty()
        {
            return stream.chapters.as_slice();
        }
        &self.chapters
    }

    pub fn display_position(&self) -> f64 {
        interpolated_position(
            self.position,
            self.position_at,
            self.duration,
            self.speed,
            self.loaded
                && !self.paused
                && !self.ended
                && !self.video_failed
                && self.buffering.waiting.is_none(),
        )
    }

    pub fn frame(&self) -> Option<&TextureHandle> {
        self.texture.as_ref()
    }

    pub fn has_frame(&self) -> bool {
        if let Some(gl) = self.client.as_ref().and_then(Client::gl_state) {
            gl.lock().is_ok_and(|s| s.has_frame())
        } else {
            self.texture.is_some()
        }
    }

    pub fn paint(&self, ui: &Ui, destination: Rect, radius: u8) -> bool {
        if let Some(gl) = self.client.as_ref().and_then(Client::gl_state) {
            if !self.loaded && !self.keep_gl_frame {
                return false;
            }
            let callback = egui::PaintCallback {
                rect: destination,
                callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                    if let Ok(mut state) = gl.lock() {
                        state.paint(painter.gl(), info, painter.intermediate_fbo(), radius);
                    }
                })),
            };
            ui.painter()
                .with_clip_rect(destination)
                .add(egui::Shape::Callback(callback));
            return true;
        }
        if let Some(texture) = self.frame() {
            crate::corners::video(ui, texture.id(), destination);
            return true;
        }
        false
    }

    pub fn paint_target(&self) -> Option<VideoTarget> {
        if let Some(gl) = self.client.as_ref().and_then(Client::gl_state) {
            (self.loaded || self.keep_gl_frame).then_some(VideoTarget(VideoTargetInner::OpenGl(gl)))
        } else {
            self.texture
                .as_ref()
                .map(|t| VideoTarget(VideoTargetInner::Texture(t.id(), t.resolution_vec2())))
        }
    }

    pub fn poll(&mut self, ctx: &Context, size: Vec2) -> Vec<Event> {
        let mut events = Vec::new();
        let Some(client) = &mut self.client else {
            return events;
        };
        let mut read_tracks = false;
        let mut read_chapters = false;
        let mut read_size = false;
        while let Some(change) = client.next() {
            match change {
                Change::Loaded => {
                    self.loaded = true;
                    self.keep_gl_frame = false;
                    self.video_failed = false;
                    self.ended = false;
                    self.position_at = Instant::now();
                    read_tracks = true;
                    read_chapters = true;
                    read_size = true;
                    let rotation = (number(client, "current-tracks/video/demux-rotation", 0.)
                        as i32)
                        .rem_euclid(360);
                    if client.is_opengl()
                        || (rotation != self.rotation
                            && client.set("vf", rotation_filter(rotation)).is_ok())
                    {
                        self.rotation = rotation;
                    }
                    self.duration = duration_or(number(client, "duration", 0.), self.duration);
                    events.push(Event::Loaded);
                }
                Change::Failed => {
                    self.loaded = false;
                    // Keep the source and position for recovery on the next resolver poll.
                    self.video_failed = self.stream.is_some();
                    if self.video_failed {
                        ctx.request_repaint();
                    } else {
                        self.texture = None;
                        self.duration = 0.;
                    }
                    self.tracks.clear();
                    self.chapters.clear();
                    self.buffered.clear();
                    record_failure(&mut events, self.video_failed);
                }
                Change::Ended | Change::Property("eof-reached") => {
                    let end = matches!(change, Change::Ended)
                        || client.get("eof-reached").as_deref() == Some("yes");
                    if self.loaded && end && !self.ended {
                        events.push(Event::Ended);
                    }
                    self.ended = end;
                    self.position_at = Instant::now();
                }
                Change::Property(key) => match key {
                    "duration" if self.loaded => {
                        self.duration = duration_or(number(client, key, 0.), self.duration)
                    }
                    "time-pos" if !self.video_failed => {
                        self.position = number(client, key, self.position);
                        self.position_at = Instant::now();
                    }
                    "speed" => {
                        self.position = interpolated_position(
                            self.position,
                            self.position_at,
                            self.duration,
                            self.speed,
                            self.loaded
                                && !self.paused
                                && !self.ended
                                && !self.video_failed
                                && self.buffering.waiting.is_none(),
                        );
                        self.speed = number(client, key, self.speed);
                        self.position_at = Instant::now();
                    }
                    "volume" => self.volume = number(client, key, self.volume),
                    "pause" if !self.video_failed => {
                        self.position = interpolated_position(
                            self.position,
                            self.position_at,
                            self.duration,
                            self.speed,
                            self.loaded
                                && !self.paused
                                && !self.ended
                                && !self.video_failed
                                && self.buffering.waiting.is_none(),
                        );
                        self.paused = client.get(key).as_deref() == Some("yes");
                        self.position_at = Instant::now();
                    }
                    "mute" => self.muted = client.get(key).as_deref() == Some("yes"),
                    "video-params" => read_size = true,
                    "track-list" => read_tracks = true,
                    "chapter-list" => read_chapters = true,
                    _ => (),
                },
            }
        }
        if read_size && self.loaded {
            self.aspect = display_aspect(client, self.rotation);
        }
        if read_tracks && self.loaded {
            self.tracks = track_list(client);
        }
        if read_chapters && self.loaded {
            self.chapters = parse_chapters(client.get("chapter-list").as_deref());
        }
        if self.loaded {
            let now = Instant::now();
            if now >= self.next_cache_poll {
                self.next_cache_poll = now + Duration::from_millis(500);
                let state = client.get("demuxer-cache-state");
                self.buffered = cache_ranges(state.as_deref(), self.position, self.duration);
                let waiting = self.stream.is_some()
                    && !self.paused
                    && !self.ended
                    && client.get("paused-for-cache").as_deref() == Some("yes");
                let fill = waiting.then(|| number(client, "cache-buffering-state", 0.) as u8);
                self.buffering.update(now, fill);
                if self.stream.is_some() && self.paused {
                    ctx.request_repaint_after(Duration::from_millis(500));
                }
            }
            let pixels = resolution(
                size,
                ctx.pixels_per_point(),
                ctx.input(|i| i.max_texture_side),
            );
            match client.frame(pixels) {
                Some(Ok(image)) => {
                    if let Some(texture) = &mut self.texture {
                        texture.set(image, TextureOptions::LINEAR);
                    } else {
                        self.texture = Some(ctx.load_texture("mpv", image, TextureOptions::LINEAR));
                    }
                }
                Some(Err(error)) => events.push(Event::Failed(error)),
                None => (),
            }
        }
        events
    }

    fn client(&self) -> Result<&Client, Error> {
        self.client.as_ref().ok_or(Error::Unavailable)
    }

    /// Network sources come only from the YouTube resolver.
    pub fn stream(&mut self, stream: &Stream, position: f64, paused: bool) -> Result<(), Error> {
        if !position.is_finite() {
            return Err(Error::Command);
        }
        let position = position.max(0.);
        let same_video = self
            .youtube_source()
            .is_some_and(|old| !stream.video_id.is_empty() && old.video_id == stream.video_id);
        let metadata = stream.duration.unwrap_or_default().as_secs_f64();
        let duration = duration_or(if same_video { self.duration } else { 0. }, metadata);
        let client = self.client()?;
        client.set("pause", switch(paused))?;
        // An explicit seek to zero can skip the first transport-stream segment.
        if position == 0. {
            client.set("start", "none")?;
        } else {
            client.set("start", &position.to_string())?;
        }
        // Only a locally generated VOD playlist may open its own loopback segments.
        let options = if stream.source().ends_with("/index.m3u8") {
            "access-references=yes,demuxer-lavf-o=[protocol_whitelist=[http,tcp],http_proxy=]"
        } else {
            "access-references=yes"
        };
        client.command(&["loadfile", stream.source(), "replace", "-1", options])?;
        let keep_frame = same_video && position == self.position;
        let frame = if keep_frame {
            self.texture.take()
        } else {
            None
        };
        let aspect = if keep_frame { self.aspect } else { None };
        self.clear_with(keep_frame);
        self.texture = frame;
        self.aspect = aspect;
        self.stream = Some(stream.clone());
        self.position = position;
        self.position_at = Instant::now();
        self.duration = duration;
        self.paused = paused;
        Ok(())
    }

    fn clear(&mut self) {
        self.clear_with(false);
    }

    fn clear_with(&mut self, keep_gl: bool) {
        self.stream = None;
        self.video_failed = false;
        self.buffered.clear();
        self.next_cache_poll = Instant::now();
        self.buffering = Buffering::default();
        self.loaded = false;
        self.keep_gl_frame = keep_gl;
        if !keep_gl
            && let Some(gl) = self.client.as_ref().and_then(Client::gl_state)
            && let Ok(mut state) = gl.lock()
        {
            state.clear_frame();
        }
        self.aspect = None;
        self.ended = false;
        self.texture = None;
        self.tracks.clear();
        self.chapters.clear();
        self.position = 0.;
        self.position_at = Instant::now();
        self.duration = 0.;
    }

    pub fn apply(&mut self, action: &Action) -> Result<(), Error> {
        let client = self.client()?;
        match action {
            Action::Load { path, paused, .. } => {
                let file = local_file(path)?;
                client.set("start", "none")?;
                client.set("pause", switch(*paused))?;
                client.command(&["loadfile", &file, "replace"])?;
                self.clear();
                self.paused = *paused;
            }
            Action::Restart => {
                client.command(&["seek", "0", "absolute+exact"])?;
                client.set("pause", "no")?;
                self.buffering = Buffering::default();
                self.position = 0.;
                self.position_at = Instant::now();
                self.paused = false;
                self.ended = false;
            }
            Action::Stop => {
                client.command(&["stop"])?;
                self.clear();
                self.paused = true;
            }
            Action::TogglePause => return self.apply(&Action::SetPaused(!self.paused)),
            Action::SetPaused(paused) => {
                let current = self.display_position();
                client.set("pause", switch(*paused))?;
                if *paused {
                    self.buffering = Buffering::default();
                }
                self.position = current;
                self.position_at = Instant::now();
                self.paused = *paused;
            }
            Action::ToggleMute => {
                client.set("mute", switch(!self.muted))?;
                self.muted = !self.muted;
            }
            Action::VolumeStep(step) => return self.set_volume(self.volume + *step as f64),
            Action::SetSpeed(speed) if speed.is_finite() && *speed > 0. => {
                let current = self.display_position();
                client.set("speed", &speed.to_string())?;
                self.position = current;
                self.position_at = Instant::now();
                self.speed = *speed;
            }
            Action::SeekAbsolute(seconds) | Action::SeekRelative(seconds)
                if seconds.is_finite() =>
            {
                let mode = if matches!(action, Action::SeekAbsolute(_)) {
                    "absolute+exact"
                } else {
                    "relative+exact"
                };
                client.command(&["seek", &seconds.to_string(), mode])?;
                let next = if matches!(action, Action::SeekAbsolute(_)) {
                    *seconds
                } else {
                    self.display_position() + *seconds
                };
                self.position = if self.duration > 0. {
                    next.clamp(0., self.duration)
                } else {
                    next.max(0.)
                };
                self.position_at = Instant::now();
                self.buffering = Buffering::default();
            }
            _ => return Err(Error::Command),
        }
        Ok(())
    }

    pub fn set_volume(&mut self, volume: f64) -> Result<(), Error> {
        if !volume.is_finite() {
            return Err(Error::Command);
        }
        let volume = volume.clamp(0., 200.);
        self.client()?.set("volume", &volume.to_string())?;
        self.volume = volume;
        Ok(())
    }

    pub fn youtube(&self) -> Option<&Stream> {
        self.stream.as_ref().filter(|_| self.loaded)
    }

    pub fn caption(&self, caption: Option<&CaptionFile>) -> Result<(), Error> {
        self.youtube().ok_or(Error::Command)?;
        set_caption(self.client()?, caption)
    }

    pub fn select(&mut self, subtitle: bool, id: Option<i64>) -> Result<(), Error> {
        let value = id.map_or_else(|| "no".to_owned(), |id| id.to_string());
        self.client()?
            .set(if subtitle { "sid" } else { "aid" }, &value)
    }

    pub fn subtitles(&mut self, a: &Appearance) -> Result<(), Error> {
        let client = self.client()?;
        client.set("sub-color", &a.sub_color)?;
        client.set("sub-font-size", &a.sub_font_size.to_string())?;
        client.set(
            "sub-font",
            if a.sub_font.is_empty() {
                "sans-serif"
            } else {
                &a.sub_font
            },
        )
    }
}

fn interpolated_position(
    position: f64,
    since: Instant,
    duration: f64,
    speed: f64,
    advancing: bool,
) -> f64 {
    let mut pos = position;
    if advancing {
        let rate = if speed.is_finite() && speed > 0. {
            speed
        } else {
            1.
        };
        pos += since.elapsed().as_secs_f64() * rate;
    }
    if duration > 0. {
        pos.clamp(0., duration)
    } else {
        pos.max(0.)
    }
}

fn parse_chapters(json: Option<&str>) -> Vec<Chapter> {
    let Some(items) = json
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .and_then(|v| v.as_array().cloned())
    else {
        return Vec::new();
    };
    let mut chapters: Vec<_> = items
        .into_iter()
        .take(512)
        .filter_map(|item| {
            let seconds = item["time"].as_f64()?;
            if !seconds.is_finite() || seconds < 0. {
                return None;
            }
            let start_ms = (seconds * 1000.0).round() as u64;
            let title = item["title"].as_str().unwrap_or_default().trim().to_owned();
            Some(Chapter { start_ms, title })
        })
        .collect();
    chapters.sort_by_key(|c| c.start_ms);
    chapters.dedup_by_key(|c| c.start_ms);
    chapters
}

fn cache_ranges(json: Option<&str>, position: f64, duration: f64) -> Vec<(f64, f64)> {
    let Some(state) = json.and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok()) else {
        return Vec::new();
    };
    let clip = |a: f64, b: f64| {
        let start = a.max(0.);
        let end = b.min(duration);
        (start < end).then_some((start, end))
    };
    let mut ranges: Vec<_> = state["seekable-ranges"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| clip(row["start"].as_f64()?, row["end"].as_f64()?))
        .collect();
    if ranges.is_empty()
        && let Some(end) = state["cache-end"].as_f64()
        && let Some(range) = clip(position, end)
    {
        ranges.push(range);
    }
    ranges
}

fn number(client: &Client, key: &str, fallback: f64) -> f64 {
    client
        .get(key)
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(fallback)
}

#[derive(Clone)]
pub struct VideoTarget(VideoTargetInner);

#[derive(Clone)]
enum VideoTargetInner {
    OpenGl(Arc<std::sync::Mutex<gl::GlState>>),
    Texture(egui::TextureId, Vec2),
}

impl VideoTarget {
    pub fn paint_fitted(&self, ui: &Ui, destination: Rect, radius: u8) {
        match &self.0 {
            VideoTargetInner::OpenGl(gl) => {
                let gl = gl.clone();
                let callback = egui::PaintCallback {
                    rect: destination,
                    callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                        if let Ok(mut state) = gl.lock() {
                            state.paint(painter.gl(), info, painter.intermediate_fbo(), radius);
                        }
                    })),
                };
                ui.painter()
                    .with_clip_rect(destination)
                    .add(egui::Shape::Callback(callback));
            }
            VideoTargetInner::Texture(id, size) => {
                let k = (destination.width() / size.x).min(destination.height() / size.y);
                crate::corners::video(
                    ui,
                    *id,
                    Rect::from_center_size(destination.center(), *size * k),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;
