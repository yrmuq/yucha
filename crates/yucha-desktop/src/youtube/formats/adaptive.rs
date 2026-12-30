// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Select one finite rendition. Remote playlists never reach the decoder.

use super::{Client, Direct, Error, Formats, Language, Mode, Stream, relay};
use crate::youtube::{
    hls::{self, Playlist},
    segments::{Timeline, Variant},
};
use reqwest::{StatusCode, header::HeaderMap};
use std::{cmp::Reverse, sync::Arc, time::Duration};
use tokio::sync::OnceCell;
use url::Url;

const MAX_LIST: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Sources {
    hls: Option<Url>,
    hls_available_at: Option<std::time::Instant>,
    choices: OnceCell<Vec<Choice>>,
    ready: Vec<Choice>,
    headers: HeaderMap,
}

enum Source {
    Ready(Arc<Timeline>),
    Playlist(Url),
}

struct Choice {
    height: u16,
    fps: u16,
    bitrate: u64,
    video: Source,
    audio: Vec<(Language, Source)>,
}

fn language(key: String, name: String) -> Language {
    Language {
        label: if name.trim().is_empty() {
            key.clone()
        } else {
            name
        },
        key,
        damaged: false,
    }
}

impl Sources {
    pub(super) fn new(
        hls: Option<Url>,
        hls_available_at: Option<std::time::Instant>,
        dash: Vec<Variant>,
    ) -> Self {
        let dash = dash
            .into_iter()
            .map(|v| Choice {
                height: v.height,
                fps: v.fps,
                bitrate: v.bitrate,
                video: Source::Ready(Arc::new(v.video)),
                audio: v
                    .audio
                    .into_iter()
                    .map(|a| (language(a.language, a.name), Source::Ready(a.audio)))
                    .collect(),
            })
            .collect();
        Self {
            hls,
            hls_available_at,
            choices: OnceCell::new(),
            ready: dash,
            headers: HeaderMap::new(),
        }
    }

    pub(super) fn configure(&mut self, headers: HeaderMap, variants: Vec<hls::Variant>) {
        self.headers = headers;
        self.ready.extend(choices(Playlist::Master(variants)));
    }

    pub(super) fn is_empty(&self) -> bool {
        self.hls.is_none() && self.ready.is_empty()
    }

    pub(super) fn expanded(&self) -> bool {
        !self.ready.is_empty() || self.choices.get().is_some()
    }

    fn known(&self) -> impl Iterator<Item = &Choice> {
        self.ready
            .iter()
            .chain(self.choices.get().into_iter().flatten())
    }

    pub(super) fn heights<'a>(&'a self, key: Option<&'a str>) -> impl Iterator<Item = u16> + 'a {
        self.known()
            .filter(move |v| v.selected(key).is_some())
            .map(|v| v.height)
    }

    async fn hls(&self, client: &Client) -> Result<&[Choice], Error> {
        let Some(url) = &self.hls else { return Ok(&[]) };
        self.choices
            .get_or_try_init(|| async {
                let playlist = load(client, url, &self.headers).await?;
                Ok(choices(playlist))
            })
            .await
            .map(Vec::as_slice)
    }
}

fn choices(playlist: Playlist) -> Vec<Choice> {
    match playlist {
        Playlist::Master(list) => list
            .into_iter()
            .map(|v| Choice {
                height: v.height,
                fps: v.fps,
                bitrate: v.bitrate,
                video: Source::Playlist(v.url),
                audio: v
                    .audio
                    .into_iter()
                    .map(|a| (language(a.language, a.name), Source::Playlist(a.url)))
                    .collect(),
            })
            .collect(),
        Playlist::Media(timeline) => vec![Choice {
            height: 0,
            fps: 0,
            bitrate: 0,
            video: Source::Ready(Arc::new(timeline)),
            audio: vec![],
        }],
    }
}

