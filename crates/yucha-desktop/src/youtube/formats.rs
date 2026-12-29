// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{
    Error, Request, Stream,
    relay::{self, Track},
};
use reqwest::{
    Client,
    header::{HeaderMap, HeaderValue},
};
use rustypipe::{client::ClientType, model::VideoPlayer};

struct Video {
    track: Track,
    height: u16,
    fps: u16,
    codec: u8,
    muxed: bool,
}

pub(super) struct Formats {
    title: String,
    video: Vec<Video>,
    audio: Vec<Track>,
}

impl Formats {
    pub(super) fn new(title: String) -> Self {
        Self {
            title: title
                .chars()
                .take(400)
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            video: Vec::new(),
            audio: Vec::new(),
        }
    }

    fn video(&mut self, track: Track, height: u16, fps: u16, codec: &str, muxed: bool, hdr: bool) {
        if height == 0 {
            return;
        }
        let codec = if codec.contains("avc") {
            2
        } else if codec.contains("vp9") || codec.contains("vp09") {
            1
        } else {
            0
        };
        self.video.push(Video {
            track,
            height,
            fps,
            codec: codec + 4 * u8::from(!hdr),
            muxed,
        });
    }

    fn pick(&self, height: u16) -> Result<&Video, Error> {
        self.video
            .iter()
            .filter(|v| v.muxed || !self.audio.is_empty())
            .max_by_key(|v| {
                let below = v.height <= height;
                (
                    below,
                    if below { v.height } else { u16::MAX - v.height },
                    v.fps,
                    v.codec,
                )
            })
            .ok_or(Error::Unavailable)
    }

    pub async fn open(&self, client: &Client, height: u16, prepare: bool) -> Result<Stream, Error> {
        let video = self.pick(height)?;
        let mut qualities: Vec<_> = self
            .video
            .iter()
            .filter(|v| v.muxed || !self.audio.is_empty())
            .map(|v| v.height)
            .collect();
        qualities.sort_unstable_by(|a, b| b.cmp(a));
        qualities.dedup();
        let audio = if video.muxed {
            &[][..]
        } else {
            self.audio.as_slice()
        };
        let relay = if prepare {
            relay::start_checked(client, &video.track, audio).await?
        } else {
            relay::start(client, &video.track, audio).await?
        };
        Ok(Stream {
            title: self.title.clone(),
            height: video.height,
            fps: video.fps,
            qualities,
            relay,
        })
    }
}

fn player_error(error: rustypipe::error::Error, signed_in: bool) -> Error {
    use rustypipe::error::{
        Error as Pipe, ExtractionError as Extraction, UnavailabilityReason as Reason,
    };
    match error {
        Pipe::Extraction(Extraction::Unavailable { reason, .. }) => match reason {
            Reason::IpBan
            | Reason::AgeRestricted
            | Reason::Private
            | Reason::MembersOnly
            | Reason::Premium
                if !signed_in =>
            {
                Error::LoginRequired
            }
            Reason::IpBan | Reason::Captcha => Error::Verification,
            Reason::VpnBan | Reason::Geoblocked => Error::Blocked,
            Reason::TryAgain => Error::TryLater,
            Reason::UnsupportedClient => Error::Player,
            _ => Error::Unavailable,
        },
        Pipe::Auth(_) | Pipe::HttpStatus(401, _) if signed_in => Error::Cookies,
        Pipe::Auth(_) | Pipe::HttpStatus(401, _) => Error::LoginRequired,
        Pipe::HttpStatus(429, _) => Error::TryLater,
        Pipe::HttpStatus(403, _) => Error::Blocked,
        Pipe::Http(_) | Pipe::HttpStatus(500..=599, _) => Error::Network,
        Pipe::Extraction(Extraction::NotFound { .. }) | Pipe::HttpStatus(404, _) => {
            Error::Unavailable
        }
        _ => Error::Player,
    }
}

pub(super) async fn native(
    request: &Request,
    pipe: &rustypipe::client::RustyPipe,
) -> Result<Formats, Error> {
    let id = request.watch.rsplit('=').next().ok_or(Error::InvalidUrl)?;
    let query;
    let player = if request.session.is_some() {
        query = pipe.query().authenticated();
        query
            .player_from_clients(id, &[ClientType::Desktop, ClientType::Mobile])
            .await
    } else {
        query = pipe.query().unauthenticated();
        query.player(id).await
    }
    .map_err(|error| player_error(error, request.session.is_some()))?;
    let agent = query.user_agent(player.client_type);
    from_player(player, &agent)
}

