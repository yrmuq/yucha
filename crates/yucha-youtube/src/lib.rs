// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Native Rust YouTube extractor with embedded sandboxed QuickJS-NG challenge solving.

#![forbid(unsafe_code)]

pub mod challenge;
pub mod client;
mod dash;
pub mod dash_segments;
pub mod expiry;
pub mod hls;
pub mod innertube;
mod locations;
mod login;
mod metadata;
mod page;
mod player_version;
mod responses;
pub mod segments;
mod tracks;

pub use challenge::{EJS_VERSION, QUICKJS_NG_VERSION, SolveMetrics, SolveStage, YTDLP_VERSION};
pub use client::{
    AGENT, BROWSER_USER_AGENT, ClientError, ClientOptions, LookupMetrics, YoutubeClient,
};
pub use innertube::ClientProfile;
pub use metadata::{Chapter, LiveStatus, Thumbnail, VideoDetails};
pub use page::{MAX_PAGE, initial_data, player_response};
pub use tracks::{Audio, Caption, Streams, Track, Video};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    InvalidData,
    WrongVideo,
    SignIn,
    AgeRestricted,
    LiveOffline,
    DrmProtected,
    Unavailable,
    NoDirectStreams,
}

/// Extract an 11-character YouTube video ID from a canonical watch URL, short link, or bare ID.
pub fn extract_video_id(input: &str) -> Option<String> {
    let url = yucha_media::video_input(input)?;
    let id = url.strip_prefix("https://www.youtube.com/watch?v=")?;
    is_video_id(id).then(|| id.to_owned())
}

pub(crate) fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && !matches!(id, "videoseries" | "live_stream")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Validate video playability status and video ID.
pub fn check_video(player: &Value, id: &str) -> Result<(), Error> {
    match responses::classify_playability(player) {
        responses::Playability::Ok => (),
        responses::Playability::AgeGated => return Err(Error::AgeRestricted),
        responses::Playability::GatedCommunity | responses::Playability::LoginRequired => {
            return Err(Error::SignIn);
        }
        responses::Playability::LiveOffline => return Err(Error::LiveOffline),
        responses::Playability::Unplayable => return Err(Error::Unavailable),
        responses::Playability::Invalid => return Err(Error::InvalidData),
    }
    if player
        .pointer("/videoDetails/videoId")
        .and_then(Value::as_str)
        != Some(id)
        || !is_video_id(id)
    {
        return Err(Error::WrongVideo);
    }
    if ["licenseInfos", "drmFamilies", "drmSystems"]
        .iter()
        .any(|key| player["streamingData"].get(key).is_some())
    {
        return Err(Error::DrmProtected);
    }
    Ok(())
}

/// Verify that the embedded QuickJS-NG runtime and bundled EJS solver scripts load cleanly.
pub fn self_test() -> bool {
    challenge::self_test()
}

/// Combined metadata and playable streams for one YouTube video.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoInfo {
    pub details: VideoDetails,
    pub streams: Streams,
}

impl VideoInfo {
    pub fn from_player(player: &Value, id: &str, data: Option<&Value>) -> Result<Self, Error> {
        Self::from_player_with_origin(player, id, data, None)
    }

    pub(crate) fn from_player_with_origin(
        player: &Value,
        id: &str,
        data: Option<&Value>,
        origin: Option<std::time::Instant>,
    ) -> Result<Self, Error> {
        let streams = Streams::with_dash(player, id, Vec::new(), origin)?;
        let details = VideoDetails::parse(player, data).ok_or(Error::InvalidData)?;
        Ok(Self { details, streams })
    }

    pub fn from_page(page: &str, id: &str) -> Result<Self, Error> {
        let player = responses::watch(page, id)?;
        let streams = Streams::parse(&player, id)?;
        let initial = initial_data(page).ok();
        let details = VideoDetails::parse(&player, initial.as_ref()).ok_or(Error::InvalidData)?;
        Ok(Self { details, streams })
    }
}