async fn load(client: &Client, url: &Url, headers: &HeaderMap) -> Result<Playlist, Error> {
    if !crate::youtube::segments::is_hls_url(url) {
        return Err(Error::Unavailable);
    }
    let mut res = client
        .get(url.clone())
        .headers(headers.clone())
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| Error::Network)?;
    match res.status() {
        StatusCode::OK => (),
        StatusCode::TOO_MANY_REQUESTS => return Err(Error::TryLater),
        StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => return Err(Error::MediaDenied),
        code if code.is_server_error() || code == StatusCode::REQUEST_TIMEOUT => {
            return Err(Error::Network);
        }
        _ => return Err(Error::Unavailable),
    }
    // Relative rendition and segment paths refer to the playlist after redirects.
    let base = res.url().clone();
    if !crate::youtube::segments::is_hls_url(&base)
        || res.content_length().is_some_and(|s| s > MAX_LIST as u64)
    {
        return Err(Error::Unavailable);
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| Error::Network)? {
        if chunk.len() > MAX_LIST - body.len() {
            return Err(Error::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || hls::parse(&base, std::str::from_utf8(&body).ok()?))
        .await
        .map_err(|_| Error::Playback)?
        .filter(|playlist| match playlist {
            Playlist::Master(_) => true,
            Playlist::Media(timeline) => !timeline.is_live,
        })
        .ok_or(Error::Unavailable)
}

impl Source {
    async fn timeline(&self, client: &Client, headers: &HeaderMap) -> Result<Timeline, Error> {
        match self {
            Self::Ready(t) => Ok(t.as_ref().clone()),
            Self::Playlist(url) => match load(client, url, headers).await? {
                Playlist::Media(t) => Ok(t),
                Playlist::Master(_) => Err(Error::Unavailable),
            },
        }
    }
}

impl Choice {
    fn selected(&self, audio: Option<&str>) -> Option<usize> {
        match audio {
            None => Some(0),
            Some(key) => self
                .audio
                .iter()
                .position(|(language, _)| language.key == key),
        }
    }

    fn selection(&self, height: u16, audio: Option<&str>, mode: &Mode) -> Option<usize> {
        let exact = matches!(mode, Mode::Switch | Mode::Recover(_));
        if self.height > height || (exact && self.height != height) {
            return None;
        }
        self.selected(audio)
    }

    async fn tracks(
        &self,
        client: &Client,
        selected: usize,
        headers: &HeaderMap,
    ) -> Result<(Timeline, Option<Timeline>), Error> {
        let video = self.video.timeline(client, headers);
        let audio = async {
            match self.audio.get(selected) {
                None => Ok(None),
                Some((_, track)) => track.timeline(client, headers).await.map(Some),
            }
        };
        let (video, audio) = tokio::try_join!(video, audio)?;
        let length = |t: &Timeline| t.segments.iter().map(|s| s.duration_ms).sum::<u64>();
        if audio
            .as_ref()
            .is_some_and(|a| length(a).abs_diff(length(&video)) > 1500)
        {
            return Err(Error::Playback);
        }
        Ok((video, audio))
    }
}

fn rank<'a>(
    list: impl IntoIterator<Item = &'a Choice>,
    height: u16,
    audio: Option<&str>,
    mode: &Mode,
) -> Vec<(&'a Choice, usize)> {
    let mut ranked: Vec<_> = list
        .into_iter()
        .filter_map(|v| Some((v, v.selection(height, audio, mode)?)))
        .collect();
    ranked.sort_by_key(|(v, _)| Reverse((v.height, !v.audio.is_empty(), v.fps, v.bitrate)));
    ranked
}

