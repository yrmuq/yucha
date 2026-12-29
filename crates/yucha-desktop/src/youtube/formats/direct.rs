// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read only directly playable tracks when optional player metadata cannot be decoded.

use super::{Error, Formats, Track, media_headers};
use serde_json::Value;

pub(super) fn parse(text: &str, id: &str, agent: &str, signed_in: bool) -> Result<Formats, Error> {
    if text.len() > 4 * 1024 * 1024 {
        return Err(Error::Player);
    }
    let root: Value = serde_json::from_str(text).map_err(|_| Error::Player)?;
    match root
        .pointer("/playabilityStatus/status")
        .and_then(Value::as_str)
    {
        Some("OK") => (),
        Some("LOGIN_REQUIRED") if !signed_in => return Err(Error::LoginRequired),
        Some("LOGIN_REQUIRED") => return Err(Error::Verification),
        _ => return Err(Error::Player),
    }
    if root
        .pointer("/videoDetails/videoId")
        .and_then(Value::as_str)
        != Some(id)
        || root
            .pointer("/playabilityStatus/liveStreamability")
            .is_some()
    {
        return Err(Error::Player);
    }
    let data = &root["streamingData"];
    if data.get("licenseInfos").is_some() || data.get("drmFamilies").is_some() {
        return Err(Error::Unavailable);
    }
    let headers = media_headers(agent)?;
    let title = root
        .pointer("/videoDetails/title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut formats = Formats::new(title.to_owned());
    let mut audio = Vec::new();
    for (field, muxed) in [("adaptiveFormats", false), ("formats", true)] {
        let Some(items) = data[field].as_array() else {
            continue;
        };
        for item in items.iter().take(256) {
            if [
                "signatureCipher",
                "cipher",
                "drmFamilies",
                "drmTrackType",
                "drmSystems",
                "licenseInfos",
            ]
            .iter()
            .any(|key| item.get(key).is_some())
            {
                continue;
            }
            let (Some(url), Some(mime), Some(itag)) = (
                item["url"].as_str(),
                item["mimeType"].as_str(),
                number(&item["itag"]).and_then(|v| u32::try_from(v).ok()),
            ) else {
                continue;
            };
            let Some(track) =
                Track::new(url, headers.clone(), number(&item["contentLength"]), itag)
            else {
                continue;
            };
            if mime.starts_with("video/") {
                let to_u16 = |v: &Value| {
                    number(v)
                        .and_then(|n| u16::try_from(n).ok())
                        .unwrap_or_default()
                };
                let hdr = matches!(
                    item.pointer("/colorInfo/transferCharacteristics")
                        .and_then(Value::as_str),
                    Some(
                        "COLOR_TRANSFER_CHARACTERISTICS_SMPTEST2084"
                            | "COLOR_TRANSFER_CHARACTERISTICS_ARIB_STD_B67"
                    )
                );
                formats.video(
                    track,
                    to_u16(&item["height"]),
                    to_u16(&item["fps"]),
                    mime,
                    muxed,
                    hdr,
                );
            } else if !muxed && mime.starts_with("audio/") {
                let lang = &item["audioTrack"];
                let default = lang["audioIsDefault"].as_bool().unwrap_or(lang.is_null());
                let key = lang["id"].as_str().unwrap_or_default();
                let name = lang["displayName"].as_str().unwrap_or_default();
                audio.push((
                    default,
                    number(&item["bitrate"]).unwrap_or(0),
                    key,
                    name,
                    track,
                ));
            }
        }
    }
    audio.sort_by_key(|(default, bitrate, ..)| std::cmp::Reverse((*default, *bitrate)));
    let selected = audio.first().map(|a| a.2);
    for (_, _, key, name, track) in audio {
        if Some(key) == selected {
            formats.add_direct_audio(key, name, track);
        }
    }
    if formats.videos().next().is_none() {
        return Err(Error::Player);
    }
    Ok(formats)
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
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
