// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Clear HLS variants and finite media playlists. Never forward a remote manifest to mpv.

use crate::segments::{Resource, Segment, Timeline, media_url, playlist_url};
use std::collections::HashMap;
use url::Url;

const MAX_TEXT: usize = 8 * 1024 * 1024;
const MAX_SEGMENTS: usize = 16_384;
const MAX_TRACKS: usize = 256;

#[derive(Clone)]
pub enum Playlist {
    Master(Vec<Variant>),
    Media(Timeline),
}

#[derive(Clone)]
pub struct Variant {
    pub height: u16,
    pub fps: u16,
    pub bitrate: u64,
    pub url: Url,
    pub audio: Vec<Rendition>,
}

#[derive(Clone)]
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
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn decimal(s: &str) -> Option<f64> {
    if s.len() > 32 || !s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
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
        let (tag, values) = line.split_once(':')?;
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
            // Discard optional subtitles and trick-play tracks without resolving their URIs.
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
                        url,
                        audio: Vec::new(),
                    },
                    attrs.get("AUDIO").copied(),
                ));
            }
            _ => return None,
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
    };
    let mut duration = None;
    let mut byte_range = None;
    let mut discontinuity = false;
    let mut ended = false;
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
        } else if line.starts_with('#') {
            match line.split_once(':')? {
                ("#EXT-X-ALLOW-CACHE", "YES" | "NO") => (),
                (
                    "#EXT-X-MEDIA-SEQUENCE"
                    | "#EXT-X-DISCONTINUITY-SEQUENCE"
                    | "#EXT-X-TARGETDURATION",
                    n,
                ) => {
                    integer(n)?;
                }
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
            });
        }
    }
    (ended
        && !timeline.segments.is_empty()
        && duration.is_none()
        && byte_range.is_none()
        && !discontinuity)
        .then_some(timeline)
}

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
            && !line.starts_with("#EXT-X-VERSION:")
            && !line.starts_with("#EXT-X-PROGRAM-DATE-TIME:")
            && *line != "#EXT-X-PLAYLIST-TYPE:VOD"
            && *line != "#EXT-X-INDEPENDENT-SEGMENTS"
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

    const MASTER: &str = r#"#EXTM3U
#EXT-X-VERSION:6
#EXT-X-INDEPENDENT-SEGMENTS
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="stereo",LANGUAGE="fr",NAME="Français, Canada",URI="fr.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="stereo",LANGUAGE="en",NAME="English",DEFAULT=YES,URI="en.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1280x720,CODECS="avc1.4d401f,mp4a.40.2",FRAME-RATE=59.940,AUDIO="stereo"
https://manifest.googlevideo.com/api/manifest/hls_playlist/id/video/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=640x360,CODECS="avc1.4d401e,mp4a.40.2"
combined.m3u8"#;
    const FILE: &str = "https://cdn.googlevideo.com/videoplayback";
    const VOD: &str = "#EXTM3U
