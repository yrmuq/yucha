// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Collect complementary player responses for a single watch request.
use crate::{Error, check_video, expiry, login, page, segments};
use serde_json::Value;

pub(super) fn unpack(mut value: Value) -> Result<Value, Error> {
    // An outer status is authoritative even when another response is embedded.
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

pub(super) fn watch(page: &str, id: &str) -> Result<Value, Error> {
    let mut result: Option<Value> = None;
    for response in page::player_responses(page)? {
        let response = unpack(response)?;
        if response.get("playabilityStatus").is_none() {
            continue;
        }
        // A later recommendation must neither add media nor change the session.
        if result.is_some()
            && response
                .pointer("/videoDetails/videoId")
                .and_then(Value::as_str)
                .is_some_and(|other| other != id)
        {
            continue;
        }
        check_video(&response, id)?;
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

// Both responses have already passed check_video for the same ID.
pub(super) fn supplement(player: &mut Value, mut extra: Value) {
    if login::response_state(&extra) == Some(false)
        || (login::response_state(player).is_none() && login::response_state(&extra).is_some())
    {
        player["responseContext"] = extra["responseContext"].take();
    }
    for key in [
        "title",
        "author",
        "channelId",
        "lengthSeconds",
        "shortDescription",
        "thumbnail",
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
    for (key, dash) in [("hlsManifestUrl", false), ("dashManifestUrl", true)] {
        let valid = |v: &Value| {
            v.as_str()
                .and_then(|s| segments::manifest_url(s, dash))
                .is_some_and(|url| clock.fresh(&url))
        };
        if !valid(&data[key]) && valid(&additional[key]) {
            data[key] = additional[key].take();
        }
    }
}
