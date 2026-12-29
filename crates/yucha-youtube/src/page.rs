// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Watch-page and collection data assignments, based on YoutubeBaseInfoExtractor.

use super::Error;
use rquickjs::{Context, Function, Runtime};
use serde_json::Value;
use std::time::{Duration, Instant};

pub const MAX_PAGE: usize = 8 * 1024 * 1024;

pub fn player_response(page: &str) -> Result<Value, Error> {
    extract(page, true)
}

pub fn initial_data(page: &str) -> Result<Value, Error> {
    extract(page, false)
}

fn extract(page: &str, player: bool) -> Result<Value, Error> {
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
    let raw: String = context
        .with(|ctx| {
            let scanner = ctx.eval::<Function, _>(include_str!("page.js"))?;
            scanner.call::<_, String>((page, player))
        })
        .map_err(|_| Error::InvalidData)?;
    // A JSON stream handles braces, semicolons and escaped quotes inside video titles.
    let data = serde_json::Deserializer::from_str(&raw)
        .into_iter::<Value>()
        .next()
        .ok_or(Error::InvalidData)?
        .map_err(|_| Error::InvalidData)?;
    if !data.is_object() {
        return Err(Error::InvalidData);
    }
    Ok(data)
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
    fn never_evaluate_page_code_or_accept_unbounded_data() {
        for text in [
            "",
            "ytInitialPlayerResponse=({})",
            "ytInitialPlayerResponse=(()=>({}))()",
            "ytInitialPlayerResponse={x:foo()}",
            "ytInitialPlayerResponse=null",
            "ytInitialPlayerResponse=[1]",
            "myytInitialPlayerResponse={}",
        ] {
            assert!(player_response(text).is_err(), "{text}");
        }
        assert!(player_response(&"x".repeat(MAX_PAGE + 1)).is_err());
    }
}
