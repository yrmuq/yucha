// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Direct-format, audio and subtitle handling from YoutubeIE._extract_formats_and_subtitles.

use super::{
    Error, check_video,
    expiry::{self, Clock},
};
use serde_json::Value;
use std::{cmp::Reverse, collections::HashSet};
use url::Url;

pub struct Track {
    pub url: Url,
    pub itag: u32,
    pub length: Option<u64>,
    pub bitrate: u64,
    pub damaged: bool,
}

pub struct Video {
    pub track: Track,
    pub height: u16,
    pub fps: u16,
    pub mime: String,
    pub combined: bool,
    pub hdr: bool,
}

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

#[derive(Clone)]
pub struct Caption {
    pub language: String,
    pub name: String,
    pub url: Url,
    pub automatic: bool,
}

pub struct Streams {
    pub video: Vec<Video>,
    pub audio: Vec<Audio>,
    pub captions: Vec<Caption>,
    pub hls: Option<Url>,
    pub dash: Vec<crate::segments::Variant>,
    /// Latest safe time to reuse these media locations for a new playback session.
    pub valid_until: Option<std::time::Instant>,
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

pub(super) fn https(raw: &str) -> Option<Url> {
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

impl Track {
    fn parse(item: &Value, duration: Option<u64>) -> Option<Self> {
        if [
            "signatureCipher",
            "cipher",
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
        let url = https(item["url"].as_str()?)?;
        if !crate::segments::is_media_url(&url) {
            return None;
        }
        let itag = u32::try_from(number(&item["itag"])?).ok()?;
        if itag == 0 {
            return None;
        }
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
                .is_some_and(|(ms, s)| ms < s.saturating_mul(500)),
        })
    }
}

fn caption(item: &Value, id: &str) -> Option<Caption> {
    let url = https(item["baseUrl"].as_str()?)?;
    let language = item["languageCode"].as_str()?;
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
        .unwrap_or(language)
        .chars()
        .take(100)
        .collect();
    Some(Caption {
        language: language.to_owned(),
        name,
        url,
        automatic: item["kind"] == "asr",
    })
}

impl Streams {
    pub fn has_direct(&self) -> bool {
        self.video
            .iter()
            .any(|v| v.combined || !self.audio.is_empty())
    }

    pub fn parse(player: &Value, id: &str) -> Result<Self, Error> {
        Self::with_dash(player, id, Vec::new())
    }

