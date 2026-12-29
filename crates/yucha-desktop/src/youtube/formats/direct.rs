// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Adapt the Rust YouTube extractor to the player's two-track relay.

use super::{Error, Formats, Track, media_headers};
use reqwest::{Client, StatusCode};
use serde_json::Value;
use std::time::Duration;
use yucha_youtube::{Error as Extract, VideoInfo};

const AGENT: &str = concat!("yucha/", env!("CARGO_PKG_VERSION"));

fn classify(error: Extract, signed_in: bool) -> Error {
    match error {
        Extract::SignIn if signed_in => Error::Verification,
        Extract::SignIn => Error::LoginRequired,
        Extract::WrongVideo | Extract::Unavailable => Error::Unavailable,
        Extract::InvalidData | Extract::NoDirectStreams => Error::Player,
    }
}

pub(super) async fn watch(client: &Client, watch: &str, id: &str) -> Result<Formats, Error> {
    // Only canonical public watch pages. Account credentials stay on the verified transport.
    if yucha_core::playlist::video_url(watch).as_deref() != Some(watch) {
        return Err(Error::InvalidUrl);
    }
    let mut response = client
        .get(watch)
        .header(reqwest::header::USER_AGENT, AGENT)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| Error::Network)?;
    match response.status() {
        StatusCode::OK => (),
        StatusCode::TOO_MANY_REQUESTS => return Err(Error::TryLater),
        StatusCode::UNAUTHORIZED => return Err(Error::LoginRequired),
        StatusCode::FORBIDDEN => return Err(Error::Blocked),
        StatusCode::NOT_FOUND | StatusCode::GONE => return Err(Error::Unavailable),
        status if status.is_server_error() => return Err(Error::Network),
        _ => return Err(Error::Player),
    }
    let mut body = Vec::new();
    if response
        .content_length()
        .is_some_and(|n| n > yucha_youtube::MAX_PAGE as u64)
    {
        return Err(Error::Player);
    }
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
        if chunk.len() > yucha_youtube::MAX_PAGE - body.len() {
            return Err(Error::Player);
        }
        body.extend_from_slice(&chunk);
    }
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        let text = std::str::from_utf8(&body).map_err(|_| Error::Player)?;
        let info = VideoInfo::from_page(text, &id).map_err(|e| classify(e, false))?;
        adapt(info, AGENT)
    })
    .await
    .map_err(|_| Error::Player)?
}

pub(super) fn parse(text: &str, id: &str, agent: &str, signed_in: bool) -> Result<Formats, Error> {
    if text.len() > 4 * 1024 * 1024 {
        return Err(Error::Player);
    }
    let root: Value = serde_json::from_str(text).map_err(|_| Error::Player)?;
    let info = VideoInfo::from_player(&root, id, None).map_err(|e| classify(e, signed_in))?;
    adapt(info, agent)
}

fn adapt(info: VideoInfo, agent: &str) -> Result<Formats, Error> {
    let headers = media_headers(agent)?;
    let track = |item: &yucha_youtube::Track| {
        Track::new(item.url.as_str(), headers.clone(), item.length, item.itag)
    };
    let mut formats = Formats::new(info.details.title);
    for v in info.streams.video {
        if let Some(t) = track(&v.track) {
            formats.video(t, v.height, v.fps, &v.mime, v.combined, v.hdr);
        }
    }
    formats.add_soundtracks(&info.streams.audio, &info.streams.captions, track);
    if formats.videos().next().is_none() {
        return Err(Error::Player);
    }
    Ok(formats)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        parse(&value.to_string(), ID, "test", false)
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
        assert_eq!(
            parse(&data.to_string(), ID, "test", true).err(),
            Some(Error::Verification)
        );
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
