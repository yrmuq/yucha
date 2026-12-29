// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read explicit account state from YouTube's page data without executing page code.

use serde_json::{Value, json};

pub(super) fn response_state(data: &Value) -> Option<bool> {
    data.pointer("/responseContext/mainAppWebResponseContext/loggedOut")
        .and_then(Value::as_bool)
        .map(|out| !out)
}

#[derive(Default)]
pub(super) struct State {
    pub(super) login: Option<bool>,
    pub(super) version: Option<String>,
    pub(super) config: WebConfig,
}

/// Session and client fields used by YoutubeBaseInfoExtractor for one WEB player request.
#[derive(Default)]
pub(super) struct WebConfig {
    pub(super) visitor: Option<String>,
    pub(super) index: Option<u32>,
    pub(super) delegated: Option<String>,
    pub(super) user: Option<String>,
    pub(super) context: Option<Value>,
    pub(super) sts: Option<u32>,
    pub(super) api_key: Option<String>,
    pub(super) player_url: Option<String>,
}

fn number(value: &Value) -> Option<u32> {
    if let Some(n) = value.as_u64() {
        return n.try_into().ok();
    }
    let digits = value.as_str()?;
    if !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn identifier(raw: &str) -> Option<&str> {
    ((1..=128).contains(&raw.len())
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then_some(raw)
}

fn visitor(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    ((1..=4096).contains(&raw.len())
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.%+/=".contains(&b)))
    .then(|| raw.to_owned())
}

// DATASYNC_ID contains "channel||user" on delegated channels and "user||" on the primary channel.
fn data_sync_id(raw: &str) -> Option<(Option<&str>, &str)> {
    match raw.split_once("||") {
        Some((channel, user)) if !user.is_empty() => {
            Some((Some(identifier(channel)?), identifier(user)?))
        }
        Some((user, _)) => Some((None, identifier(user)?)),
        None => Some((None, identifier(raw)?)),
    }
}

impl WebConfig {
    pub(super) fn supplement(&mut self, data: &Value) -> bool {
        let index = number(&data["SESSION_INDEX"]);
        let sync = [
            &data["DATASYNC_ID"],
            &data["responseContext"]["mainAppWebResponseContext"]["datasyncId"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .find_map(data_sync_id);
        let delegated = data["DELEGATED_SESSION_ID"]
            .as_str()
            .and_then(identifier)
            .or_else(|| sync.and_then(|(channel, _)| channel));
        let user = data["USER_SESSION_ID"]
            .as_str()
            .and_then(identifier)
            .or_else(|| sync.map(|(_, user)| user));
        // Never join account identifiers from contradictory responses.
        if self.index.zip(index).is_some_and(|(a, b)| a != b)
            || self.user.as_deref().zip(user).is_some_and(|(a, b)| a != b)
            || self
                .delegated
                .as_deref()
                .zip(delegated)
                .is_some_and(|(a, b)| a != b)
        {
            return false;
        }
        if self.visitor.is_none() {
            self.visitor = [
                &data["VISITOR_DATA"],
                &data["INNERTUBE_CONTEXT"]["client"]["visitorData"],
                &data["responseContext"]["visitorData"],
            ]
            .into_iter()
            .find_map(visitor);
        }
        self.index = self.index.or(index);
        if self.delegated.is_none() {
            self.delegated = delegated.map(str::to_owned);
        }
        if self.user.is_none() {
            self.user = user.map(str::to_owned);
        }
        true
    }

    fn read_config(&mut self, data: &Value) {
        self.supplement(data);
        if self.player_url.is_none() {
            self.player_url =
                [
                    &data["PLAYER_JS_URL"],
                    &data["WEB_PLAYER_CONTEXT_CONFIGS"]["WEB_PLAYER_CONTEXT_CONFIG_ID_KEVLAR_WATCH"]
                        ["jsUrl"],
                ]
                .into_iter()
                .filter_map(Value::as_str)
                .find(|raw| {
                    (1..=2048).contains(&raw.len())
                        && !raw.chars().any(|c| c.is_whitespace() || c.is_control())
                })
                .map(str::to_owned);
        }
        self.sts = self.sts.or_else(|| number(&data["STS"]).filter(|n| *n > 0));
        if self.api_key.is_none() {
            self.api_key = data["INNERTUBE_API_KEY"]
                .as_str()
                .and_then(identifier)
                .map(str::to_owned);
        }
        // Never forward the whole page context. It may also contain URLs and user data.
        let client = &data["INNERTUBE_CONTEXT"]["client"];
        for key in [
            "gl",
            "clientFormFactor",
            "clientScreen",
            "platform",
            "deviceMake",
            "deviceModel",
            "browserName",
            "browserVersion",
            "osName",
            "osVersion",
        ] {
            if let Some(value) = client[key].as_str().filter(|s| {
                (1..=128).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b" -_.,()".contains(&b))
            }) {
                let context = self.context.get_or_insert_with(|| json!({"client":{}}));
                if context["client"][key].is_null() {
                    context["client"][key] = value.into();
                }
            }
        }
    }
}

fn web_client(data: &Value) -> bool {
    data.get("INNERTUBE_CONTEXT_CLIENT_NAME")
        .is_none_or(|id| number(id) == Some(1))
        && [
            data.get("INNERTUBE_CLIENT_NAME"),
            data.pointer("/INNERTUBE_CONTEXT/client/clientName"),
        ]
        .into_iter()
        .flatten()
        .all(|name| name == "WEB")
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
        let response = serde_json::from_str(page).ok()?;
        state.login = response_state(&response);
        state.config.supplement(&response);
        return Some(state);
    }
    let mut remaining = page;
    while let Some((_, next)) = remaining.split_once('<') {
        remaining = next;
        if let Some(comment) = next.strip_prefix("!--") {
            remaining = comment.split_once("-->")?.1;
            continue;
        }
        let Some(tag) = next.strip_prefix("script") else {
            continue;
        };
        if !tag.starts_with('>') && !tag.starts_with(char::is_whitespace) {
            continue;
        }
        let (attributes, content) = tag.split_once('>')?;
        let (script, rest) = content.split_once("</script>")?;
        remaining = rest;
        let attributes = attributes.to_ascii_lowercase();
        if attributes.contains("application/json") || attributes.contains("text/plain") {
            continue;
        }
        if script.contains("ytcfg") || script.contains("mainAppWebResponseContext") {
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
                let marker = data.get("LOGGED_IN").and_then(Value::as_bool);
                if web_client(&data) {
                    state.config.read_config(&data);
                    if state.version.is_none() {
                        state.version = version(&data);
                    }
                    marker
                } else {
                    marker.filter(|logged_in| !logged_in)
                }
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
    if let Some(call) = script
        .strip_prefix("ytcfg.set")
        .or_else(|| script.strip_prefix("window.ytcfg.set"))
    {
        let data = call.trim_start().strip_prefix('(')?.trim_start();
        return data.starts_with('{').then_some((data, true));
    }
    for key in [
        "ytInitialData",
        "ytInitialPlayerResponse",
        "window.ytInitialData",
        "window.ytInitialPlayerResponse",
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
    fn web_config_merges_independent_calls_but_not_quoted_or_foreign_settings() {
        let html = r#"<!-- <script>ytcfg.set({"VISITOR_DATA":"comment"});</script> -->
            <script type="application/json">ytcfg.set({"VISITOR_DATA":"not_js"});</script>
            <script>
                const decoy = 'ytcfg.set({"SESSION_INDEX":8})';
                /* ytcfg.set({"LOGGED_IN":true}); */
                ytcfg.set({"INNERTUBE_CLIENT_NAME":"ANDROID","SESSION_INDEX":9});
                ytcfg.set({"INNERTUBE_CONTEXT_CLIENT_NAME":3,"VISITOR_DATA":"wrong"});
                ytcfg.set({"INNERTUBE_CONTEXT_CLIENT_NAME":1,"INNERTUBE_CONTEXT":{"client":{
                    "clientName":"WEB","visitorData":"visitor%3D","clientVersion":"2.5","gl":"GB",
                    "browserVersion":"12.2","userAgent":"private","originalUrl":"https://example.invalid",
                    "deviceModel":{"unsafe":true},"hl":"ignored"},"user":{"unknown":true}}});
                window.ytcfg.set({"SESSION_INDEX":"0","DATASYNC_ID":"channel||user","STS":321});
            </script>
            <script>ytcfg.set({"PLAYER_JS_URL":"/s/player/demo/base.js","INNERTUBE_API_KEY":"fixture_key"});</script>"#;
        let state = parse(html).unwrap();
        assert_eq!(state.login, None);
        assert_eq!(state.version.as_deref(), Some("2.5"));
        let c = state.config;
        assert_eq!(c.index, Some(0));
        assert_eq!(c.visitor.as_deref(), Some("visitor%3D"));
        assert_eq!(c.delegated.as_deref(), Some("channel"));
        assert_eq!(c.user.as_deref(), Some("user"));
        assert_eq!(
            c.context,
            Some(json!({"client":{"gl":"GB","browserVersion":"12.2"}}))
        );
        assert_eq!(c.api_key.as_deref(), Some("fixture_key"));
        assert_eq!(c.player_url.as_deref(), Some("/s/player/demo/base.js"));
        assert_eq!(c.sts, Some(321));
    }

    #[test]
    fn response_context_fills_only_missing_session_metadata() {
        let mut c =
            parse(r#"<script>ytcfg.set({"VISITOR_DATA":"first","SESSION_INDEX":2});</script>"#)
                .unwrap()
                .config;
        c.supplement(&json!({"responseContext":{"visitorData":"other",
            "mainAppWebResponseContext":{"datasyncId":"primary||"}},
            "INNERTUBE_API_KEY":"ignored","PLAYER_JS_URL":"ignored","STS":100}));
        assert_eq!(c.visitor.as_deref(), Some("first"));
        assert_eq!(c.index, Some(2));
        assert_eq!(c.user.as_deref(), Some("primary"));
        assert!(
            c.delegated.is_none()
                && c.api_key.is_none()
                && c.sts.is_none()
                && c.player_url.is_none()
        );
        c.supplement(&json!({"SESSION_INDEX":3,"DELEGATED_SESSION_ID":"wrong_account"}));
        c.supplement(&json!({"DATASYNC_ID":"channel||other"}));
        assert!(c.delegated.is_none());
        assert_eq!(c.user.as_deref(), Some("primary"));
        let mut c = WebConfig::default();
        c.supplement(
            &json!({"responseContext":{"visitorData":"fixture","mainAppWebResponseContext":{
            "datasyncId":"channel||secondary"}}}),
        );
        assert_eq!(c.visitor.as_deref(), Some("fixture"));
        assert_eq!(c.delegated.as_deref(), Some("channel"));
        assert_eq!(c.user.as_deref(), Some("secondary"));
    }

    #[test]
    fn explicit_ids_and_watch_script_fallback_are_supported() {
        let html = r#"<script>ytcfg.set({"DELEGATED_SESSION_ID":"secondary","USER_SESSION_ID":"primary",
            "WEB_PLAYER_CONTEXT_CONFIGS":{"WEB_PLAYER_CONTEXT_CONFIG_ID_KEVLAR_WATCH":{"jsUrl":"/watch/base.js"}}});</script>"#;
        let c = parse(html).unwrap().config;
        assert_eq!(c.delegated.as_deref(), Some("secondary"));
        assert_eq!(c.user.as_deref(), Some("primary"));
        assert_eq!(c.player_url.as_deref(), Some("/watch/base.js"));
    }

    #[test]
    fn invalid_or_unbounded_config_never_supplies_request_values() {
        for index in [json!("-2"), json!("+1"), json!(1.5), json!(u64::MAX)] {
            let config = json!({"SESSION_INDEX":index, "DATASYNC_ID":"bad||pair||broken",
                "VISITOR_DATA":"unsafe\r\nvalue","STS":0,"INNERTUBE_API_KEY":"a?extra=x",
                "PLAYER_JS_URL":"x".repeat(2049),"USER_SESSION_ID":"other\tid",
                "INNERTUBE_CONTEXT":{"client":{"platform":"bad\nvalue","browserName":"a".repeat(129)}}});
            let c = parse(&format!("<script>ytcfg.set({config});</script>"))
                .unwrap()
                .config;
            assert!(c.index.is_none() && c.sts.is_none() && c.context.is_none());
            assert!(c.user.is_none() && c.delegated.is_none() && c.visitor.is_none());
            assert!(c.api_key.is_none() && c.player_url.is_none());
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
        let other =
            r#"<script>ytcfg.set({"INNERTUBE_CLIENT_NAME":"ANDROID","LOGGED_IN":false});</script>"#;
        assert_eq!(signed_in(&format!("{html}{other}")), Some(false));
    }
}
