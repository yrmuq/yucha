// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Watch-page and collection data assignments, based on YoutubeBaseInfoExtractor.

use super::Error;
use rquickjs::{Context, Function, Runtime};
use serde_json::Value;
use std::time::{Duration, Instant};

pub const MAX_PAGE: usize = 8 * 1024 * 1024;

pub fn player_response(page: &str) -> Result<Value, Error> {
    player_responses(page)?
        .into_iter()
        .next()
        .ok_or(Error::InvalidData)
}

/// Preserve source order so the caller can check access and video identity
/// before using additional data from the same watch page.
pub(crate) fn player_responses(page: &str) -> Result<Vec<Value>, Error> {
    extract(page, true)
}

pub fn initial_data(page: &str) -> Result<Value, Error> {
    extract(page, false)?
        .into_iter()
        .next()
        .ok_or(Error::InvalidData)
}

fn extract(page: &str, player: bool) -> Result<Vec<Value>, Error> {
    if page.is_empty() || page.len() > MAX_PAGE {
        return Err(Error::InvalidData);
    }
    // Only the bundled scanner is executable. Network content is a string argument.
    let runtime = Runtime::new().map_err(|_| Error::InvalidData)?;
    runtime.set_memory_limit(48 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let deadline = Instant::now() + Duration::from_millis(500);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = Context::full(&runtime).map_err(|_| Error::InvalidData)?;
    let entries = context
        .with(|ctx| {
            let scanner = ctx.eval::<Function, _>(include_str!("page.js"))?;
            scanner.call::<_, Vec<Vec<String>>>((page, player))
        })
        .map_err(|_| Error::InvalidData)?;
    // The scanner counts JS code units. Also limit the total in UTF-8 bytes.
    let mut remaining = 4 * 1024 * 1024usize;
    let mut results = Vec::new();
    for entry in entries {
        let [kind, raw] = entry.as_slice() else {
            return Err(Error::InvalidData);
        };
        remaining = remaining.checked_sub(raw.len()).ok_or(Error::InvalidData)?;
        let mut data: Value = serde_json::from_str(raw).map_err(|_| Error::InvalidData)?;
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
        let html = r#"<script>var ytInitialPlayerResponse = {"name":"🎞привет }; hard \"","nested":{"count":5}}; throw 1;</script>"#;
        let item = player_response(html).unwrap();
        assert_eq!(item["nested"]["count"], 5);
        assert!(initial_data(html).is_err());
        assert_eq!(
            initial_data(r#"<script>window['ytInitialData'] = {"list":[1,2]}</script>"#).unwrap()["list"]
                [1],
            2
        );
        assert_eq!(
            initial_data(
                r#"<script type="application/json" id="yt-initial-data">{"a":42}</script>"#
            )
            .unwrap()["a"],
            42
        );
    }
    #[test]
    fn decodes_player_data_in_source_order_without_skipping_denials() {
        let page = r#"
          <script>
            window["ytInitialPlayerResponse"] = {"playabilityStatus":{"status":"LOGIN_REQUIRED"}};
            ytplayer.config = {"args":{"player_response":"{\"videoDetails\":{\"videoId\":\"abc\"}}"}};
            ytplayer.config.args.player_response = '{"title":"second"}';
            ytplayer.bootstrapPlayerResponse = JSON.parse ( "{\"title\":\"third\"}" );
            player_response = JSON.parse('\x7b\x22title\x22:\x22it\'s fine\x22\u007d');
          </script>
          <script id='yt-initial-player-response' type='application/json'>{"title":"last"}</script>"#;
        let items = player_responses(page).unwrap();
        assert_eq!(items.len(), 6);
        assert_eq!(items[0], player_response(page).unwrap());
        assert_eq!(items[0]["playabilityStatus"]["status"], "LOGIN_REQUIRED");
        assert_eq!(items[1]["videoDetails"]["videoId"], "abc");
        assert_eq!(items[2]["title"], "second");
        assert_eq!(items[3]["title"], "third");
        assert_eq!(items[4]["title"], "it's fine");
        assert_eq!(items[5]["title"], "last");
    }

    #[test]
    fn ignores_decoy_assignments_in_comments_strings_and_unrelated_json() {
        let page = r#"
          <!-- <script>ytInitialPlayerResponse = {}</script> -->
          <script type="application/json">{"text":"ytInitialPlayerResponse = {}"}</script>
          <script>
            // ytInitialPlayerResponse = {};
            /* window.ytInitialPlayerResponse = {}; */
            const a = 'player_response = {}';
            const b = "ytplayer.config.args.player_response = {}";
            const c = `ytplayer.bootstrapPlayerResponse = {}`;
            ytplayer.config = {"args":{"player_response":{"title":"real"}}};
          </script>"#;
        let items = player_responses(page).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["title"], "real");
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
            "myytInitialPlayerResponse={}",
            "ytInitialPlayerResponse={} || sideEffect()",
            "ytInitialPlayerResponse=JSON.parse('{}'+sideEffect())",
            "ytInitialPlayerResponse=JSON.parse('{}',sideEffect)",
            r#"ytInitialPlayerResponse=JSON.parse('{\q}')"#,
        ] {
            assert!(player_response(text).is_err(), "{text}");
        }
        assert!(player_response(&"x".repeat(MAX_PAGE + 1)).is_err());
        assert!(player_responses(&"player_response={};".repeat(17)).is_err());
    }
}
