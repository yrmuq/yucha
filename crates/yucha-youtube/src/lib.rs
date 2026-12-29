// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Rust port of public YouTube extraction routines from yt-dlp 2026.12.12.
//! The caller selects the network route and supplies only explicitly imported credentials.

#![forbid(unsafe_code)]

mod client;
mod dash;
mod dash_segments;
mod expiry;
pub mod hls;
mod innertube;
mod locations;
mod login;
mod player_version;
pub mod segments;
pub use client::{AGENT as USER_AGENT, ClientError, YoutubeClient};
pub mod collection;
mod metadata;
pub use metadata::{Chapter, Thumbnail, VideoDetails};
mod page;
mod responses;
mod tracks;

pub use page::{MAX_PAGE, initial_data, player_response};
pub use tracks::{Audio, Caption, Streams, Track, Video};

use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    InvalidData,
    WrongVideo,
    SignIn,
    Unavailable,
    NoDirectStreams,
}

/// A status other than OK must never be treated as a format compatibility error.
pub fn check_video(player: &Value, id: &str) -> Result<(), Error> {
    match player
        .pointer("/playabilityStatus/status")
        .and_then(Value::as_str)
    {
        Some("OK") => (),
        Some("LOGIN_REQUIRED") => return Err(Error::SignIn),
        Some(_) => return Err(Error::Unavailable),
        None => return Err(Error::InvalidData),
    }
    if player
        .pointer("/videoDetails/videoId")
        .and_then(Value::as_str)
        != Some(id)
        || id.len() != 11
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::WrongVideo);
    }
    if player
        .pointer("/playabilityStatus/liveStreamability")
        .is_some()
        || player
            .pointer("/videoDetails/isLive")
            .and_then(Value::as_bool)
            == Some(true)
        || ["licenseInfos", "drmFamilies", "drmSystems"]
            .iter()
            .any(|key| player["streamingData"].get(key).is_some())
    {
        return Err(Error::Unavailable);
    }
    Ok(())
}

/// Parse one response and keep public metadata separate from private media locations.
pub struct VideoInfo {
    pub details: VideoDetails,
    pub streams: Streams,
}

impl VideoInfo {
    pub fn from_player(player: &Value, id: &str, data: Option<&Value>) -> Result<Self, Error> {
        let streams = Streams::parse(player, id)?;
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
