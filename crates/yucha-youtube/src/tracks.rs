// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Direct-format, audio, subtitle, and live/VOD stream parsing adapted from yt-dlp 2026.12.12.

use crate::{
    Error, check_video,
    expiry::{self, Clock},
    metadata::{LiveStatus, compute_live_status},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{cmp::Reverse, collections::HashSet};
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub url: Url,
    pub itag: u32,
    pub length: Option<u64>,
    pub bitrate: u64,
    pub damaged: bool,
    pub ext: String,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub user_agent: Option<String>,
    #[serde(skip)]
    pub available_at: Option<std::time::Instant>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Video {
    pub track: Track,
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub mime: String,
    pub combined: bool,
    pub hdr: bool,
    pub quality: i8,
    pub source_preference: i8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audio {
    pub track: Track,
    pub id: String,
    pub language: String,
    pub name: String,
    pub default: bool,
    pub original: bool,
    pub descriptive: bool,
    pub channels: u64,
    pub sample_rate: u64,
    pub drc: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caption {
    pub language: String,
    pub name: String,
    pub url: Url,
    pub automatic: bool,
    pub translatable: bool,
}

impl Caption {
    /// Return a YouTube timedtext URL auto-translated to `target_lang` (e.g. `"ru"`, `"en"`),
    /// if the caption track is marked translatable.
    pub fn translated_url(&self, target_lang: &str) -> Option<Url> {
        if !self.translatable
            || target_lang.is_empty()
            || target_lang.len() > 35
            || !target_lang
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
        let mut url = self.url.clone();
        url.query_pairs_mut().append_pair("tlang", target_lang);
        Some(url)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Streams {
    pub video: Vec<Video>,
    pub audio: Vec<Audio>,
    pub captions: Vec<Caption>,
    pub hls: Option<Url>,
    pub hls_user_agent: Option<String>,
    #[serde(skip)]
    pub hls_available_at: Option<std::time::Instant>,
    pub dash_url: Option<Url>,
    pub dash: Vec<crate::segments::Variant>,
    pub is_live: bool,
    pub live_status: LiveStatus,
    #[serde(skip)]
    pub valid_until: Option<std::time::Instant>,
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

pub(crate) fn https(raw: &str) -> Option<Url> {
    if raw.len() > 32768 || raw.bytes().any(|b| b.is_ascii_control() || b == b'\\') {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn parse_codecs(mime: &str) -> (String, Option<String>, Option<String>) {
    let base = mime.split(';').next().unwrap_or_default().trim();
    let ext = match base {
        "video/mp4" => "mp4",
        "audio/mp4" => "m4a",
        "video/webm" | "audio/webm" => "webm",
        "video/3gpp" => "3gp",
        _ => "bin",
    }
    .to_owned();
    let mut vcodec = None;
    let mut acodec = None;
    for part in mime.split(';').skip(1) {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case("codecs") {
            continue;
        }
        for codec in v.trim().trim_matches('"').split(',') {
            let c = codec.trim();
            if c.is_empty() {
                continue;
            }
            let prefix = c.split('.').next().unwrap_or_default();
            if matches!(
                prefix,
                "mp4a" | "opus" | "vorbis" | "ac-3" | "ec-3" | "ac-4" | "flac" | "dtsc"
            ) {
                acodec.get_or_insert_with(|| c.to_owned());
            } else {
                vcodec.get_or_insert_with(|| c.to_owned());
            }
        }
    }
    (ext, vcodec, acodec)
}

impl Track {
    fn parse(
        item: &Value,
        mime: &str,
        duration: Option<u64>,
        origin: Option<std::time::Instant>,
    ) -> Option<Self> {
        if [
            "drmFamilies",
            "drmTrackType",
            "drmSystems",
            "licenseInfos",
            "targetDurationSec",
        ]
        .iter()
        .any(|key| item.get(key).is_some())
        {
            return None;
        }
        let url = crate::locations::media(item)?;
        let itag = u32::try_from(number(&item["itag"])?).ok()?;
        if itag == 0 {
            return None;
        }
        let (ext, vcodec, acodec) = parse_codecs(mime);
        let available_at = origin
            .zip(item.get("_yucha_ready_ms").and_then(Value::as_u64))
            .map(|(start, ms)| start + std::time::Duration::from_millis(ms));
        Some(Self {
            url,
            itag,
            length: number(&item["contentLength"]).filter(|n| *n > 0),
            bitrate: number(&item["averageBitrate"])
                .filter(|n| *n > 0)
                .or_else(|| number(&item["bitrate"]))
                .unwrap_or_default(),
            damaged: number(&item["approxDurationMs"])
                .filter(|ms| *ms != 0)
                .zip(duration)
                .is_some_and(|(ms, s)| ms < (s / 2).saturating_mul(1000)),
            ext,
            vcodec,
            acodec,
            user_agent: item
                .get("_yucha_ua")
                .and_then(Value::as_str)
                .map(str::to_owned),
            available_at,
        })
    }
}

fn caption(item: &Value, id: &str) -> Option<Caption> {
    let base = item["baseUrl"].as_str()?;
    let url = if base.starts_with("/api/timedtext?") {
        https(&format!("https://www.youtube.com{base}"))?
    } else if base.starts_with("//") {
        https(&format!("https:{base}"))?
    } else {
        https(base)?
    };
    let automatic = item["kind"] == "asr";
    let translatable = item["isTranslatable"] == true;
    let vss_id = item["vssId"]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 38);
    let mut language = match vss_id {
        Some(id) => id.strip_prefix('.').unwrap_or(id).replace('.', "-"),
        None => item["languageCode"].as_str()?.to_owned(),
    };
    if automatic && language.starts_with("a-") {
        language.drain(..2);
    }
    if !matches!(url.host_str()?, "www.youtube.com" | "youtube.com")
        || url.path() != "/api/timedtext"
        || url
            .query_pairs()
            .any(|(k, v)| k == "tlang" || (k == "v" && v != id))
        || language.is_empty()
        || language.len() > 35
        || !language
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    let name = item
        .pointer("/name/simpleText")
        .or_else(|| item.pointer("/name/runs/0/text"))
        .and_then(Value::as_str)
        .unwrap_or(&language);
    let name = if automatic {
        name.strip_suffix(" (auto-generated)").unwrap_or(name)
    } else {
        name
    };
    Some(Caption {
        name: name.chars().take(100).collect(),
        language,
        url,
        automatic,
        translatable,
    })
}

fn captions(player: &Value, id: &str, clock: &Clock) -> (Vec<Caption>, Option<String>) {
    let mut tracks = Vec::new();
    let mut language = None;
    let mut seen = HashSet::new();
    if let Some(items) = player
        .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")
        .and_then(Value::as_array)
    {
        for item in items.iter().take(256) {
            let Some(track) = caption(item, id).filter(|c| clock.fresh(&c.url)) else {
                continue;
            };
            if language.is_none() && track.automatic && track.translatable {
                language = Some(track.language.clone());
            }
            if seen.insert((track.language.clone(), track.automatic, track.url.clone())) {
                tracks.push(track);
            }
        }
    }
    (tracks, language)
}

fn quality(item: &Value, itag: u32) -> i8 {
    let mut quality = item["quality"].as_str().unwrap_or_default();
    if itag == 17 {
        quality = "tiny";
    } else if matches!(quality, "" | "tiny") {
        quality = item["audioQuality"].as_str().unwrap_or(quality);
    }
    const LEVELS: [&str; 14] = [
        "tiny",
        "audio_quality_ultralow",
        "audio_quality_low",
        "audio_quality_medium",
        "audio_quality_high",
        "small",
        "medium",
        "large",
        "hd720",
        "hd1080",
        "hd1440",
        "hd2160",
        "hd2880",
        "highres",
    ];
    let rank = LEVELS
        .iter()
        .position(|q| quality.eq_ignore_ascii_case(q))
        .map_or(-1, |i| i as i8);
    rank * 2 - i8::from(item["isDrc"] == true)
}

fn source_preference(item: &Value, itag: u32) -> i8 {
    let premium = item["qualityLabel"]
        .as_str()
        .is_some_and(|s| s.contains("Premium"));
    (if itag == 22 { -5 } else { -1 }) + if premium { 100 } else { 0 }
}

impl Streams {
    pub fn has_direct(&self) -> bool {
        self.video
            .iter()
            .any(|v| v.combined || !self.audio.is_empty())
    }

    pub fn has_playable(&self) -> bool {
        self.has_direct() || self.hls.is_some() || !self.dash.is_empty() || self.dash_url.is_some()
    }

    pub fn parse(player: &Value, id: &str) -> Result<Self, Error> {
        Self::with_dash(player, id, Vec::new(), None)
    }

    pub(crate) fn with_dash(
        player: &Value,
        id: &str,
        mut dash: Vec<crate::segments::Variant>,
        origin: Option<std::time::Instant>,
    ) -> Result<Self, Error> {
        check_video(player, id)?;
        let live_status = compute_live_status(player);
        let is_live = live_status == LiveStatus::IsLive;
        let clock = Clock::new();
        let data = &player["streamingData"];
        let mut lifetime = expiry::lifetime(data);
        if lifetime == Some(0) {
            return Err(Error::NoDirectStreams);
        }
        let mut shared_audio = std::collections::HashMap::new();
        dash.retain_mut(|variant| {
            let video_lifetime = clock.timeline_expiry(&variant.video);
            if video_lifetime == Some(0) {
                return false;
            }
            let separate = !variant.audio.is_empty();
            variant.audio.retain(|audio| {
                let left = *shared_audio
                    .entry(std::sync::Arc::as_ptr(&audio.audio))
                    .or_insert_with(|| clock.timeline_expiry(&audio.audio));
                if left == Some(0) {
                    return false;
                }
                lifetime = lifetime.into_iter().chain(left).min();
                true
            });
            if separate && variant.audio.is_empty() {
                return false;
            }
            lifetime = lifetime.into_iter().chain(video_lifetime).min();
            true
        });
        let hls = data["hlsManifestUrl"]
            .as_str()
            .and_then(|raw| crate::segments::manifest_url(raw, false))
            .filter(|url| clock.fresh(url));
        let hls_user_agent = hls.as_ref().and_then(|_| {
            data.get("_yucha_hls_ua")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let hls_available_at = hls.as_ref().and_then(|_| {
            origin
                .zip(data.get("_yucha_hls_ready_ms").and_then(Value::as_u64))
                .map(|(start, ms)| start + std::time::Duration::from_millis(ms))
        });
        let dash_url = data["dashManifestUrl"]
            .as_str()
            .and_then(|raw| crate::segments::manifest_url(raw, true))
            .filter(|url| clock.fresh(url));
        let duration = if is_live {
            None
        } else {
            [
                "/videoDetails/lengthSeconds",
                "/microformat/playerMicroformatRenderer/lengthSeconds",
            ]
            .into_iter()
            .filter_map(|path| number(player.pointer(path)?))
            .find(|&n| n > 0)
        };
        let (captions, original_language) = captions(player, id, &clock);
        let mut video = Vec::new();
        let mut audio = Vec::new();
        for (field, combined_hint) in [("adaptiveFormats", false), ("formats", true)] {
            let Some(items) = data[field].as_array() else {
                continue;
            };
            for item in items.iter().take(512) {
                if item["type"] == "FORMAT_STREAM_TYPE_OTF" {
                    continue;
                }
                let Some(mime) = item["mimeType"].as_str() else {
                    continue;
                };
                let Some(track) = Track::parse(item, mime, duration, origin) else {
                    continue;
                };
                if !clock.fresh(&track.url) {
                    continue;
                }
                let client_tag = item
                    .get("_yucha_client")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let quality = quality(item, track.itag);
                let info = &item["audioTrack"];
                let key = info["id"]
                    .as_str()
                    .filter(|s| s.len() <= 100)
                    .unwrap_or_default();
                let drc = item["isDrc"] == true;
                if mime.starts_with("video/") {
                    let Some(height) = number(&item["height"]).filter(|v| (1..=16384).contains(v))
                    else {
                        continue;
                    };
                    let width = number(&item["width"])
                        .and_then(|v| u16::try_from(v).ok())
                        .unwrap_or_default();
                    let fps = number(&item["fps"])
                        .and_then(|v| u16::try_from(v).ok())
                        .filter(|&v| v > 1)
                        .unwrap_or_default();
                    let hdr = matches!(
                        item.pointer("/colorInfo/transferCharacteristics")
                            .and_then(Value::as_str),
                        Some(
                            "COLOR_TRANSFER_CHARACTERISTICS_SMPTEST2084"
                                | "COLOR_TRANSFER_CHARACTERISTICS_ARIB_STD_B67"
                        )
                    );
                    let combined = combined_hint || track.acodec.is_some();
                    video.push((
                        client_tag,
                        key,
                        drc,
                        Video {
                            quality,
                            source_preference: source_preference(item, track.itag),
                            track,
                            width,
                            height: height as u16,
                            fps,
                            mime: mime.to_owned(),
                            combined,
                            hdr,
                        },
                    ));
                } else if mime.starts_with("audio/") {
                    let name = info["displayName"].as_str().unwrap_or_default();
                    let lower = name.to_ascii_lowercase();
                    let descriptive = lower.contains("descriptive");
                    let mut language = key.split('.').next().unwrap_or_default().to_owned();
                    if descriptive {
                        if !language.is_empty() {
                            language.push('-');
                        }
                        language.push_str("desc");
                    } else if language.is_empty()
                        && let Some(original) = &original_language
                    {
                        language.clone_from(original);
                    }
                    audio.push((
                        client_tag,
                        quality,
                        Audio {
                            track,
                            id: key.to_owned(),
                            language,
                            name: name.chars().take(100).collect(),
                            default: info["audioIsDefault"] == true,
                            original: !descriptive && lower.contains("original"),
                            descriptive,
                            channels: number(&item["audioChannels"]).unwrap_or_default(),
                            sample_rate: number(&item["audioSampleRate"]).unwrap_or_default(),
                            drc,
                        },
                    ));
                }
            }
        }
        if hls.is_none()
            && dash.is_empty()
            && dash_url.is_none()
            && !video.iter().any(|(.., v)| v.combined || !audio.is_empty())
        {
            return Err(Error::NoDirectStreams);
        }
        audio.sort_by_key(|(_, quality, a)| {
            Reverse((
                !a.track.damaged,
                !a.descriptive,
                a.original,
                a.default,
                *quality,
                a.channels,
                a.track.bitrate,
                a.sample_rate,
            ))
        });
        let mut languages = HashSet::new();
        let mut audio_formats = HashSet::new();
        let audio: Vec<_> = audio
            .into_iter()
            .filter_map(|(client_tag, _, a)| {
                if !a.track.damaged {
                    languages.insert(a.language.clone());
                } else if languages.contains(&a.language) {
                    return None;
                }
                audio_formats
                    .insert((client_tag, a.track.itag, a.id.clone(), a.drc))
                    .then_some(a)
            })
            .collect();
        video.sort_by_key(|(.., v)| {
            Reverse((
                !v.track.damaged,
                v.track.itag != 17,
                v.height,
                v.quality,
                v.fps,
                v.source_preference,
                v.track.bitrate,
            ))
        });
        let mut video_formats = HashSet::new();
        let video: Vec<_> = video
            .into_iter()
            .filter_map(|(client_tag, key, drc, v)| {
                video_formats
                    .insert((
                        client_tag,
                        v.track.itag,
                        key,
                        drc,
                        v.height,
                        v.fps,
                        v.combined,
                        v.hdr,
                        v.mime.clone(),
                    ))
                    .then_some(v)
            })
            .collect();
        let urls = video
            .iter()
            .map(|v| &v.track.url)
            .chain(audio.iter().map(|a| &a.track.url))
            .chain(captions.iter().map(|c| &c.url))
            .chain(&hls)
            .chain(&dash_url);
        let valid_until = clock.reuse_until(lifetime, urls);
        Ok(Self {
            valid_until,
            video,
            audio,
            captions,
            hls,
            hls_user_agent,
            hls_available_at,
            dash_url,
            dash,
            is_live,
            live_status,
        })
    }

    pub fn caption_candidates(&self, locale: &str) -> Vec<&Caption> {
        let base = |s: &str| {
            s.split(['.', '-', '_'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
        };
        let system = base(locale);
        let mut result: Vec<_> = self
            .captions
            .iter()
            .filter(|c| {
                let lang = base(&c.language);
                lang == "en" || lang == system
            })
            .collect();
        result.sort_by_key(|c| (c.language.as_str(), c.automatic));
        result
    }

    pub fn preferred_captions(&self, locale: &str) -> Vec<&Caption> {
        let mut result = self.caption_candidates(locale);
        result.dedup_by_key(|c| c.language.as_str());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn allows_live_hls_streams_and_extracts_codecs() {
        let data = json!({
            "playabilityStatus": {"status": "OK", "liveStreamability": {"liveStreamabilityRenderer": {}}},
            "videoDetails": {"videoId": "abcdefghijk", "isLive": true, "isLiveContent": true, "title": "Live"},
            "streamingData": {
                "hlsManifestUrl": "https://manifest.googlevideo.com/api/manifest/hls_variant/id/live/index.m3u8"
            }
        });
        let streams = Streams::parse(&data, "abcdefghijk").unwrap();
        assert!(streams.is_live);
        assert_eq!(streams.live_status, LiveStatus::IsLive);
        assert!(streams.hls.is_some());
    }

    #[test]
    fn caption_auto_translation_appends_tlang() {
        let cap = Caption {
            language: "en".into(),
            name: "English".into(),
            url: Url::parse("https://www.youtube.com/api/timedtext?v=abcdefghijk&lang=en").unwrap(),
            automatic: false,
            translatable: true,
        };
        assert_eq!(
            cap.translated_url("ru").unwrap().as_str(),
            "https://www.youtube.com/api/timedtext?v=abcdefghijk&lang=en&tlang=ru"
        );
    }
}