impl Formats {
    pub(in crate::youtube) async fn open_adaptive(
        &self,
        client: &Client,
        height: u16,
        audio: Option<&str>,
        mode: &Mode,
        allow_direct: bool,
        trace: Option<&crate::diagnostics::Trace>,
    ) -> Result<Stream, Error> {
        let direct = self
            .selected(audio)
            .ok()
            .filter(|_| allow_direct)
            .and_then(|i| self.ranked(height, mode, i).first().map(|v| v.height));
        let recover_direct = matches!(mode, Mode::Recover(r) if !r.segmented());
        let fast = direct == Some(height) && !recover_direct;
        let mut failure = Error::Unavailable;
        let known_backup = self
            .adaptive
            .known()
            .any(|v| v.selection(height, audio, mode).is_some());
        if fast {
            let fallback = known_backup
                || (self.adaptive.hls.is_some() && self.adaptive.choices.get().is_none());
            match self
                .open_direct(
                    client,
                    height,
                    audio,
                    mode,
                    Direct::Normal { fallback },
                    trace,
                )
                .await
            {
                Err(error @ (Error::Playback | Error::MediaDenied | Error::Unavailable)) => {
                    failure = error
                }
                result => return result,
            }
        }

        // Wait for any required HLS pre-roll delay before starting the master playlist timeout.
        if self.adaptive.hls.is_some() && self.adaptive.choices.get().is_none() {
            super::wait_preroll(self.adaptive.hls_available_at, trace).await;
        }
        // Do not make playable direct or DASH streams wait for an optional master playlist.
        let fetch = self.adaptive.hls(client);
        let master = if (!fast && direct.is_some()) || known_backup {
            tokio::time::timeout(Duration::from_secs(2), fetch)
                .await
                .unwrap_or(Err(Error::Timeout))
        } else {
            fetch.await
        };
        if let Err(error) = master {
            if error == Error::MediaDenied
                && let Some(trace) = trace
            {
                trace.record("YouTube HLS denied");
            }
            if error == Error::TryLater {
                return Err(error);
            }
            if self.adaptive.ready.is_empty() && (direct.is_none() || fast) {
                return Err(if failure == Error::Unavailable {
                    error
                } else {
                    failure
                });
            }
        }
        let candidates = rank(self.adaptive.known(), height, audio, mode);
        let direct_first = !fast
            && !recover_direct
            && direct.is_some_and(|h| candidates.first().is_none_or(|(v, _)| v.height <= h));
        if direct_first {
            match self
                .open_direct(
                    client,
                    height,
                    audio,
                    mode,
                    Direct::Normal {
                        fallback: !candidates.is_empty(),
                    },
                    trace,
                )
                .await
            {
                Err(error @ (Error::Playback | Error::MediaDenied | Error::Unavailable)) => {
                    failure = error
                }
                result => return result,
            }
        }
        let backup = direct.is_some() && !fast && !direct_first;
        let count = candidates.len().min(4);
        let pool = relay::segments::Pool::new(client, &self.adaptive.headers);
        let open = |i: usize| {
            let (v, selected) = candidates[i];
            let pool = pool.clone();
            async move {
                let start = async {
                    let (video, sound) = v.tracks(client, selected, &self.adaptive.headers).await?;
                    let duration =
                        Duration::from_millis(video.segments.iter().map(|s| s.duration_ms).sum());
                    if self.duration.is_some_and(|d| duration < d / 2) {
                        return Err(Error::Playback);
                    }
                    let relay = relay::segments::start(
                        pool,
                        video,
                        sound,
                        matches!(mode, Mode::Prepare | Mode::Recover(_)),
                    )
                    .await?;
                    Ok((relay, duration))
                };
                let result = if backup || i + 1 < count {
                    tokio::time::timeout(Duration::from_secs(5), start)
                        .await
                        .unwrap_or(Err(Error::Timeout))
                } else {
                    start.await
                };
                let (relay, duration) = result?;
                let key = (v.audio.len() > 1).then(|| v.audio[selected].0.key.as_str());
                let qualities = self.qualities(v.height, key);
                Ok(Stream {
                    video_id: self.video_id.clone(),
                    title: self.title.clone(),
                    duration: self.duration.or(Some(duration)),
                    chapters: self.chapters.clone(),
                    height: v.height,
                    fps: v.fps,
                    qualities,
                    audio: v.audio.iter().map(|(lang, _)| lang.clone()).collect(),
                    selected,
                    captions: self.captions.clone(),
                    valid_until: self.valid_until,
                    relay,
                })
            }
        };
        // Full initial segments often take longer than direct range headers. Only
        // overlap a second choice for active playback, using the same download cap.
        let retry = |error| {
            matches!(
                error,
                Error::Unavailable | Error::Playback | Error::Timeout | Error::Network
            )
        };
        let result = relay::first_ready(
            count,
            if matches!(mode, Mode::Play | Mode::AfterLogin(_)) {
                2
            } else {
                1
            },
            Duration::from_millis(1500),
            open,
            retry,
            failure,
        )
        .await;
        if matches!(result, Err(Error::MediaDenied))
            && let Some(trace) = trace
        {
            trace.record("YouTube HLS denied");
        }
        if backup
            && result
                .as_ref()
                .is_err_and(|e| retry(*e) || *e == Error::MediaDenied)
        {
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
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_quality_and_language_are_not_silently_replaced() {
        let url =
            Url::parse("https://manifest.googlevideo.com/api/manifest/hls_variant/index.m3u8")
                .unwrap();
        let playlist = hls::parse(
            &url,
            r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="English",LANGUAGE="en",URI="en.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="Russian",LANGUAGE="ru",DEFAULT=YES,URI="ru.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=400000,RESOLUTION=640x360
low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2400000,RESOLUTION=1280x720,AUDIO="a"
hd.m3u8"#,
        )
        .unwrap();
        let list = choices(playlist);
        assert!(rank(&list, 480, None, &Mode::Switch).is_empty());
        assert_eq!(rank(&list, 480, None, &Mode::Play)[0].0.height, 360);
        assert!(rank(&list, 480, Some("ru"), &Mode::Play).is_empty());
        let (v, i) = rank(&list, 720, None, &Mode::Play)[0];
        assert_eq!(v.audio[i].0.key, "ru");
        assert!(
            matches!(&v.video, Source::Playlist(video) if *video == url.join("hd.m3u8").unwrap())
        );
        assert!(
            matches!(&v.audio[i].1, Source::Playlist(audio) if *audio == url.join("ru.m3u8").unwrap())
        );
        assert_eq!(rank(&list, 720, Some("en"), &Mode::Switch)[0].1, 1);
        assert!(rank(&list, 720, Some("de"), &Mode::Switch).is_empty());
        let mut formats = Formats::new("cached".into());
        formats.adaptive = Sources::new(Some(url), None, Vec::new());
        assert!(!formats.expanded_manifest());
        assert!(formats.adaptive.choices.set(list).is_ok());
        assert!(formats.expanded_manifest());
        assert_eq!(formats.qualities(360, None), [720, 360]);
        assert_eq!(formats.qualities(720, Some("ru")), [720]);
    }
}
