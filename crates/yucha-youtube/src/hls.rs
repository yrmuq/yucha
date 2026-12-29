// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Clear HLS master and VOD/Live media playlists.

use crate::segments::{Resource, Segment, Timeline, media_url, playlist_url};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use url::Url;

const MAX_TEXT: usize = 8 * 1024 * 1024;
const MAX_SEGMENTS: usize = 32_768;
const MAX_TRACKS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Playlist {
    Master(Vec<Variant>),
    Media(Timeline),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variant {
    pub height: u16,
    pub fps: u16,
    pub bitrate: u64,
    pub codecs: Option<String>,
    pub url: Url,
    pub audio: Vec<Rendition>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rendition {
    pub language: String,
    pub name: String,
    pub default: bool,
    pub url: Url,
}

fn attributes(mut input: &str) -> Option<HashMap<&str, &str>> {
    let mut fields = HashMap::new();
    loop {
        let (key, value) = input.split_once('=')?;
        let key = key.trim();
        if key.is_empty()
            || matches!(key, "KEYFORMAT" | "METHOD")
            || fields.len() == 64
            || !key
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'-')
        {
            return None;
        }
        let value = value.trim_start();
        let (field, rest) = if let Some(quoted) = value.strip_prefix('"') {
            quoted.split_once('"')?
        } else {
            value.split_at(value.find(',').unwrap_or(value.len()))
        };
        if field.is_empty() || fields.insert(key, field).is_some() {
            return None;
        }
        let rest = rest.trim_start();
        if rest.is_empty() {
            return Some(fields);
        }
        input = rest.strip_prefix(',')?;
    }
}

fn integer(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn decimal(s: &str) -> Option<f64> {
    if s.is_empty() || s.len() > 32 || !s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    s.parse().ok()
}

fn rendition(base: &Url, fields: &HashMap<&str, &str>) -> Option<Rendition> {
    let language = fields.get("LANGUAGE").copied().unwrap_or("und");
    if language.len() > 35
        || !language
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    let mut language = language.to_owned();
    if fields.get("CHARACTERISTICS").is_some_and(|s| {
        s.split(',')
            .any(|v| v == "public.accessibility.describes-video")
    }) {
        language.push_str("-desc");
    }
    Some(Rendition {
        language,
        name: fields.get("NAME")?.chars().take(100).collect(),
        default: fields.get("DEFAULT").copied() == Some("YES"),
        url: playlist_url(base, fields.get("URI")?)?,
    })
}

fn master<'a>(base: &Url, mut lines: impl Iterator<Item = &'a str>) -> Option<Vec<Variant>> {
    let mut groups: HashMap<&str, Vec<Rendition>> = HashMap::new();
    let mut variants = Vec::new();
    let mut count = 0;
    while let Some(line) = lines.next() {
        count += 1;
        if count > MAX_TRACKS {
            return None;
        }
        let Some((tag, values)) = line.split_once(':') else {
            continue;
        };
        let attrs = attributes(values)?;
        if attrs.get("CODECS").is_some_and(|s| {
            s.split(',').any(|codec| {
                let prefix = codec.trim().split('.').next().unwrap_or_default();
                prefix.eq_ignore_ascii_case("encv") || prefix.eq_ignore_ascii_case("enca")
            })
        }) {
            return None;
        }
        match tag {
            "#EXT-X-I-FRAME-STREAM-INF" => {
                attrs.get("URI")?;
                integer(attrs.get("BANDWIDTH")?).filter(|&n| n > 0)?;
            }
            "#EXT-X-MEDIA" => match *attrs.get("TYPE")? {
                "AUDIO" => {
                    let group = groups.entry(*attrs.get("GROUP-ID")?).or_default();
                    if attrs.contains_key("URI") {
                        group.push(rendition(base, &attrs)?);
                    }
                }
                "SUBTITLES" if attrs.contains_key("URI") => (),
                "CLOSED-CAPTIONS" if !attrs.contains_key("URI") => (),
                _ => return None,
            },
            "#EXT-X-STREAM-INF" => {
                let url = playlist_url(base, lines.next()?)?;
                if attrs.contains_key("URI") {
                    return None;
                }
                let Some(size) = attrs.get("RESOLUTION") else {
                    continue;
                };
                let (width, height) = size.split_once('x')?;
                let height = integer(height)?;
                if !(1..=16_384).contains(&integer(width)?) || !(1..=16_384).contains(&height) {
                    return None;
                }
                let fps = match attrs.get("FRAME-RATE") {
                    None => 0,
                    Some(raw) => {
                        decimal(raw).filter(|v| (1.0..=1000.0).contains(v))?.round() as u16
                    }
                };
                let bitrate = integer(attrs.get("BANDWIDTH")?).filter(|&n| n > 0)?;
                variants.push((
                    Variant {
                        height: height as u16,
                        fps,
                        bitrate,
                        codecs: attrs.get("CODECS").map(|s| (*s).to_owned()),
                        url,
                        audio: Vec::new(),
                    },
                    attrs.get("AUDIO").copied(),
                ));
            }
            "#EXT-X-KEY" | "#EXT-X-SESSION-KEY" | "#EXT-X-SESSION-DATA" => return None,
            _ => (),
        }
    }
    let mut tracks = Vec::new();
    let mut budget = 2 * MAX_TEXT;
    for (mut variant, audio) in variants {
        budget = budget.checked_sub(variant.url.as_str().len())?;
        if let Some(group) = audio {
            let renditions = groups.get(group)?;
            for item in renditions {
                budget = budget
                    .checked_sub(item.url.as_str().len() + item.name.len() + item.language.len())?;
            }
            variant.audio.clone_from(renditions);
            variant.audio.sort_by_key(|r| !r.default);
        }
        tracks.push(variant);
    }
    (!tracks.is_empty()).then_some(tracks)
}

fn range(raw: &str, previous: Option<&Resource>, url: &Url) -> Option<(u64, u64)> {
    let (length, first) = match raw.split_once('@') {
        Some((length, start)) => (length, integer(start)?),
        None => {
            let last = previous.filter(|r| r.url == *url)?.range?.1;
            (raw, last.checked_add(1)?)
        }
    };
    let length = integer(length).filter(|&n| n > 0)?;
    Some((first, first.checked_add(length)? - 1))
}

fn media<'a>(base: &Url, lines: impl Iterator<Item = &'a str>) -> Option<Timeline> {
    let mut timeline = Timeline {
        init: None,
        segments: Vec::new(),
        is_live: true,
        media_sequence: 0,
        target_duration_sec: None,
    };
    let mut duration = None;
    let mut byte_range = None;
    let mut discontinuity = false;
    let mut ended = false;
    let mut next_seq = 0u64;
    let mut budget = 2 * MAX_TEXT;
    for line in lines {
        if ended {
            return None;
        }
        if let Some(raw) = line.strip_prefix("#EXTINF:") {
            let seconds = decimal(raw.split(',').next()?)?;
            let millis = (seconds * 1000.).round() as u64;
            if !(1..=86_400_000).contains(&millis) || duration.replace(millis).is_some() {
                return None;
            }
        } else if let Some(raw) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            if byte_range.replace(raw).is_some() {
                return None;
            }
        } else if let Some(raw) = line.strip_prefix("#EXT-X-MAP:") {
            let attrs = attributes(raw)?;
            let url = media_url(base, attrs.get("URI")?)?;
            budget = budget.checked_sub(url.as_str().len())?;
            let range = match attrs.get("BYTERANGE") {
                Some(raw) => Some(range(raw, None, &url)?),
                None => None,
            };
            if let Some(init) = &timeline.init {
                if init.url != url || init.range != range {
                    return None;
                }
            } else {
                if !timeline.segments.is_empty() {
                    return None;
                }
                timeline.init = Some(Resource { url, range });
            }
        } else if line == "#EXT-X-DISCONTINUITY" {
            discontinuity = true;
        } else if line == "#EXT-X-ENDLIST" {
            ended = true;
            timeline.is_live = false;
        } else if line.starts_with('#') {
            let (tag, val) = line.split_once(':').unwrap_or((line, ""));
            match tag {
                "#EXT-X-KEY" | "#EXT-X-SESSION-KEY" | "#EXT-X-SESSION-DATA" => return None,
                "#EXT-X-PLAYLIST-TYPE" => match val.trim() {
                    "VOD" | "EVENT" => (),
                    _ => return None,
                },
                "#EXT-X-ALLOW-CACHE" => {
                    if !matches!(val.trim(), "YES" | "NO") {
                        return None;
                    }
                }
                "#EXT-X-MEDIA-SEQUENCE" => {
                    let seq = integer(val.trim())?;
                    timeline.media_sequence = seq;
                    next_seq = seq;
                }
                "#EXT-X-TARGETDURATION" => {
                    timeline.target_duration_sec = Some(integer(val.trim())?);
                }
                "#EXT-X-DISCONTINUITY-SEQUENCE" => {
                    integer(val.trim())?;
                }
                "#EXT-X-PROGRAM-DATE-TIME"
                | "#EXT-X-VERSION"
                | "#EXT-X-INDEPENDENT-SEGMENTS"
                | "#EXT-X-START"
                | "#EXT-X-SERVER-CONTROL"
                | "#EXT-X-PART-INF"
                | "#EXT-X-PRELOAD-HINT"
                | "#EXT-X-RENDITION-REPORT"
                | "#EXT-X-PART"
                | "#EXT-X-CUE-OUT"
                | "#EXT-X-CUE-IN"
                | "#EXT-X-DATERANGE" => (),
                _ => return None,
            }
        } else {
            if timeline.segments.len() == MAX_SEGMENTS {
                return None;
            }
            let url = media_url(base, line)?;
            budget = budget.checked_sub(url.as_str().len())?;
            let range = match byte_range.take() {
                Some(raw) => Some(range(raw, timeline.segments.last().map(|s| &s.file), &url)?),
                None => None,
            };
            timeline.segments.push(Segment {
                duration_ms: duration.take()?,
                discontinuity: std::mem::take(&mut discontinuity),
                file: Resource { url, range },
                sequence: Some(next_seq),
            });
            next_seq = next_seq.saturating_add(1);
        }
    }
    (!timeline.segments.is_empty() && duration.is_none() && byte_range.is_none())
        .then_some(timeline)
}

