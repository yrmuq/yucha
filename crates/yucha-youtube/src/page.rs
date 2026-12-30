// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Watch-page data assignments, adapted from yt-dlp YoutubeBaseInfoExtractor.

use crate::{Error, challenge::ChallengeSolver};
use rquickjs::{Context, Function, Runtime};
use serde_json::Value;
use std::time::{Duration, Instant};

pub const MAX_PAGE: usize = 12 * 1024 * 1024;

pub fn player_response(page: &str) -> Result<Value, Error> {
    player_responses(page)?
        .into_iter()
        .next()
        .ok_or(Error::InvalidData)
}

/// Preserve source order so callers can check access and video identity
/// before using additional data from the same watch page.
pub(crate) fn player_responses(page: &str) -> Result<Vec<Value>, Error> {
    decode_entries(extract_standalone(page, true)?)
}

pub(crate) fn player_responses_warm(
    page: &str,
    solver: &ChallengeSolver,
) -> Result<Vec<Value>, Error> {
    decode_entries(extract_warm(page, true, solver)?)
}

pub fn initial_data(page: &str) -> Result<Value, Error> {
    decode_entries(extract_standalone(page, false)?)?
        .into_iter()
        .next()
        .ok_or(Error::InvalidData)
}

pub(crate) fn initial_data_warm(page: &str, solver: &ChallengeSolver) -> Result<Value, Error> {
    decode_entries(extract_warm(page, false, solver)?)?
        .into_iter()
        .next()
        .ok_or(Error::InvalidData)
}

fn extract_warm(
    page: &str,
    player: bool,
    solver: &ChallengeSolver,
) -> Result<Vec<Vec<String>>, Error> {
    if page.is_empty() || page.len() > MAX_PAGE {
        return Err(Error::InvalidData);
    }
    solver
        .scan_page(page, player)
        .map_err(|()| Error::InvalidData)
}

fn extract_standalone(page: &str, player: bool) -> Result<Vec<Vec<String>>, Error> {
    if page.is_empty() || page.len() > MAX_PAGE {
        return Err(Error::InvalidData);
    }
    // Only the bundled scanner is executable. Network content is passed as a string argument.
    let runtime = Runtime::new().map_err(|_| Error::InvalidData)?;
    runtime.set_memory_limit(64 * 1024 * 1024);
    runtime.set_max_stack_size(1024 * 1024);
    let deadline = Instant::now() + Duration::from_millis(1500);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = Context::full(&runtime).map_err(|_| Error::InvalidData)?;
    context
        .with(|ctx| {
            let scanner = ctx.eval::<Function, _>(include_str!("page.js"))?;
            scanner.call::<_, Vec<Vec<String>>>((page, player))
        })
        .map_err(|_| Error::InvalidData)
}

fn decode_entries(entries: Vec<Vec<String>>) -> Result<Vec<Value>, Error> {
    let mut remaining = 6 * 1024 * 1024usize;
    let mut results = Vec::new();
    for entry in entries {
        let [kind, raw] = entry.as_slice() else {
            return Err(Error::InvalidData);
        };
        remaining = remaining.checked_sub(raw.len()).ok_or(Error::InvalidData)?;
        let mut data: Value = match serde_json::from_str(raw) {
            Ok(data) => data,
            // YouTube watch pages emit non-JSON JS stubs like
            // `window.ytplayer.config={args:{raw_player_response:...}}` alongside valid JSON.
            Err(_) if kind == "config" => continue,
            Err(_) => return Err(Error::InvalidData),
        };
        if kind == "config" {
            let Some(response) = data.pointer_mut("/args/player_response") else {
                continue;
            };
            data = match response.take() {
                Value::String(raw) => serde_json::from_str(&raw).map_err(|_| Error::InvalidData)?,
                value => value,
            };
        }
        if !data.is_object() {
            return Err(Error::InvalidData);
        }
        results.push(data);
    }
    if results.is_empty() {
        return Err(Error::InvalidData);
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignment_is_data_and_handles_semicolons_and_unicode() {
        let html = r#"<script>var ytInitialPlayerResponse = {"name":"🎞привет }; hard \"","nested":{"count":5}}; throw 1;</script><script>window.ytplayer.config={args:{raw_player_response:window.ytplayer.bootstrapPlayerResponse}};</script>"#;
        let item = player_response(html).unwrap();
        assert_eq!(item["nested"]["count"], 5);
        assert!(initial_data(html).is_err());
        assert_eq!(
            initial_data(r#"<script>window['ytInitialData'] = {"list":[1,2]}</script>"#).unwrap()["list"]
                [1],
            2
        );
    }

    #[test]
    fn never_evaluate_page_code_or_accept_unbounded_data() {
        for text in [
            "",
            "ytInitialPlayerResponse=({})",
            "ytInitialPlayerResponse=(()=>({}))()",
            "ytInitialPlayerResponse={x:foo()}",
            "ytInitialPlayerResponse=null",
            "ytInitialPlayerResponse=[1]",
            "ytInitialPlayerResponse={} || sideEffect()",
        ] {
            assert!(player_response(text).is_err(), "{text}");
        }
        assert!(player_response(&"x".repeat(MAX_PAGE + 1)).is_err());
    }
}
