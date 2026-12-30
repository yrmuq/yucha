// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Collect and classify complementary player responses across multiple InnerTube clients.

use crate::{Error, check_video, expiry, login, page, segments};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Playability {
    Ok,
    LiveOffline,
    AgeGated,
    GatedCommunity,
    LoginRequired,
    Unplayable,
    Invalid,
}

pub(crate) fn classify_playability(player: &Value) -> Playability {
    let ps = &player["playabilityStatus"];
    let status = ps["status"].as_str().unwrap_or_default();
    if status == "OK" {
        return Playability::Ok;
    }
    if status == "LIVE_STREAM_OFFLINE" {
        return Playability::LiveOffline;
    }
    if ps.get("desktopLegacyAgeGateReason").is_some()
        || matches!(status, "AGE_CHECK_REQUIRED" | "AGE_VERIFICATION_REQUIRED")
    {
        return Playability::AgeGated;
    }
    let reason = ps["reason"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ["confirm your age", "age-restricted", "inappropriate"]
        .iter()
        .any(|needle| reason.contains(needle))
    {
        return Playability::AgeGated;
    }
    if status == "LOGIN_REQUIRED" {
        if ps["reason"].as_str() == Some("Please sign in") {
            return Playability::GatedCommunity;
        }
        return Playability::LoginRequired;
    }
    if status.is_empty() {
        Playability::Invalid
    } else {
        Playability::Unplayable
    }
}

pub(crate) fn is_live_response(player: &Value) -> bool {
    player
        .pointer("/videoDetails/isLive")
        .and_then(Value::as_bool)
        == Some(true)
        || player
            .pointer("/microformat/playerMicroformatRenderer/liveBroadcastDetails/isLiveNow")
            .and_then(Value::as_bool)
            == Some(true)
}

pub(crate) fn unpack(mut value: Value) -> Result<Value, Error> {
    if value.get("playabilityStatus").is_some() {
        return Ok(value);
    }
    for key in ["playerResponse", "player_response"] {
        if let Some(inner) = value.get_mut(key) {
            let mut player = match inner.take() {
                Value::String(raw) => serde_json::from_str(&raw).map_err(|_| Error::InvalidData)?,
                inner => inner,
            };
            if !player.is_object() {
                return Err(Error::InvalidData);
            }
            if login::response_state(&value) == Some(false)
                || login::response_state(&player).is_none()
            {
                player["responseContext"] = value["responseContext"].take();
            }
            return Ok(player);
        }
    }
    Ok(value)
}

pub(crate) fn watch(page: &str, id: &str) -> Result<Value, Error> {
    merge_watch(page, id, page::player_responses(page)?)
}

pub(crate) fn watch_warm(
    page: &str,
    id: &str,
    solver: &crate::challenge::ChallengeSolver,
) -> Result<Value, Error> {
    merge_watch(page, id, page::player_responses_warm(page, solver)?)
}

fn merge_watch(page: &str, id: &str, responses: Vec<Value>) -> Result<Value, Error> {
    let mut result: Option<Value> = None;
    for response in responses {
        let response = unpack(response)?;
        if response.get("playabilityStatus").is_none() {
            continue;
        }
        if result.is_some()
            && response
                .pointer("/videoDetails/videoId")
                .and_then(Value::as_str)
                .is_some_and(|other| other != id)
        {
            continue;
        }
        // Keep age-gated / gated-community watch responses so fallback clients can resolve them,
        // while preserving videoDetails/microformat metadata.
        let playability = classify_playability(&response);
        if playability == Playability::Ok {
            check_video(&response, id)?;
        }
        if let Some(first) = &mut result {
            supplement(first, response);
        } else {
            result = Some(response);
        }
    }
    let mut player = result.ok_or(Error::InvalidData)?;
    crate::metadata::supplement_page(&mut player, page);
    Ok(player)
}

fn append(target: &mut Value, extra: &mut Value, limit: usize) {
    if let Value::Array(mut values) = extra.take() {
        if let Some(items) = target.as_array_mut() {
            items.extend(values.into_iter().take(limit.saturating_sub(items.len())));
        } else {
            values.truncate(limit);
            *target = Value::Array(values);
        }
    }
}

pub(crate) fn supplement(player: &mut Value, mut extra: Value) {
    if classify_playability(player) != Playability::Ok
        && classify_playability(&extra) == Playability::Ok
    {
        player["playabilityStatus"] = extra["playabilityStatus"].take();
    }
    if login::response_state(&extra) == Some(false)
        || (login::response_state(player).is_none() && login::response_state(&extra).is_some())
    {
        player["responseContext"] = extra["responseContext"].take();
    }
    for key in [
        "videoId",
        "title",
        "author",
        "channelId",
        "lengthSeconds",
        "shortDescription",
        "thumbnail",
        "viewCount",
        "keywords",
        "isLive",
        "isLiveContent",
        "isUpcoming",
        "isPostLiveDvr",
    ] {
        let value = &player["videoDetails"][key];
        if (value.is_null() || value == "") && !extra["videoDetails"][key].is_null() {
            player["videoDetails"][key] = extra["videoDetails"][key].take();
        }
    }
    if player["microformat"].is_null() {
        player["microformat"] = extra["microformat"].take();
    }
    let path = "/captions/playerCaptionsTracklistRenderer/captionTracks";
    if let Some(items) = extra.pointer_mut(path) {
        if let Some(current) = player.pointer_mut(path) {
            append(current, items, 256);
        } else {
            player["captions"] = extra["captions"].take();
        }
    }
    let data = &mut player["streamingData"];
    let additional = &mut extra["streamingData"];
    if !additional.is_object() || expiry::lifetime(additional) == Some(0) {
        return;
    }
    if !data.is_object() || expiry::lifetime(data) == Some(0) {
        *data = additional.take();
        return;
    }
    if let Some(seconds) = expiry::lifetime(data)
        .into_iter()
        .chain(expiry::lifetime(additional))
        .min()
    {
        data["expiresInSeconds"] = seconds.into();
    }
    for key in ["formats", "adaptiveFormats"] {
        if additional[key].is_array() {
            append(&mut data[key], &mut additional[key], 512);
        }
    }
    let clock = expiry::Clock::new();
    for (key, ua_key, dash) in [
        ("hlsManifestUrl", "_yucha_hls_ua", false),
        ("dashManifestUrl", "_yucha_dash_ua", true),
    ] {
        let valid = |v: &Value| {
            v.as_str()
                .and_then(|s| segments::manifest_url(s, dash))
                .is_some_and(|url| clock.fresh(&url))
        };
        if !valid(&data[key]) && valid(&additional[key]) {
            data[key] = additional[key].take();
            if !additional[ua_key].is_null() {
                data[ua_key] = additional[ua_key].take();
            }
        }
    }
}
