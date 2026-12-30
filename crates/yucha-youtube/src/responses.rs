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

fn append_text(value: &Value, out: &mut String) {
    if out.len() >= 1024 {
        return;
    }
    if let Some(s) = value.as_str() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&s.to_ascii_lowercase());
        return;
    }
    if let Some(s) = value.get("simpleText").and_then(Value::as_str) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&s.to_ascii_lowercase());
    }
    if let Some(runs) = value.get("runs").and_then(Value::as_array) {
        for run in runs {
            if out.len() >= 1024 {
                break;
            }
            if let Some(s) = run.get("text").and_then(Value::as_str) {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&s.to_ascii_lowercase());
            }
        }
    }
}

fn playability_text(ps: &Value) -> String {
    let mut text = String::new();
    append_text(&ps["reason"], &mut text);
    if let Some(messages) = ps["messages"].as_array() {
        for msg in messages {
            append_text(msg, &mut text);
        }
    }
    let renderer = &ps["errorScreen"]["playerErrorMessageRenderer"];
    append_text(&renderer["reason"], &mut text);
    append_text(&renderer["subreason"], &mut text);
    text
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
    let reason = playability_text(ps);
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
    if [
        "sign in",
        "login required",
        "private video",
        "this video is private",
        "members-only",
        "channel's members",
        "join this channel",
    ]
    .iter()
    .any(|needle| reason.contains(needle))
    {
        return Playability::LoginRequired;
    }
    if status.is_empty() {
        Playability::Invalid
    } else {
        Playability::Unplayable
    }
}

pub(crate) fn is_playable_item(item: &Value) -> bool {
    item["type"] != "FORMAT_STREAM_TYPE_OTF"
        && ![
            "drmFamilies",
            "drmTrackType",
            "drmSystems",
            "licenseInfos",
            "targetDurationSec",
        ]
        .iter()
        .any(|key| item.get(key).is_some())
        && crate::locations::extract(item).is_some()
}

pub(crate) fn has_usable_streams(player: &Value) -> bool {
    let data = &player["streamingData"];
    if !data.is_object() || expiry::lifetime(data) == Some(0) {
        return false;
    }
    let has_direct = ["formats", "adaptiveFormats"].iter().any(|field| {
        data[field]
            .as_array()
            .is_some_and(|arr| arr.iter().any(is_playable_item))
    });
    if has_direct {
        return true;
    }
    let clock = expiry::Clock::new();
    [("hlsManifestUrl", false), ("dashManifestUrl", true)]
        .iter()
        .any(|&(key, dash)| {
            data[key]
                .as_str()
                .and_then(|s| segments::manifest_url(s, dash))
                .is_some_and(|url| clock.fresh(&url))
        })
}

fn playability_rank(playability: Playability, usable_streams: bool) -> u8 {
    match playability {
        Playability::Ok if usable_streams => 5,
        Playability::LoginRequired | Playability::GatedCommunity => 4,
        Playability::AgeGated => 3,
        Playability::LiveOffline => 2,
        Playability::Unplayable => 1,
        Playability::Ok | Playability::Invalid => 0,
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
            supplement(first, response, false);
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

pub(crate) fn supplement(player: &mut Value, mut extra: Value, prefer_extra_streams: bool) {
    let player_usable = has_usable_streams(player);
    let extra_usable = has_usable_streams(&extra);
    if playability_rank(classify_playability(&extra), extra_usable)
        > playability_rank(classify_playability(player), player_usable)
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
    if prefer_extra_streams && extra_usable {
        std::mem::swap(&mut player["streamingData"], &mut extra["streamingData"]);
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