#EXT-X-PLAYLIST-TYPE:VOD
#EXT-X-TARGETDURATION:6
#EXT-X-MEDIA-SEQUENCE:0
#EXTINF:5.125,
https://cdn.googlevideo.com/videoplayback/id/video/sq/0/seg.ts
#EXT-X-DISCONTINUITY
#EXTINF:4.99,
https://cdn.googlevideo.com/videoplayback/id/video/sq/1/seg.ts
#EXT-X-ENDLIST";

    fn read(text: &str) -> Option<Playlist> {
        let base = Url::parse(
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/id/main/index.m3u8",
        )
        .unwrap();
        parse(&base, text)
    }

    #[test]
    fn keeps_combined_and_split_languages_without_splitting_quoted_values() {
        let Playlist::Master(items) = read(&MASTER.replace('\n', "\r\n")).unwrap() else {
            panic!()
        };
        assert_eq!(items.len(), 2);
        let v = &items[0];
        assert_eq!((v.height, v.fps, v.bitrate), (720, 60, 4_000_000));
        assert_eq!(v.audio.len(), 2);
        assert_eq!(v.audio[0].language, "en");
        assert!(v.audio[0].default);
        assert!(v.audio[0].url.path().ends_with("/main/en.m3u8"));
        assert_eq!(v.audio[1].name, "Français, Canada");
        assert_eq!(items[1].height, 360);
        assert!(items[1].audio.is_empty());
    }

    #[test]
    fn skips_optional_metadata_without_resolving_its_references() {
        let header =
            "#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-PROGRAM-DATE-TIME:2026-01-03T12:20:30.000Z";
        let metadata = r#"#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="subs",NAME="English",URI="https://other.invalid/subs"
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=20000,URI="https://other.invalid/trick""#;
        let master = MASTER
            .replace("#EXTM3U", &format!("{header}\n{metadata}"))
            .replace("AUDIO=\"stereo\"", "AUDIO=\"stereo\",SUBTITLES=\"subs\"");
        let Playlist::Master(choices) = read(&master).unwrap() else {
            panic!()
        };
        assert_eq!(choices.len(), 2);
        assert!(
            choices
                .iter()
                .all(|v| v.url.host_str() == Some("manifest.googlevideo.com"))
        );
        assert_eq!(choices[0].audio.len(), 2);
        assert!(
            choices[0]
                .audio
                .iter()
                .all(|a| a.url.host_str() == Some("manifest.googlevideo.com"))
        );
        assert!(read(&master.replace("VOD", "EVENT")).is_none());
        assert!(
            read(&master.replace("BANDWIDTH=20000", "BANDWIDTH=20000,CODECS=\"encv\"")).is_none()
        );
        let media = VOD.replace("#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD", header);
        assert!(matches!(read(&media), Some(Playlist::Media(_))));
        assert!(read(media.trim_end_matches("#EXT-X-ENDLIST")).is_none());
        assert!(read(&VOD.replace("#EXTM3U", &format!("#EXTM3U\n{metadata}"))).is_none());
    }

    #[test]
    fn orders_vod_segments_and_resolves_inclusive_ranges() {
        let Playlist::Media(vod) = read(VOD).unwrap() else {
            panic!()
        };
        assert_eq!(vod.segments.len(), 2);
        assert_eq!(vod.segments[0].duration_ms, 5125);
        assert_eq!(vod.segments[1].duration_ms, 4990);
        assert!(vod.segments[1].discontinuity);
        assert!(vod.init.is_none());
        let mp4 = format!(
            "#EXTM3U
#EXT-X-MAP:URI=\"{FILE}\",BYTERANGE=\"100@0\"
#EXTINF:2,
#EXT-X-BYTERANGE:500@100
{FILE}
#EXTINF:3,
#EXT-X-BYTERANGE:250
{FILE}
#EXT-X-ENDLIST"
        );
        let Playlist::Media(p) = read(&mp4).unwrap() else {
            panic!()
        };
        assert_eq!(p.init.unwrap().range, Some((0, 99)));
        assert_eq!(p.segments[0].file.range, Some((100, 599)));
        assert_eq!(p.segments[1].file.range, Some((600, 849)));
    }

    #[test]
    fn rejects_dangling_ranges_invalid_durations_and_untrusted_resources() {
        for raw in ["0@2", "5", "5@18446744073709551615", "1@-1", "5@", "3@1@1"] {
            assert!(
                read(&VOD.replace(
                    "#EXTINF:5.125,",
                    &format!("#EXTINF:2,\n#EXT-X-BYTERANGE:{raw}")
                ))
                .is_none()
            );
        }
        for item in [
            VOD.replace("#EXTINF:5.125,", "#EXTINF:0,"),
            VOD.replace("#EXTINF:5.125,", "#EXTINF:NaN,"),
            VOD.replace("#EXTINF:5.125,", "#EXTINF:2,\n#EXT-X-BYTERANGE:5@2")
                .replace("#EXTINF:4.99,", "#EXTINF:2,\n#EXT-X-BYTERANGE:3"),
            VOD.replace("#EXT-X-ENDLIST", "#EXTINF:5,\n#EXT-X-ENDLIST"),
            VOD.replace(FILE, "https://other.invalid/videoplayback"),
            VOD.replace(FILE, "file:///test"),
            VOD.replace(FILE, "https://cdn.googlevideo.com/metadata"),
            MASTER.replace("fr.m3u8", "https://other.invalid/index.m3u8"),
            MASTER.replace("combined.m3u8", "http://127.0.0.1/test"),
            MASTER.replace("BANDWIDTH=500000", "BANDWIDTH=5,BANDWIDTH=6"),
            MASTER.replace("AUDIO=\"stereo\"", "AUDIO=\"unknown\""),
        ] {
            assert!(read(&item).is_none());
        }
    }

    #[test]
    fn rejects_protected_live_and_unsupported_references() {
        for directive in [
            "#EXT-X-KEY:METHOD=AES-128,URI=\"key\"",
            "#ext-x-key:METHOD=AES-128,URI=\"key\"",
            "#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI=\"key\"",
            "#EXT-X-SESSION-DATA:DATA-ID=\"test\",URI=\"metadata\"",
            "#EXT-X-PART:DURATION=1,URI=\"part\"",
            "#EXT-X-I-FRAME-STREAM-INF:URI=\"trick.m3u8\"",
        ] {
            for list in [VOD, MASTER] {
                assert!(read(&list.replace("#EXTM3U", &format!("#EXTM3U\n{directive}"))).is_none());
            }
        }
        assert!(read(&VOD.replace("VOD", "EVENT")).is_none());
        assert!(read(VOD.trim_end_matches("#EXT-X-ENDLIST")).is_none());
        assert!(read(&MASTER.replace("avc1", "encv")).is_none());
        assert!(read(&VOD.replace("VOD", "VOD\r#EXT-X-KEY:METHOD=AES-128")).is_none());
        assert!(read(&"X".repeat(MAX_TEXT + 1)).is_none());
    }
}