    pub(super) fn with_dash(
        player: &Value,
        id: &str,
        mut dash: Vec<crate::segments::Variant>,
    ) -> Result<Self, Error> {
        check_video(player, id)?;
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
        let hls = player["streamingData"]["hlsManifestUrl"]
            .as_str()
            .and_then(|raw| crate::segments::manifest_url(raw, false))
            .filter(|url| clock.fresh(url));
        let duration = player
            .pointer("/videoDetails/lengthSeconds")
            .and_then(number);
        let mut video = Vec::new();
        let mut audio = Vec::new();
        for (field, combined) in [("adaptiveFormats", false), ("formats", true)] {
            let Some(items) = player["streamingData"][field].as_array() else {
                continue;
            };
            for item in items.iter().take(512) {
                let Some(mime) = item["mimeType"].as_str() else {
                    continue;
                };
                let Some(track) = Track::parse(item, duration) else {
                    continue;
                };
                if !clock.fresh(&track.url) {
                    continue;
                }
                if mime.starts_with("video/") {
                    let Some(height) = number(&item["height"]).filter(|v| (1..=16384).contains(v))
                    else {
                        continue;
                    };
                    let fps = number(&item["fps"])
                        .and_then(|v| u16::try_from(v).ok())
                        .unwrap_or_default();
                    let hdr = matches!(
                        item.pointer("/colorInfo/transferCharacteristics")
                            .and_then(Value::as_str),
                        Some(
                            "COLOR_TRANSFER_CHARACTERISTICS_SMPTEST2084"
                                | "COLOR_TRANSFER_CHARACTERISTICS_ARIB_STD_B67"
                        )
                    );
                    video.push(Video {
                        track,
                        height: height as u16,
                        fps,
                        mime: mime.to_owned(),
                        combined,
                        hdr,
                    });
                } else if !combined && mime.starts_with("audio/") {
                    let info = &item["audioTrack"];
                    let key = info["id"]
                        .as_str()
                        .filter(|s| s.len() <= 100)
                        .unwrap_or_default();
                    let name = info["displayName"].as_str().unwrap_or_default();
                    let drc = item["isDrc"] == true;
                    let lower = name.to_ascii_lowercase();
                    let descriptive = lower.contains("descriptive");
                    let mut language = key.split('.').next().unwrap_or_default().to_owned();
                    if descriptive {
                        language.push_str("-desc");
                    }
                    audio.push(Audio {
                        track,
                        id: key.to_owned(),
                        language,
                        name: name.chars().take(100).collect(),
                        default: info["audioIsDefault"].as_bool().unwrap_or(info.is_null()),
                        original: lower.contains("original"),
                        descriptive,
                        channels: number(&item["audioChannels"]).unwrap_or_default(),
                        sample_rate: number(&item["audioSampleRate"]).unwrap_or_default(),
                        drc,
                    });
                }
            }
        }
        if hls.is_none()
            && dash.is_empty()
            && !video.iter().any(|v| v.combined || !audio.is_empty())
        {
            return Err(Error::NoDirectStreams);
        }
        audio.sort_by_key(|a| {
            Reverse((
                !a.track.damaged,
                !a.descriptive,
                a.original,
                a.default,
                a.track.bitrate,
                a.channels,
                a.sample_rate,
                !a.drc,
            ))
        });
        // Rank before deduplication so a truncated copy cannot hide the full encoding.
        let mut languages = HashSet::new();
        let mut audio_formats = HashSet::new();
        audio.retain(|a| {
            if !a.track.damaged {
                languages.insert(a.language.clone());
            } else if languages.contains(&a.language) {
                return false;
            }
            audio_formats.insert((a.track.itag, a.id.clone(), a.drc))
        });
        video.sort_by_key(|v| Reverse((!v.track.damaged, v.height, v.fps, v.track.bitrate)));
        // The player applies its quality cap before deciding whether it needs a short fallback.
        let mut video_formats = HashSet::new();
        video.retain(|v| {
            video_formats.insert((
                v.track.itag,
                v.height,
                v.fps,
                v.combined,
                v.hdr,
                v.mime.clone(),
            ))
        });
        let mut captions = Vec::new();
        if let Some(items) = player
            .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")
            .and_then(Value::as_array)
        {
            captions.extend(
                items
                    .iter()
                    .take(256)
                    .filter_map(|item| caption(item, id))
                    .filter(|track| clock.fresh(&track.url)),
            );
        }
        let dash_url = data["dashManifestUrl"]
            .as_str()
            .and_then(|raw| crate::segments::manifest_url(raw, true))
            .filter(|url| clock.fresh(url));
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
            dash,
        })
    }

    /// The stable player's default is English plus the system language, manual before ASR.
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
    const ID: &str = "abcdefghijk";
    fn stream() -> Value {
        let url = "https://cdn.googlevideo.com/videoplayback";
        json!({"videoDetails":{"videoId":ID,"lengthSeconds":"100"},
        "playabilityStatus":{"status":"OK"},
        "streamingData":{"adaptiveFormats":[
         {"url":url,"itag":137,"mimeType":"video/mp4","height":1080},
         {"url":url,"itag":251,"mimeType":"audio/webm","bitrate":55000,"audioTrack":{"id":"en.1","audioIsDefault":true}},
         {"url":url,"itag":140,"mimeType":"audio/mp4","bitrate":130000,"approxDurationMs":"20000","audioTrack":{"id":"ru.0","displayName":"Russian original"}},
         {"url":url,"itag":139,"mimeType":"audio/mp4","bitrate":51000,"audioTrack":{"id":"ru.0","displayName":"Russian original"}},
         {"url":url,"itag":139,"mimeType":"audio/mp4","bitrate":51000,"audioTrack":{"id":"ru.0","displayName":"Russian original"}}
        ]}})
    }
    #[test]
    fn stale_tracks_do_not_hide_a_working_copy_or_extend_reuse() {
        let mut data = stream();
        let tracks = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        let mut valid = tracks[0].clone();
        let raw = "https://cdn.googlevideo.com/videoplayback/id/sample/itag/137?name=x%2By";
        valid["url"] = json!(raw);
        tracks[0]["url"] = json!("https://cdn.googlevideo.com/videoplayback?expire=1");
        tracks.push(valid);
        data["streamingData"]["hlsManifestUrl"] =
            json!("https://cdn.googlevideo.com/api/manifest/hls/expire/1");
        data["streamingData"]["expiresInSeconds"] = json!("9");
        let streams = Streams::parse(&data, ID).unwrap();
        assert_eq!(streams.video.len(), 1);
        assert_eq!(streams.video[0].track.url.as_str(), raw);
        assert!(streams.hls.is_none());
        assert!(streams.valid_until.unwrap() <= std::time::Instant::now());
        data["streamingData"]["expiresInSeconds"] = json!(0);
        assert_eq!(
            Streams::parse(&data, ID).err(),
            Some(Error::NoDirectStreams)
        );
    }

    #[test]
    fn prefer_complete_original_audio_and_drop_duplicates() {
        let result = Streams::parse(&stream(), ID).unwrap();
        assert_eq!(result.audio.len(), 2);
        assert_eq!(result.audio[0].track.itag, 139);
        assert_eq!(result.audio[1].language, "en");
    }

    #[test]
    fn a_bad_duplicate_does_not_hide_good_audio_or_remove_an_unrelated_language() {
        let mut data = stream();
        let items = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        items.truncate(3);
        let result = Streams::parse(&data, ID).unwrap();
        assert_eq!(result.audio[0].language, "en");
        assert_eq!(result.audio[1].language, "ru");
        assert!(result.audio[1].track.damaged);
        let items = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        let mut good = items[2].clone();
        good["approxDurationMs"] = json!("100000");
        items.push(good);
        let result = Streams::parse(&data, ID).unwrap();
        assert_eq!(result.audio.len(), 2);
        assert_eq!(result.audio[0].language, "ru");
        assert!(!result.audio[0].track.damaged);
    }

    #[test]
    fn prefer_intact_video_and_preserve_distinct_codecs_with_unknown_duration() {
        let mut data = stream();
        let items = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        items[0]["approxDurationMs"] = json!(20000);
        let mut lower = items[0].clone();
        lower["approxDurationMs"] = json!("0");
        lower["height"] = json!(720);
        lower["itag"] = json!(136);
        items.push(lower.clone());
        items.push(lower.clone());
        lower["itag"] = json!(247);
        lower["mimeType"] = json!("video/webm");
        items.push(lower);
        let result = Streams::parse(&data, ID).unwrap();
        assert_eq!(result.video.len(), 3);
        assert!(
            result.video[..2]
                .iter()
                .all(|v| v.height == 720 && !v.track.damaged)
        );
        assert_ne!(result.video[0].track.itag, result.video[1].track.itag);
        assert!(result.video[2].track.damaged);
    }

    #[test]
    fn preserve_only_pair_and_keep_combined_fallback() {
        let mut data = stream();
        let items = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        items.remove(1);
        items.truncate(2);
        let result = Streams::parse(&data, ID).unwrap();
        assert!(result.audio[0].track.damaged);
        assert_eq!(result.video.len(), 1);
        data["streamingData"]["formats"] = json!([{
            "url":"https://cdn.googlevideo.com/videoplayback",
            "itag":18,"height":360,"mimeType":"video/mp4"
        }]);
        let result = Streams::parse(&data, ID).unwrap();
        assert_eq!(result.video.len(), 2);
        assert!(result.video.iter().any(|v| v.combined));
    }
    #[test]
    fn stable_subtitle_preferences_and_origin_checks() {
        let mut value = stream();
        let cap = |lang: &str, kind: &str| json!({"languageCode":lang,"kind":kind,"baseUrl":"https://www.youtube.com/api/timedtext?v=abcdefghijk"});
        value["captions"] = json!({"playerCaptionsTracklistRenderer":{"captionTracks":[cap("ru","asr"),cap("ru",""),cap("es",""),cap("en-US","asr"),
        {"languageCode":"ru","baseUrl":"https://www.youtube.com/api/timedtext?v=other"},
        {"languageCode":"en","baseUrl":"https://unrelated.invalid/api/timedtext"},
        cap("live_chat","")]}});
        let streams = Streams::parse(&value, ID).unwrap();
        assert_eq!(streams.captions.len(), 4);
        let list = streams.preferred_captions("ru_RU.UTF-8");
        assert_eq!(list.len(), 2);
        assert!(!list.iter().find(|c| c.language == "ru").unwrap().automatic);
    }
    #[test]
    fn access_checks_precede_streams() {
        let mut value = stream();
        assert!(matches!(
            Streams::parse(&value, "zzzzzzzzzzz"),
            Err(Error::WrongVideo)
        ));
        value["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        assert!(matches!(Streams::parse(&value, ID), Err(Error::SignIn)));
    }
}
