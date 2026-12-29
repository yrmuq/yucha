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
    /// Relative quality in half steps, with DRC ranked below plain audio.
    pub quality: i8,
    /// Source preference for alternatives at the same quality and frame rate.
    pub source_preference: i8,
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
            // YoutubeIE.set_audio_lang_from_orig_subs_lang only fills unlabeled audio.
            if language.is_none() && track.automatic && item["isTranslatable"] == true {
                language = Some(track.language.clone());
            }
            if seen.insert((track.language.clone(), track.automatic, track.url.clone())) {
                tracks.push(track);
            }
        }
    }
    (tracks, language)
}

// The extractor scores DRC half a quality level lower. Keep scores in half steps.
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

fn has_audio_codec(mime: &str) -> bool {
    mime.split(';')
        .skip(1)
        .filter_map(|s| s.trim().split_once('='))
        .filter(|(k, _)| k.trim().eq_ignore_ascii_case("codecs"))
        .flat_map(|(_, v)| v.trim().trim_matches('"').split(','))
        .any(|codec| {
            matches!(
                codec.trim().split('.').next(),
                Some("mp4a" | "opus" | "vorbis" | "ac-3" | "ec-3" | "ac-4" | "flac" | "dtsc")
            )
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
        let duration = [
            "/videoDetails/lengthSeconds",
            "/microformat/playerMicroformatRenderer/lengthSeconds",
        ]
        .into_iter()
        .filter_map(|path| number(player.pointer(path)?))
        .find(|&n| n > 0);
        let (captions, original_language) = captions(player, id, &clock);
        let mut video = Vec::new();
        let mut audio = Vec::new();
        for (field, combined) in [("adaptiveFormats", false), ("formats", true)] {
            let Some(items) = player["streamingData"][field].as_array() else {
                continue;
            };
            for item in items.iter().take(512) {
                // On-the-fly streams are fragment sequences and cannot be opened as files.
                if item["type"] == "FORMAT_STREAM_TYPE_OTF" {
                    continue;
                }
                let Some(mime) = item["mimeType"].as_str() else {
                    continue;
                };
                let Some(track) = Track::parse(item, duration) else {
                    continue;
                };
                if !clock.fresh(&track.url) {
                    continue;
                }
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
                    let combined = combined || has_audio_codec(mime);
                    video.push((
                        key,
                        drc,
                        Video {
                            quality,
                            source_preference: source_preference(item, track.itag),
                            track,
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
            && !video.iter().any(|(.., v)| v.combined || !audio.is_empty())
        {
            return Err(Error::NoDirectStreams);
        }
        audio.sort_by_key(|(quality, a)| {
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
        // Rank before deduplication so a truncated copy cannot hide the full encoding.
        let mut languages = HashSet::new();
        let mut audio_formats = HashSet::new();
        let audio: Vec<_> = audio
            .into_iter()
            .map(|(_, a)| a)
            .filter(|a| {
                if !a.track.damaged {
                    languages.insert(a.language.clone());
                } else if languages.contains(&a.language) {
                    return false;
                }
                audio_formats.insert((a.track.itag, a.id.clone(), a.drc))
            })
            .collect();
        video.sort_by_key(|(_, _, v)| {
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
        // The player applies its quality cap before deciding whether it needs a short fallback.
        let mut video_formats = HashSet::new();
        let video: Vec<_> = video
            .into_iter()
            .filter_map(|(key, drc, v)| {
                video_formats
                    .insert((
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
    fn player_metadata_sorts_audio_quality_and_keeps_drc_as_an_alternative() {
        let mut data = stream();
        let audio = |itag, quality, bitrate, drc| {
            json!({
                "url":"https://cdn.googlevideo.com/videoplayback",
                "mimeType":"audio/webm","quality":"tiny","audioQuality":quality,
                "itag":itag,"bitrate":bitrate,"isDrc":drc
            })
        };
        let formats = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        formats.truncate(1);
        formats.extend([
            audio(249, "AUDIO_QUALITY_LOW", 98000, false),
            audio(250, "AUDIO_QUALITY_MEDIUM", 150000, true),
            audio(250, "AUDIO_QUALITY_MEDIUM", 90000, false),
            audio(250, "AUDIO_QUALITY_MEDIUM", 90000, false),
        ]);
        let parsed = Streams::parse(&data, ID).unwrap();
        assert_eq!(parsed.audio.len(), 3);
        assert_eq!(parsed.audio[0].track.itag, 250);
        assert!(!parsed.audio[0].drc);
        assert!(parsed.audio[1].drc);
        assert_eq!(parsed.audio[2].track.itag, 249);
    }

    #[test]
    fn codec_roles_and_duration_are_independent_of_the_format_list() {
        let mut data = stream();
        data["videoDetails"]["lengthSeconds"] = json!("0");
        data["microformat"] = json!({"playerMicroformatRenderer":{"lengthSeconds":"101"}});
        let formats = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        formats.truncate(1);
        formats[0]["fps"] = json!(1);
        formats[0]["approxDurationMs"] = json!("50100");
        formats[0]["mimeType"] = json!("video/mp4; codecs=\"avc1.4d401f, mp4a.40.2\"");
        let mut partial = formats[0].clone();
        partial["height"] = json!(720);
        partial["itag"] = json!(22);
        partial["approxDurationMs"] = json!("49000");
        formats.push(partial);
        let mut otf = formats[0].clone();
        otf["itag"] = json!(264);
        otf["type"] = json!("FORMAT_STREAM_TYPE_OTF");
        formats.push(otf);
        let parsed = Streams::parse(&data, ID).unwrap();
        assert_eq!(parsed.video.len(), 2);
        assert!(parsed.video[0].combined);
        assert!(parsed.audio.is_empty());
        assert_eq!(parsed.video[0].fps, 0);
        assert!(!parsed.video[0].track.damaged);
        assert!(parsed.video[1].track.damaged);
        data["streamingData"]["adaptiveFormats"][0]["mimeType"] =
            json!("video/mp4; codecs=\"avc1.4d401f\"");
        data["streamingData"]["formats"] = json!([{
            "url":"https://cdn.googlevideo.com/videoplayback","itag":140,"mimeType":"audio/mp4"
        }]);
        let parsed = Streams::parse(&data, ID).unwrap();
        assert!(!parsed.video[0].combined);
        assert_eq!(parsed.audio.len(), 1);
    }

    #[test]
    fn original_captions_identify_unlabeled_audio_without_replacing_known_languages() {
        let mut data = stream();
        data["streamingData"]["adaptiveFormats"][1]["audioTrack"] = Value::Null;
        let caption = json!({
            "vssId":"a.en.US", "kind":"asr", "isTranslatable":true,
            "baseUrl":"/api/timedtext?v=abcdefghijk&lang=en-US",
            "name":{"runs":[{"text":"English (auto-generated)"}]}
        });
        data["captions"] = json!({"playerCaptionsTracklistRenderer":{"captionTracks":[
            caption,caption,
            {"baseUrl":"//www.youtube.com/api/timedtext?v=abcdefghijk&lang=ru","vssId":".ru.1"},
            {"baseUrl":"//example.invalid/api/timedtext?v=abcdefghijk","vssId":".ru.2"}
        ]}});
        let streams = Streams::parse(&data, ID).unwrap();
        assert_eq!(streams.captions.len(), 2);
        assert_eq!(streams.captions[0].language, "en-US");
        assert_eq!(streams.captions[0].name, "English");
        assert_eq!(streams.captions[1].language, "ru-1");
        assert_eq!(streams.audio[0].language, "ru");
        assert_eq!(streams.audio[1].language, "en-US");
        assert_eq!(
            streams.captions[0].url.as_str(),
            "https://www.youtube.com/api/timedtext?v=abcdefghijk&lang=en-US"
        );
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
