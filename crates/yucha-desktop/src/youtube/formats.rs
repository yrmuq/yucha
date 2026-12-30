// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

mod adaptive;
mod direct;

pub(super) use direct::{adapt, client_error};

use super::{
    Caption, Error, Language, Mode, Stream,
    relay::{self, Track},
};
use reqwest::{
    Client,
    header::{HeaderMap, HeaderValue},
};

#[derive(PartialEq, Eq)]
enum Direct {
    Normal { fallback: bool },
    Replacement,
}

struct Video {
    track: Track,
    height: u16,
    fps: u16,
    codec: u8,
    quality: i8,
    source_preference: i8,
    muxed: bool,
    damaged: bool,
}

pub(super) struct Formats {
    pub(super) title: String,
    pub(super) valid_until: Option<std::time::Instant>,
    video_id: String,
    chapters: Vec<yucha_youtube::Chapter>,
    duration: Option<std::time::Duration>,
    video: Vec<Video>,
    audio: Vec<(Language, Vec<Track>)>,
    captions: Vec<Caption>,
    adaptive: adaptive::Sources,
}

fn media_headers(agent: &str) -> Result<HeaderMap, Error> {
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_str(agent).map_err(|_| Error::Unavailable)?,
    );
    headers.insert(
        reqwest::header::ACCEPT,
        HeaderValue::from_static("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"),
    );
    headers.insert(
        reqwest::header::ACCEPT_LANGUAGE,
        HeaderValue::from_static("en-us,en;q=0.5"),
    );
    Ok(headers)
}

async fn wait_preroll(
    until: Option<std::time::Instant>,
    trace: Option<&crate::diagnostics::Trace>,
) {
    if let Some(target) = until {
        let wait = target.saturating_duration_since(std::time::Instant::now());
        if !wait.is_zero() {
            if let Some(trace) = trace {
                trace.record("YouTube preroll wait");
            }
            tokio::time::sleep(wait).await;
        }
    }
}

impl Formats {
    pub(super) fn new(title: String) -> Self {
        Self {
            title: title
                .chars()
                .take(400)
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            valid_until: None,
            video_id: String::new(),
            chapters: Vec::new(),
            duration: None,
            video: Vec::new(),
            audio: Vec::new(),
            captions: Vec::new(),
            adaptive: adaptive::Sources::default(),
        }
    }

    pub(super) fn reusable(&self) -> bool {
        self.valid_until
            .is_none_or(|until| std::time::Instant::now() < until)
    }

    fn add_soundtracks(
        &mut self,
        audio: &[yucha_youtube::Audio],
        captions: &[&yucha_youtube::Caption],
        track: impl Fn(&yucha_youtube::Track) -> Option<Track>,
    ) {
        for a in audio {
            if let Some(t) = track(&a.track) {
                self.audio(&a.language, &a.name, a.track.damaged, t);
            }
        }
        for sub in captions {
            if let Some(caption) =
                Caption::new(&sub.language, &sub.name, sub.automatic, sub.url.as_str())
            {
                self.caption(caption);
            }
        }
    }

    fn video(&mut self, track: Track, video: &yucha_youtube::Video) {
        let (height, fps, codec, muxed, hdr) = (
            video.height,
            video.fps,
            video.mime.as_str(),
            video.combined,
            video.hdr,
        );
        if height == 0 {
            return;
        }
        let codec = if codec.contains("avc") {
            2
        } else if codec.contains("vp9") || codec.contains("vp09") {
            1
        } else {
            0
        };
        self.video.push(Video {
            track,
            height,
            fps,
            codec: codec + 4 * u8::from(!hdr),
            quality: if video.track.itag == 17 {
                i8::MIN
            } else {
                video.quality
            },
            source_preference: video.source_preference,
            muxed,
            damaged: video.track.damaged,
        });
    }

    // The source lists multiple encodings of each language, best first.
    fn audio(&mut self, key: &str, name: &str, damaged: bool, track: Track) {
        if let Some((lang, encodings)) = self.audio.iter_mut().find(|(lang, _)| lang.key == key) {
            lang.damaged &= damaged;
            encodings.push(track);
            return;
        }
        let label = if name.is_empty() { key } else { name };
        self.audio.push((
            Language {
                damaged,
                key: key.to_owned(),
                label: label.to_owned(),
            },
            vec![track],
        ));
    }

