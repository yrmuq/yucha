// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Adapt the native Rust YouTube extractor output to the local VOD relay.

use super::{Error, Formats, Track, media_headers};
use yucha_youtube::{ClientError, Error as Extract, LiveStatus, VideoInfo};

pub(in crate::youtube) fn client_error(error: ClientError, signed: bool) -> Error {
    match error {
        ClientError::Network => Error::Network,
        ClientError::Timeout => Error::Timeout,
        ClientError::TryLater => Error::TryLater,
        ClientError::Blocked => Error::Blocked,
        ClientError::InvalidSession => {
            if signed {
                Error::Cookies
            } else {
                Error::LoginRequired
            }
        }
        ClientError::LoginRequired
        | ClientError::Parse(Extract::SignIn | Extract::AgeRestricted) => {
            if signed {
                Error::Verification
            } else {
                Error::LoginRequired
            }
        }
        ClientError::Unavailable
        | ClientError::Parse(Extract::Unavailable | Extract::LiveOffline | Extract::DrmProtected) => {
            Error::Unavailable
        }
        ClientError::ChallengeFailed
        | ClientError::Parse(
            Extract::InvalidData | Extract::WrongVideo | Extract::NoDirectStreams,
        ) => Error::Player,
    }
}

pub(in crate::youtube) fn adapt(info: VideoInfo) -> Result<Formats, Error> {
    let locale = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    adapt_for_locale(info, locale.split(':').next().unwrap_or_default())
}

