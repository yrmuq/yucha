// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read explicit account state from YouTube's page data without executing page code.

use serde_json::Value;

pub(super) fn response_state(data: &Value) -> Option<bool> {
    data.pointer("/responseContext/mainAppWebResponseContext/loggedOut")
        .and_then(Value::as_bool)
        .map(|out| !out)
}

#[derive(Default)]
pub(super) struct State {
    pub(super) login: Option<bool>,
    pub(super) version: Option<String>,
}

pub(super) fn signed_in(page: &str) -> Option<bool> {
    parse(page)?.login
}

fn version(data: &Value) -> Option<String> {
    [
        data.get("INNERTUBE_CLIENT_VERSION"),
        data.pointer("/INNERTUBE_CONTEXT/client/clientVersion"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .find(|v| {
        (1..=64).contains(&v.len())
            && v.split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
    })
    .map(str::to_owned)
}

pub(super) fn parse(page: &str) -> Option<State> {
    if page.len() > super::MAX_PAGE {
        return None;
    }
    let page = page.trim_start();
    let mut state = State::default();
    if page.starts_with('{') {
        state.login = response_state(&serde_json::from_str(page).ok()?);
        return Some(state);
    }
    let mut remaining = page;
    while let Some((_, tag)) = remaining.split_once("<script") {
        remaining = tag;
        if !tag.starts_with('>') && !tag.starts_with(char::is_whitespace) {
            continue;
        }
        let (_, content) = tag.split_once('>')?;
        let (script, rest) = content.split_once("</script>")?;
        remaining = rest;
        if script.contains("LOGGED_IN")
            || script.contains("mainAppWebResponseContext")
            || script.contains("INNERTUBE_")
        {
            let _ = script_state(script, &mut state);
        }
    }
    Some(state)
}

fn script_state(mut script: &str, state: &mut State) -> Option<()> {
    while !script.is_empty() {
        // Skip quoted text and comments, including cookie banners and video descriptions.
        if let Some(comment) = script.strip_prefix("//") {
            script = comment.split_once('\n').map_or("", |(_, next)| next);
        } else if let Some(comment) = script.strip_prefix("/*") {
            script = comment.split_once("*/")?.1;
        } else if let Some(quote @ (b'"' | b'\'' | b'`')) = script.as_bytes().first().copied() {
            let mut bytes = script.bytes().enumerate().skip(1);
            let end = loop {
                let (i, b) = bytes.next()?;
                if b == quote {
                    break i + 1;
                }
                if b == b'\\' {
                    bytes.next()?;
                }
            };
            script = &script[end..];
        } else if let Some((start, config)) = assignment(script) {
            let mut stream = serde_json::Deserializer::from_str(start).into_iter::<Value>();
            let data = stream.next()?.ok()?;
            script = start[stream.byte_offset()..].trim_start();
            let found = if config {
                script = script.strip_prefix(')')?;
                if state.version.is_none() {
                    state.version = version(&data);
                }
                data.get("LOGGED_IN").and_then(Value::as_bool)
            } else {
                response_state(&data)
            };
            if state.login != Some(false) {
                state.login = found.or(state.login);
            }
        } else {
            let word = script
                .trim_start_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'));
            script = if word.len() == script.len() {
                &script[script.chars().next()?.len_utf8()..]
            } else {
                word
            };
        }
    }
    Some(())
}

fn assignment(script: &str) -> Option<(&str, bool)> {
    if let Some(call) = script.strip_prefix("ytcfg.set") {
        let data = call.trim_start().strip_prefix('(')?.trim_start();
        return data.starts_with('{').then_some((data, true));
    }
    for key in [
        "ytInitialData",
        "ytInitialPlayerResponse",
        r#"window["ytInitialData"]"#,
        "window['ytInitialData']",
        r#"window["ytInitialPlayerResponse"]"#,
        "window['ytInitialPlayerResponse']",
    ] {
        if let Some(suffix) = script.strip_prefix(key) {
            let data = suffix.trim_start().strip_prefix('=')?.trim_start();
            if data.starts_with('{') {
                return Some((data, false));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bounded_web_version_from_config_is_used() {
        let html =
            r#"<script>ytcfg.set({"INNERTUBE_CLIENT_VERSION":"2.20261229.00.00"});</script>"#;
        assert_eq!(
            parse(html).unwrap().version.as_deref(),
            Some("2.20261229.00.00")
        );
        let nested = r#"<script>ytcfg.set({"INNERTUBE_CONTEXT":{"client":{"clientVersion":"2.1"}}});</script>"#;
        assert_eq!(parse(nested).unwrap().version.as_deref(), Some("2.1"));
        for bad in ["", "2..3", "1a", "1/2", "3.4?test", &"9".repeat(65)] {
            let html =
                format!(r#"<script>ytcfg.set({{"INNERTUBE_CLIENT_VERSION":"{bad}"}});</script>"#);
            assert_eq!(parse(&html).unwrap().version, None);
        }
    }

    #[test]
    fn only_a_structured_boolean_verifies_the_session() {
        let html = r#"<script nonce="fixture">var ytcfg={};ytcfg.set({"x":1});ytcfg.set( {"LOGGED_IN": true} );</script>"#;
        assert_eq!(signed_in(html), Some(true));
        for page in [
            r#"<span>ytcfg.set({"LOGGED_IN":true})</span>"#,
            r#"<script>var msg='ytcfg.set({"LOGGED_IN":true})';</script>"#,
            r#"<script>/*ytcfg.set({"LOGGED_IN":true});*/</script>"#,
            r#"<script>myytcfg.set({"LOGGED_IN":true});</script>"#,
            r#"<script>ytcfg.set({"LOGGED_IN":"true"});</script>"#,
            r#"<script>ytcfg.set({"LOGGED_IN":true};</script>"#,
            r#"<script>ytcfg.set({"LOGGED_IN":fn()});</script>"#,
        ] {
            assert_eq!(signed_in(page), None);
        }
    }

    #[test]
    fn explicit_logout_wins_over_other_markers_in_either_order() {
        let data = r#"{"responseContext":{"mainAppWebResponseContext":{"loggedOut":false}}}"#;
        let html = format!("<script>var ytInitialData = {data};</script>");
        assert_eq!(signed_in(data), Some(true));
        assert_eq!(signed_in(&html), Some(true));
        let out = r#"<script>ytcfg.set({"LOGGED_IN":false});</script>"#;
        assert_eq!(signed_in(&format!("{html}{out}")), Some(false));
        assert_eq!(signed_in(&format!("{out}{html}")), Some(false));
        let mixed = r#"<script>ytcfg.set({"LOGGED_IN":true});var ytInitialPlayerResponse={"responseContext":{"mainAppWebResponseContext":{"loggedOut":true}}};</script>"#;
        assert_eq!(signed_in(mixed), Some(false));
    }
}