    fn caption(&mut self, caption: Caption) {
        if let Some(old) = self.captions.iter_mut().find(|c| c.key == caption.key) {
            if caption.preferred_to(old) {
                *old = caption;
            }
        } else {
            self.captions.push(caption);
        }
    }

    fn videos(&self) -> impl Iterator<Item = &Video> {
        self.video
            .iter()
            .filter(|v| v.muxed || !self.audio.is_empty())
    }

    fn ranked(&self, height: u16, mode: &Mode, selected: Option<usize>) -> Vec<&Video> {
        let fixed = matches!(mode, Mode::Switch | Mode::Recover(_));
        let short_audio = self
            .audio
            .get(selected.unwrap_or_default())
            .is_some_and(|(lang, _)| lang.damaged);
        let mut videos: Vec<_> = self
            .videos()
            .filter(|v| selected.is_none() || !v.muxed)
            .filter(|v| v.height <= height && (!fixed || v.height == height))
            .collect();
        // Compare only candidates that respect the requested language and quality.
        let intact = |v: &&Video| !v.damaged && (v.muxed || !short_audio);
        if videos.iter().any(intact) {
            videos.retain(intact);
        }
        // bestvideo[height<=H]+bestaudio/best[height<=H] from the stable player.
        videos.sort_by_key(|v| {
            let avoid = matches!(mode, Mode::Recover(r) if r.avoid(&v.track, false));
            (
                v.muxed,
                std::cmp::Reverse(v.height),
                avoid,
                std::cmp::Reverse((v.quality, v.fps, v.source_preference, v.codec)),
            )
        });
        videos
    }

    #[cfg(test)]
    pub(super) fn split_fixture(video: Track, audio: [Track; 2]) -> Self {
        let mut formats = Self::new("fixture".to_owned());
        formats.video.push(Video {
            track: video,
            height: 720,
            fps: 30,
            codec: 5,
            quality: 0,
            source_preference: -1,
            muxed: false,
            damaged: false,
        });
        for track in audio {
            formats.audio("en", "English", false, track);
        }
        formats
    }

    #[cfg(test)]
    fn pick(&self, height: u16) -> Result<&Video, Error> {
        self.ranked(height, &Mode::Play, None)
            .first()
            .copied()
            .ok_or(Error::Unavailable)
    }

    pub async fn open(
        &self,
        client: &Client,
        height: u16,
        audio: Option<&str>,
        mode: &Mode,
        trace: Option<&crate::diagnostics::Trace>,
    ) -> Result<Stream, Error> {
        if self.adaptive.is_empty() {
            return self
                .open_direct(
                    client,
                    height,
                    audio,
                    mode,
                    Direct::Normal { fallback: false },
                    trace,
                )
                .await;
        }
        self.open_adaptive(client, height, audio, mode, true, trace)
            .await
    }

    fn selected(&self, audio: Option<&str>) -> Result<Option<usize>, Error> {
        audio
            .map(|key| {
                self.audio
                    .iter()
                    .position(|(lang, _)| lang.key == key)
                    .ok_or(Error::Unavailable)
            })
            .transpose()
    }

    fn qualities(&self, height: u16, key: Option<&str>) -> Vec<u16> {
        let direct = self.selected(key).is_ok();
        let mut qualities: Vec<_> = self
            .videos()
            .filter(|v| key.is_none() || direct && !v.muxed)
            .map(|v| v.height)
            .chain(self.adaptive.heights(key))
            .filter(|&h| h > 0 && (h >= 480 || h == height || !self.adaptive.is_empty()))
            .collect();
        qualities.sort_unstable_by(|a, b| b.cmp(a));
        qualities.dedup();
        qualities
    }

    pub(super) fn expanded_manifest(&self) -> bool {
        self.adaptive.expanded()
    }

    pub(super) fn has_manifest(&self) -> bool {
        !self.adaptive.is_empty()
    }

