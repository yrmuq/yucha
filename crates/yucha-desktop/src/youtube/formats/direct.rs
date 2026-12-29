// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Adapt the original yt-dlp information dictionary to the local player.

use super::{Caption, Error, Formats, Track, Video, adaptive};
use crate::youtube::{Chapter, expiry::Clock, hls, segments, ytdlp::AGENT};
use reqwest::header::{
    ACCEPT, ACCEPT_LANGUAGE, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT,
};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc, time::Duration};
use url::Url;

fn items(value: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn label(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn positive(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && *n > 0.0)
}

fn location(raw: &str) -> Option<Url> {
    if raw.len() > 32768
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
    {
        return None;
    }
    Url::parse(raw).ok()
}

// Forward the media headers chosen by yt-dlp, never cookies or authorization.
fn headers(info: &Value, row: &Value) -> HeaderMap {
    let mut result = HeaderMap::new();
    result.insert(USER_AGENT, HeaderValue::from_static(AGENT));
    for field in [&info["http_headers"], &row["http_headers"]] {
        let Some(pairs) = field.as_object() else {
            continue;
        };
        for (key, val) in pairs {
            let raw = label(val);
            if raw.is_empty() || raw.len() > 2048 {
                continue;
            }
            let header = match key.to_ascii_lowercase().as_str() {
                "user-agent" => USER_AGENT,
                "accept" => ACCEPT,
                "accept-language" => ACCEPT_LANGUAGE,
                "origin" if raw == "https://www.youtube.com" => ORIGIN,
                "referer" if raw == "https://www.youtube.com/" => REFERER,
                _ => continue,
            };
            if let Ok(value) = HeaderValue::from_str(raw) {
                result.insert(header, value);
            }
        }
    }
    result
}

fn has_codec(field: &Value) -> bool {
    !matches!(label(field), "" | "none" | "images")
}

fn language(row: &Value) -> (String, String) {
    let mut key = label(&row["language"]).chars().take(40).collect::<String>();
    let note = label(&row["format_note"]);
    let mut name = note
        .split(" - ")
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(100)
        .collect::<String>();
    if name.to_ascii_lowercase().contains("descriptive") && !key.ends_with("-desc") {
        key.push_str("-desc");
    }
    if matches!(name.as_str(), "" | "low" | "medium" | "high" | "Default") {
        name.clone_from(&key);
    }
    (key, name)
}

fn format_number(id: &str) -> u32 {
    id.split(['-', '.'])
        .next()
        .and_then(|s| s.parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or_else(|| {
            id.bytes().fold(0x811c9dc5u32, |n, b| {
                (n ^ u32::from(b)).wrapping_mul(16777619)
            })
        })
}

fn chapters(info: &Value, duration: Option<Duration>) -> Vec<Chapter> {
    let mut result = Vec::new();
    for (i, ch) in items(&info["chapters"]).take(2048).enumerate() {
        let Some(seconds) = ch["start_time"]
            .as_f64()
            .filter(|n| (0.0..1.0e9).contains(n))
        else {
            continue;
        };
        let start_ms = (seconds * 1000.0).round() as u64;
        if duration.is_some_and(|d| d.as_millis() <= start_ms as u128) {
            continue;
        }
        let title = label(&ch["title"]).trim();
        let title = if title.is_empty() {
            format!("Chapter {:02}", i + 1)
        } else {
            title.chars().take(300).collect()
        };
        result.push(Chapter { start_ms, title });
    }
    result.sort_by_key(|ch| ch.start_ms);
    result.dedup_by_key(|ch| ch.start_ms);
    result
}

// Accept only finite MP4 fragment lists returned by yt-dlp. No remote MPD is opened.
fn timeline(row: &Value, base: &Url, budget: &mut usize) -> Option<segments::Timeline> {
    let list = row["fragments"].as_array()?;
    if !(1..=16_384).contains(&list.len()) || !matches!(label(&row["ext"]), "m4a" | "mp4") {
        return None;
    }
    let mut init = None;
    let mut parts = Vec::new();
    for (i, part) in list.iter().enumerate() {
        let raw = part["url"].as_str().or_else(|| part["path"].as_str())?;
        let url = segments::media_url(base, raw)?;
        *budget = budget.checked_sub(url.as_str().len())?;
        let range = if let Some(value) = part.get("range") {
            let (a, b) = value.as_str()?.split_once('-')?;
            let (a, b) = (a.parse::<u64>().ok()?, b.parse::<u64>().ok()?);
            if a > b {
                return None;
            }
            Some((a, b))
        } else {
            None
        };
        let file = segments::Resource { url, range };
        if i == 0 && part["duration"].is_null() {
            init = Some(file);
            continue;
        }
        let ms = (positive(&part["duration"])? * 1000.).round() as u64;
        if !(1..=86_400_000).contains(&ms) {
            return None;
        }
        parts.push(segments::Segment {
            duration_ms: ms,
            file,
            discontinuity: false,
        });
    }
    (!parts.is_empty() && init.is_some()).then_some(segments::Timeline {
        init,
        segments: parts,
    })
}

fn captions(out: &mut Formats, info: &Value, id: &str, clock: &Clock, urls: &mut Vec<Url>) {
    let Some(subs) = info["requested_subtitles"].as_object() else {
        return;
    };
    for (key, sub) in subs.iter().take(256) {
        if key == "live_chat" {
            continue;
        }
        let Some(url) = location(label(&sub["url"])) else {
            continue;
        };
        if !clock.fresh(&url) || url.query_pairs().any(|(k, v)| k == "v" && v != id) {
            continue;
        }
        let automatic = !info["subtitles"].get(key).is_some_and(Value::is_array)
            || url
                .query_pairs()
                .any(|(k, v)| k == "tlang" || (k == "kind" && v == "asr"));
        if let Some(mut caption) = Caption::new(key, label(&sub["name"]), automatic, url.as_str()) {
            urls.push(url);
            caption.headers = headers(info, sub);
            out.caption(caption);
        }
    }
}

impl Formats {
    pub(in crate::youtube) fn from_info(data: &[u8], id: &str) -> Result<Self, Error> {
        let info: Value = serde_json::from_slice(data).map_err(|_| Error::Player)?;
        if info["id"] != id
            || info["is_live"] == true
            || info["has_drm"] == true
            || matches!(
                label(&info["live_status"]),
                "is_live" | "is_upcoming" | "post_live"
            )
            || !matches!(label(&info["_type"]), "" | "video")
            || !matches!(label(&info["extractor_key"]), "" | "Youtube")
        {
            return Err(Error::Unavailable);
        }
        let mut out = Self::new(label(&info["title"]).to_owned());
        out.video_id = id.to_owned();
        out.duration = positive(&info["duration"])
            .filter(|n| *n < 1.0e9)
            .map(Duration::from_secs_f64);
        out.chapters = chapters(&info, out.duration);
        let mut selected: HashSet<&str> = items(&info["requested_formats"])
            .chain(items(&info["requested_downloads"]))
            .filter_map(|r| r["format_id"].as_str())
            .flat_map(|ids| ids.split('+'))
            .collect();
        if selected.is_empty()
            && let Some(s) = info["format_id"].as_str()
        {
            selected.extend(s.split('+'));
        }
        // yt-dlp sorts formats from worst to best. Keep requested tracks first within a quality.
        let mut rows: Vec<_> = items(&info["formats"]).rev().take(1024).collect();
        if rows.is_empty() {
            rows.push(&info)
        }
        rows.sort_by_key(|row| !selected.contains(label(&row["format_id"])));
        let clock = Clock::new();
        let mut urls = Vec::new();
        let mut hls_master = None;
        let mut hls_video = Vec::new();
        let mut hls_audio = Vec::new();
        let mut dash = Vec::new();
        let mut dash_audio = Vec::new();
        let mut budget = 24 * 1024 * 1024;
        let mut shortest = None;
        let mut adaptive_headers = None;
        let mut seen = HashSet::new();
        for row in rows {
            if row["has_drm"] == true || row["is_live"] == true {
                continue;
            }
            let video = has_codec(&row["vcodec"]);
            let audio = has_codec(&row["acodec"]);
            let height = positive(&row["height"])
                .filter(|n| *n <= 16384.)
                .unwrap_or_default() as u16;
            if video && height == 0 || !video && !audio {
                continue;
            }
            let Some(url) = location(label(&row["url"])).filter(|u| clock.fresh(u)) else {
                continue;
            };
            let fid = label(&row["format_id"]);
            let preferred = selected.contains(fid);
            let fps = positive(&row["fps"]).unwrap_or_default().round().min(1000.) as u16;
            let bitrate = (positive(&row["tbr"]).unwrap_or_default() * 1000.) as u64;
            let (lang, name) = language(row);
            if !seen.insert((fid, lang.clone(), url.clone())) {
                continue;
            }
            let protocol = label(&row["protocol"]);
            if matches!(protocol, "m3u8" | "m3u8_native") && segments::is_hls_url(&url) {
                adaptive_headers.get_or_insert_with(|| headers(&info, row));
                if hls_master.is_none() {
                    hls_master = location(label(&row["manifest_url"]))
                        .filter(|u| segments::is_hls_url(u) && clock.fresh(u) && u != &url);
                }
                urls.push(url.clone());
                if video {
                    hls_video.push((
                        hls::Variant {
                            height,
                            fps,
                            bitrate,
                            url,
                            audio: Vec::new(),
                        },
                        audio,
                        label(&row["manifest_url"]),
                    ));
                } else {
                    hls_audio.push((
                        hls::Rendition {
                            language: lang,
                            name,
                            default: preferred,
                            url,
                        },
                        label(&row["manifest_url"]),
                    ));
                }
                continue;
            }
            if row["fragments"].as_array().is_some_and(|l| !l.is_empty()) {
                if protocol != "http_dash_segments" || audio && video {
                    continue;
                }
                let base = location(label(&row["fragment_base_url"])).unwrap_or(url);
                if !segments::is_media_url(&base) {
                    continue;
                }
                let Some(t) = timeline(row, &base, &mut budget) else {
                    continue;
                };
                let expiry = clock.timeline_expiry(&t);
                if expiry == Some(0) {
                    continue;
                }
                shortest = shortest.into_iter().chain(expiry).min();
                adaptive_headers.get_or_insert_with(|| headers(&info, row));
                if video {
                    dash.push(segments::Variant {
                        height,
                        fps,
                        bitrate,
                        video: t,
                        audio: Vec::new(),
                    });
                } else if !dash_audio
                    .iter()
                    .any(|a: &segments::Rendition| a.language == lang)
                {
                    dash_audio.push(segments::Rendition {
                        language: lang,
                        name,
                        default: preferred,
                        audio: Arc::new(t),
                    });
                }
                continue;
            }
            if !matches!(protocol, "" | "https") || !segments::is_media_url(&url) {
                continue;
            }
            let Some(track) = Track::new(
                url.as_str(),
                headers(&info, row),
                row["filesize"].as_u64(),
                format_number(fid),
            ) else {
                continue;
            };
            urls.push(url);
            let damaged = positive(&row["duration"])
                .zip(out.duration)
                .is_some_and(|(len, total)| len < total.as_secs_f64() / 2.);
            if video {
                out.video.push(Video {
                    track,
                    height,
                    fps,
                    preferred,
                    muxed: audio,
                    damaged,
                });
            } else {
                out.audio(&lang, &name, damaged, track);
            }
        }
        let mut pairing_budget = 8 * 1024 * 1024usize;
        let hls_variants: Vec<_> = hls_video
            .into_iter()
            .filter_map(|(mut v, muxed, source)| {
                if !muxed {
                    let mut seen = HashSet::new();
                    v.audio = hls_audio
                        .iter()
                        .filter(|(a, master)| *master == source && seen.insert(&a.language))
                        .take(64)
                        .map_while(|(a, _)| {
                            pairing_budget =
                                pairing_budget.checked_sub(a.url.as_str().len() + 256)?;
                            Some(a.clone())
                        })
                        .collect();
                }
                (muxed || !v.audio.is_empty()).then_some(v)
            })
            .collect();
        dash_audio.sort_by_key(|a| !a.default);
        dash_audio.truncate(64);
        if dash_audio.is_empty() {
            dash.clear()
        }
        for video in &mut dash {
            video.audio.clone_from(&dash_audio)
        }
        // yt-dlp already expanded these playlists. Avoid a duplicate master request on startup.
        if !hls_variants.is_empty() {
            hls_master = None;
        }
        urls.extend(hls_master.iter().cloned());
        out.adaptive = adaptive::Sources::new(hls_master, dash);
        out.adaptive.configure(
            adaptive_headers.unwrap_or_else(|| headers(&info, &Value::Null)),
            hls_variants,
        );
        if out.videos().next().is_none() && out.adaptive.is_empty() {
            return Err(Error::Player);
        }
        captions(&mut out, &info, id, &clock, &mut urls);
        out.valid_until = clock.reuse_until(shortest, urls.iter());
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const ID: &str = "abcdefghijk";

    fn info() -> Value {
        json!({
           "id":ID,"title":"Test","duration":120,
           "chapters":[{"start_time":0,"title":"Start"},{"start_time":62.125,"title":"Next"},{"start_time":121}],
           "formats":[
              {"format_id":"18","height":360,"url":"https://v.googlevideo.com/videoplayback?itag=18","vcodec":"avc1","acodec":"mp4a"},
              {"format_id":"136","height":720,"url":"https://v.googlevideo.com/videoplayback?itag=136","vcodec":"avc1","acodec":"none"},
              {"format_id":"137","height":1080,"url":"https://v.googlevideo.com/videoplayback?itag=137","vcodec":"avc1","acodec":"none"},
              {"format_id":"140","language":"en","url":"https://v.googlevideo.com/videoplayback?itag=140","acodec":"mp4a","vcodec":"none"},
              {"format_id":"251","language":"en","url":"https://v.googlevideo.com/videoplayback?itag=251","acodec":"opus","vcodec":"none"},
              {"format_id":"251-1","language":"ru","url":"https://v.googlevideo.com/videoplayback?itag=251-1","acodec":"opus","vcodec":"none"}
           ],
           "subtitles":{"en":[]},
           "requested_subtitles":{
              "en":{"url":"https://www.youtube.com/api/timedtext?v=abcdefghijk&fmt=vtt"},
              "ru":{"url":"https://www.youtube.com/api/timedtext?v=abcdefghijk&fmt=vtt&tlang=ru"},
              "live_chat":{"url":"https://www.youtube.com/api/timedtext?v=abcdefghijk&fmt=vtt"},
              "de":{"url":"https://www.youtube.com/api/timedtext?v=12345678901&fmt=vtt"}
           },
           "requested_formats":[{"format_id":"136"},{"format_id":"140"}]
        })
    }

    #[test]
    fn maps_requested_tracks_quality_switches_subtitles_and_chapters() {
        let out = Formats::from_info(info().to_string().as_bytes(), ID).unwrap();
        assert!(out.pick(360).unwrap().muxed);
        assert!(out.pick(720).unwrap().preferred);
        assert_eq!(out.pick(1080).unwrap().height, 1080);
        assert_eq!(out.audio.len(), 2);
        assert_eq!(out.audio[0].0.key, "en");
        assert_eq!(out.audio[0].1.len(), 2);
        assert_eq!(out.selected(Some("ru")).unwrap(), Some(1));
        assert_eq!(out.captions.len(), 2);
        assert!(out.captions.iter().any(|c| c.key == "ru" && c.automatic));
        assert!(out.captions.iter().any(|c| c.key == "en" && !c.automatic));
        assert_eq!(out.chapters.len(), 2);
        assert_eq!(out.chapters[1].start_ms, 62125);
    }

    #[test]
    fn restricts_media_headers_and_rejects_unrelated_or_unsafe_results() {
        let mut src = info();
        src["http_headers"] =
            json!({"User-Agent":"default","Cookie":"private","Authorization":"secret"});
        let h = headers(
            &src,
            &json!({"http_headers":{"User-Agent":"selected","Host":"example.org"}}),
        );
        assert_eq!(h.len(), 1);
        assert_eq!(h[USER_AGENT], "selected");
        assert!(Formats::from_info(src.to_string().as_bytes(), "12345678901").is_err());
        src["is_live"] = json!(true);
        assert!(Formats::from_info(src.to_string().as_bytes(), ID).is_err());
        src["is_live"] = json!(false);
        src["formats"] = json!([{"url":"https://127.0.0.1/videoplayback","height":720,"vcodec":"vp9","acodec":"opus"}]);
        assert!(Formats::from_info(src.to_string().as_bytes(), ID).is_err());
    }
}