fn from_player(mut player: VideoPlayer, agent: &str) -> Result<Formats, Error> {
    // The CDN needs the player user agent. Keep account headers on the API client.
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_str(agent).map_err(|_| Error::Unavailable)?,
    );
    let mut formats = Formats::new(player.details.name.unwrap_or_default());
    for (videos, muxed) in [
        (player.video_only_streams, false),
        (player.video_streams, true),
    ] {
        for video in videos {
            if video.drm_track_type.is_some() || !video.drm_systems.is_empty() {
                continue;
            }
            if let Some(track) = Track::new(&video.url, headers.clone(), video.size) {
                formats.video(
                    track,
                    video.height as u16,
                    video.fps as u16,
                    &video.mime,
                    muxed,
                    video.hdr,
                );
            }
        }
    }
    player.audio_streams.sort_unstable_by_key(|a| {
        std::cmp::Reverse((a.track.as_ref().is_none_or(|t| t.is_default), a.bitrate))
    });
    let mut selected = None;
    for audio in player.audio_streams {
        if audio.drm_track_type.is_some() || !audio.drm_systems.is_empty() {
            continue;
        }
        if let Some(track) = Track::new(&audio.url, headers.clone(), Some(audio.size)) {
            let id = audio.track.map(|t| t.id);
            if selected.get_or_insert_with(|| id.clone()) == &id {
                formats.audio.push(track);
            }
        }
    }
    Ok(formats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn distinguish_anonymous_restrictions_from_rejections_after_login() {
        use rustypipe::error::{Error as Pipe, ExtractionError, UnavailabilityReason as Reason};
        let rejected = |reason| {
            Pipe::Extraction(ExtractionError::Unavailable {
                reason,
                msg: "private details".into(),
            })
        };
        assert_eq!(
            player_error(rejected(Reason::IpBan), false),
            Error::LoginRequired
        );
        assert_eq!(
            player_error(rejected(Reason::IpBan), true),
            Error::Verification
        );
        assert_eq!(
            player_error(rejected(Reason::AgeRestricted), false),
            Error::LoginRequired
        );
        assert_eq!(
            player_error(rejected(Reason::Deleted), false),
            Error::Unavailable
        );
        assert_eq!(
            player_error(rejected(Reason::VpnBan), false),
            Error::Blocked
        );
        assert_eq!(
            player_error(rejected(Reason::Captcha), false),
            Error::Verification
        );
        assert_eq!(
            player_error(Pipe::HttpStatus(429, "".into()), false),
            Error::TryLater
        );
        assert_eq!(
            player_error(Pipe::Http("unreachable".into()), false),
            Error::Network
        );
        assert_eq!(
            player_error(rejected(Reason::UnsupportedClient), false),
            Error::Player
        );
    }

    fn player() -> Value {
        json!({
            "details": {
                "id": "abcdefghijk", "duration": 30, "thumbnail": [],
                "channel_id": "test", "keywords": [], "is_live": false, "is_live_content": false
            },
            "video_streams": [], "video_only_streams": [], "audio_streams": [], "subtitles": [],
            "expires_in_seconds": 3600, "valid_until": "2030-01-01T00:00:00Z",
            "preview_frames": [], "client_type": "desktop"
        })
    }

    fn video(height: u32, fps: u8, codec: &str) -> Value {
        json!({
            "url": "https://cdn.googlevideo.com/videoplayback", "itag": 137,
            "bitrate": 1000000, "average_bitrate": 900000, "width": height * 16 / 9,
            "height": height, "fps": fps, "quality": format!("{height}p"), "hdr": false,
            "mime": format!("video/mp4; codecs={codec}"), "format": "mp4", "codec": codec,
            "drm_systems": []
        })
    }

    fn audio() -> Value {
        json!({
            "url": "https://cdn.googlevideo.com/videoplayback", "itag": 251,
            "bitrate": 130000, "average_bitrate": 120000, "size": 500000,
            "mime": "audio/webm; codecs=opus", "format": "webm", "codec": "opus",
            "drm_systems": []
        })
    }

    fn formats(data: Value) -> Formats {
        from_player(serde_json::from_value(data).unwrap(), "Test").unwrap()
    }

    #[test]
    fn audio_retries_stay_in_the_default_language() {
        let mut data = player();
        let track = |id, bitrate, default| {
            let mut stream = audio();
            stream["bitrate"] = json!(bitrate);
            stream["track"] = json!({
                "id": id, "lang_name": id, "is_default": default
            });
            stream
        };
        data["audio_streams"] = json!([
            track("en.0", 190000, false),
            track("ru.0", 128000, true),
            track("ru.0", 90000, true)
        ]);
        let formats = formats(data);
        assert_eq!(formats.audio.len(), 2);
    }

    #[test]
    fn quality_prefers_frame_rate_at_requested_height_and_rejects_protected_media() {
        let mut data = player();
        let mut protected_video = video(2160, 60, "vp9");
        protected_video["drm_track_type"] = json!("uhd1");
        data["video_only_streams"] = json!([
            video(1080, 30, "avc1"),
            video(720, 30, "avc1"),
            video(1080, 60, "vp9"),
            protected_video
        ]);
        let mut protected_audio = audio();
        protected_audio["drm_systems"] = json!(["widevine"]);
        data["audio_streams"] = json!([protected_audio]);
        assert_eq!(
            formats(data.clone()).pick(1080).err(),
            Some(Error::Unavailable)
        );
        data["audio_streams"] = json!([audio()]);
        let formats = formats(data);
        assert_eq!(formats.pick(1080).unwrap().fps, 60);
        assert_eq!(formats.pick(2160).unwrap().height, 1080);
        assert_eq!(formats.pick(900).unwrap().height, 720);
        assert_eq!(formats.pick(360).unwrap().height, 720);
    }
}