fn adapt_for_locale(info: VideoInfo, locale: &str) -> Result<Formats, Error> {
    if info.details.is_live
        || info.streams.is_live
        || matches!(
            info.details.live_status,
            LiveStatus::IsLive | LiveStatus::IsUpcoming | LiveStatus::PostLive
        )
    {
        return Err(Error::Unavailable);
    }
    let default_headers = media_headers(yucha_youtube::BROWSER_USER_AGENT)?;
    let track = |item: &yucha_youtube::Track| {
        let headers = item
            .user_agent
            .as_deref()
            .and_then(|ua| media_headers(ua).ok())
            .unwrap_or_else(|| default_headers.clone());
        Track::new(item.url.as_str(), headers, item.length, item.itag)
            .map(|t| t.with_available_at(item.available_at))
    };
    let mut formats = Formats::new(info.details.title);
    formats.video_id = info.details.id;
    formats.valid_until = info.streams.valid_until;
    formats.chapters = info.details.chapters;
    formats.duration = info
        .details
        .duration
        .filter(|&s| s <= u64::MAX / 1000)
        .map(std::time::Duration::from_secs);
    let captions = info.streams.caption_candidates(locale);
    formats.add_soundtracks(&info.streams.audio, &captions, track);
    for v in info.streams.video {
        if let Some(t) = track(&v.track) {
            formats.video(t, &v);
        }
    }
    // Keep only finite static DASH renditions for synchronized VOD playback.
    let static_dash: Vec<_> = info
        .streams
        .dash
        .into_iter()
        .filter(|v| !v.video.is_live && v.audio.iter().all(|a| !a.audio.is_live))
        .collect();
    let adaptive_headers = info
        .streams
        .hls_user_agent
        .as_deref()
        .and_then(|ua| media_headers(ua).ok())
        .unwrap_or(default_headers);
    formats.adaptive =
        super::adaptive::Sources::new(info.streams.hls, info.streams.hls_available_at, static_dash);
    formats.adaptive.configure(adaptive_headers, Vec::new());
    if formats.videos().next().is_none() && formats.adaptive.is_empty() {
        return Err(Error::Player);
    }
    Ok(formats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const ID: &str = "abcdefghijk";
    const URL: &str = "https://cdn.googlevideo.com/videoplayback";

    fn response() -> Value {
        json!({
            "playabilityStatus":{"status":"OK"},
            "videoDetails":{"videoId": ID, "title":"Test", "lengthSeconds":"94", "viewCount":"123"},
            "streamingData":{"formats":[
                {"url":URL,"itag":18,"mimeType":"video/mp4","height":"360","fps":30,"contentLength":"90000"}
            ]}
        })
    }

    fn read(value: &Value) -> Result<Formats, Error> {
        read_as(value, false)
    }

    fn read_as(value: &Value, signed_in: bool) -> Result<Formats, Error> {
        let info = VideoInfo::from_player(value, ID, None)
            .map_err(|e| client_error(ClientError::Parse(e), signed_in))?;
        adapt_for_locale(info, "ru_RU.UTF-8")
    }

    #[test]
    fn unrelated_schema_changes_do_not_hide_a_working_track() {
        let formats = read(&response()).unwrap();
        assert_eq!(formats.title, "Test");
        let v = formats.pick(720).unwrap();
        assert!(v.muxed);
        assert_eq!((v.height, v.fps), (360, 30));
    }

    #[test]
    fn embedded_page_data_reaches_the_player_without_running_page_scripts() {
        let mut data = response();
        data["videoDetails"]["title"] = json!("Русский \"title\" (preview)");
        let wrapped = serde_json::to_string(&data.to_string()).unwrap();
        let html = format!(
            "<script>throw 1; window['ytInitialPlayerResponse'] = JSON.parse( {wrapped} );</script>"
        );
        let info = VideoInfo::from_page(&html, ID).unwrap();
        let formats = adapt_for_locale(info, "en_US.UTF-8").unwrap();
        assert_eq!(formats.title, "Русский \"title\" (preview)");
        assert_eq!(formats.pick(720).unwrap().height, 360);
        assert!(matches!(
            VideoInfo::from_page(&html, "zzzzzzzzzzz"),
            Err(Extract::WrongVideo)
        ));
    }

    #[test]
    fn identity_access_and_live_checks_precede_track_selection() {
        let mut data = response();
        data["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        assert_eq!(read(&data).err(), Some(Error::LoginRequired));
        assert_eq!(read_as(&data, true).err(), Some(Error::Verification));
        assert_eq!(
            client_error(ClientError::InvalidSession, true),
            Error::Cookies
        );
        assert_eq!(
            client_error(ClientError::InvalidSession, false),
            Error::LoginRequired
        );
        for status in ["UNPLAYABLE", "ERROR", "CONTENT_CHECK_REQUIRED", ""] {
            data["playabilityStatus"]["status"] = json!(status);
            assert!(read(&data).is_err());
        }
        let mut live = response();
        live["videoDetails"]["isLive"] = json!(true);
        assert_eq!(read(&live).err(), Some(Error::Unavailable));
        let mut wrong = response();
        wrong["videoDetails"]["videoId"] = json!("zzzzzzzzzzz");
        assert!(read(&wrong).is_err());
        assert!(read(&json!({})).is_err());
    }

    #[test]
    fn never_use_foreign_or_protected_streams() {
        for (key, value) in [
            ("url", json!("https://example.com/videoplayback")),
            ("url", json!("http://127.0.0.1/videoplayback")),
            ("signatureCipher", json!("unsupported")),
            ("drmTrackType", json!("restricted")),
            ("drmFamilies", json!(["widevine"])),
            ("height", json!(70000)),
        ] {
            let mut data = response();
            data["streamingData"]["formats"][0][key] = value;
            assert!(read(&data).is_err());
        }
    }

    #[test]
    fn adaptive_video_requires_audio_and_skips_malformed_items() {
        let mut data = response();
        let mut tracks = json!([null,{"itag":"invalid"},
            {"url":URL,"itag":137,"mimeType":"video/mp4","height":1080}]);
        data["streamingData"] = json!({"adaptiveFormats":tracks});
        assert!(read(&data).is_err());
        tracks.as_array_mut().unwrap().push(json!({
            "url":URL,"itag":140,"mimeType":"audio/mp4","bitrate":128000
        }));
        data["streamingData"]["adaptiveFormats"] = tracks;
        let formats = read(&data).unwrap();
        assert_eq!(formats.pick(1080).unwrap().height, 1080);
        assert!(!formats.pick(1080).unwrap().muxed);
    }
}