    pub(super) async fn replace_direct(
        &self,
        client: &Client,
        height: u16,
        audio: Option<&str>,
        mode: &Mode,
        trace: Option<&crate::diagnostics::Trace>,
    ) -> Result<Stream, Error> {
        if !matches!(mode, Mode::Recover(_)) || !self.reusable() {
            return Err(Error::Unavailable);
        }
        // Leave time to refresh the player if these cached alternatives stall too.
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            self.open_direct(client, height, audio, mode, Direct::Replacement, trace),
        )
        .await
        .unwrap_or(Err(Error::Timeout))
    }

    async fn open_direct(
        &self,
        client: &Client,
        height: u16,
        audio: Option<&str>,
        mode: &Mode,
        strategy: Direct,
        trace: Option<&crate::diagnostics::Trace>,
    ) -> Result<Stream, Error> {
        let requested = self.selected(audio)?;
        let selected = requested.unwrap_or_default();
        let mut videos = self.ranked(height, mode, requested);
        if videos.is_empty() {
            return Err(Error::Unavailable);
        }
        let tracks = self
            .audio
            .get(selected)
            .map_or(&[][..], |(_, tracks)| tracks.as_slice());
        let mut sound: Vec<_> = tracks.iter().collect();
        if let Mode::Recover(recovery) = mode {
            if strategy == Direct::Replacement {
                sound.retain(|track| !recovery.avoid(track, true));
                videos.retain(|video| {
                    (video.muxed || !sound.is_empty()) && !recovery.avoid(&video.track, false)
                });
                if videos.is_empty() {
                    return Err(Error::Unavailable);
                }
            } else {
                sound.sort_by_key(|track| recovery.avoid(track, true));
            }
        }
        // Include alternate-client and lower-bitrate encodings of the same soundtrack.
        sound.truncate(6);
        let mut failure = Error::Playback;
        for muxed in [false, true] {
            let Some(best) = videos.iter().find(|v| v.muxed == muxed).map(|v| v.height) else {
                continue;
            };
            let mut candidates: Vec<_> = videos
                .iter()
                .copied()
                .filter(|v| v.muxed == muxed && v.height == best)
                .take(4)
                .collect();
            if let Some(lower) = videos.iter().find(|v| v.muxed == muxed && v.height < best) {
                candidates.push(lower);
            }
            let tracks: Vec<_> = candidates.iter().map(|v| &v.track).collect();
            let audio = if muxed { &[][..] } else { sound.as_slice() };
            let ready_at = candidates
                .first()
                .and_then(|v| v.track.available_at())
                .into_iter()
                .chain(audio.first().and_then(|a| a.available_at()))
                .max();
            wait_preroll(ready_at, trace).await;
            // Reserve time for a combined stream or a manifest after this group stalls.
            let fallback = matches!(strategy, Direct::Normal { fallback: true })
                || (!muxed && videos.iter().any(|v| v.muxed));
            let (relay, index) = match relay::start_candidates(
                client,
                &tracks,
                audio,
                // Retry a stalled stream only after both initial ranges are readable.
                matches!(mode, Mode::Prepare | Mode::Recover(_)),
                fallback.then_some(std::time::Duration::from_secs(8)),
            )
            .await
            {
                Err(Error::MediaDenied) => {
                    failure = Error::MediaDenied;
                    continue;
                }
                Err(Error::Playback) => continue,
                result => result?,
            };
            let video = candidates[index];
            let choices = if muxed {
                &[][..]
            } else {
                self.audio.as_slice()
            };
            let key = (choices.len() > 1).then(|| choices[selected].0.key.as_str());
            let qualities = self.qualities(video.height, key);
            return Ok(Stream {
                title: self.title.clone(),
                video_id: self.video_id.clone(),
                chapters: self.chapters.clone(),
                duration: self.duration,
                height: video.height,
                fps: video.fps,
                qualities,
                audio: choices.iter().map(|(lang, _)| lang.clone()).collect(),
                selected,
                captions: self.captions.clone(),
                valid_until: self.valid_until,
                relay,
            });
        }
        if failure == Error::MediaDenied
            && let Some(trace) = trace
        {
            trace.record("YouTube direct denied");
        }
        Err(failure)
    }
}
