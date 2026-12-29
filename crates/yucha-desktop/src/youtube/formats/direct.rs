// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Adapt the Rust YouTube extractor to the player's two-track relay.

use super::{Error, Formats, Track, media_headers};
use yucha_youtube::VideoInfo;

pub(super) fn adapt(info: VideoInfo, agent: &str) -> Result<Formats, Error> {
    let locale = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    adapt_for_locale(info, agent, locale.split(':').next().unwrap_or_default())
}

pub(super) fn adapt_for_locale(
    info: VideoInfo,
    agent: &str,
    locale: &str,
) -> Result<Formats, Error> {
    let headers = media_headers(agent)?;
    let track = |item: &yucha_youtube::Track| {
        Track::new(item.url.as_str(), headers.clone(), item.length, item.itag)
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
    formats.adaptive = super::adaptive::Sources::new(info.streams.hls, info.streams.dash);
    if formats.videos().next().is_none() && formats.adaptive.is_empty() {
        return Err(Error::Player);
    }
    Ok(formats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use yucha_youtube::{ClientError, Error as Extract};

    const ID: &str = "abcdefghijk";
    const URL: &str = "https://cdn.googlevideo.com/videoplayback";

    fn response() -> Value {
        json!({
            "playabilityStatus":{"status":"OK"},
            "videoDetails":{"videoId": ID, "title":"Test", "lengthSeconds":{"seconds":94}, "viewCount":{"value":123}},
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
            .map_err(|e| super::super::player_error(ClientError::Parse(e), signed_in))?;
        adapt(info, "test")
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
        let formats = adapt(info, "test").unwrap();
        assert_eq!(formats.title, "Русский \"title\" (preview)");
        assert_eq!(formats.pick(720).unwrap().height, 360);
        assert!(matches!(
            VideoInfo::from_page(&html, "zzzzzzzzzzz"),
            Err(Extract::WrongVideo)
        ));
    }

    #[test]
    fn identity_and_access_checks_precede_track_selection() {
        let mut data = response();
        data["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        assert_eq!(read(&data).err(), Some(Error::LoginRequired));
        assert_eq!(read_as(&data, true).err(), Some(Error::Verification));
        for status in ["UNPLAYABLE", "ERROR", "CONTENT_CHECK_REQUIRED", ""] {
            data["playabilityStatus"]["status"] = json!(status);
            assert!(read(&data).is_err());
        }
        let mut data = response();
        data["videoDetails"]["videoId"] = json!("zzzzzzzzzzz");
        assert!(read(&data).is_err());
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