/// Parse an HLS master or media playlist (supports both VOD and Live playlists).
pub fn parse(base: &Url, text: &str) -> Option<Playlist> {
    if text.len() > MAX_TEXT
        || text
            .bytes()
            .any(|b| b.is_ascii_control() && !matches!(b, b'\r' | b'\n'))
    {
        return None;
    }
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next()? != "#EXTM3U" || lines.clone().any(|l| l.len() > 65536 || l.contains('\r')) {
        return None;
    }
    let entries = lines.filter(|line| {
        !line.is_empty()
            && (!line.starts_with('#')
                || line
                    .as_bytes()
                    .get(..4)
                    .is_some_and(|s| s.eq_ignore_ascii_case(b"#EXT")))
    });
    if entries.clone().any(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
        master(base, entries).map(Playlist::Master)
    } else {
        media(base, entries).map(Playlist::Media)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE_MEDIA: &str = "#EXTM3U
#EXT-X-VERSION:3
#EXT-X-TARGETDURATION:5
#EXT-X-MEDIA-SEQUENCE:420
#EXTINF:5.000,
https://cdn.googlevideo.com/videoplayback/id/live/sq/420/seg.ts
#EXTINF:5.000,
https://cdn.googlevideo.com/videoplayback/id/live/sq/421/seg.ts";

    #[test]
    fn parses_live_hls_playlist_without_endlist() {
        let base = Url::parse(
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/id/live/index.m3u8",
        )
        .unwrap();
        let Playlist::Media(tl) = parse(&base, LIVE_MEDIA).unwrap() else {
            panic!("expected media playlist");
        };
        assert!(tl.is_live);
        assert_eq!(tl.media_sequence, 420);
        assert_eq!(tl.target_duration_sec, Some(5));
        assert_eq!(tl.segments.len(), 2);
        assert_eq!(tl.segments[0].sequence, Some(420));
        assert_eq!(tl.segments[1].sequence, Some(421));
    }

    #[test]
    fn rejects_encrypted_playlists() {
        let base = Url::parse(
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/id/live/index.m3u8",
        )
        .unwrap();
        let encrypted =
            LIVE_MEDIA.replace("#EXTM3U", "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"");
        assert!(parse(&base, &encrypted).is_none());
    }
}
