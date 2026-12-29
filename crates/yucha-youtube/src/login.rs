// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read explicit account state and InnerTube configuration from YouTube's page data.

use serde_json::{Value, json};

pub(crate) fn response_state(data: &Value) -> Option<bool> {
    data.pointer("/responseContext/mainAppWebResponseContext/loggedOut")
        .and_then(Value::as_bool)
        .map(|out| !out)
}

#[derive(Clone, Default)]
pub(crate) struct State {
    pub(crate) login: Option<bool>,
    pub(crate) version: Option<String>,
    pub(crate) config: WebConfig,
}

/// Session and client fields used by YoutubeBaseInfoExtractor for InnerTube requests.
#[derive(Clone, Default)]
pub(crate) struct WebConfig {
    pub(crate) visitor: Option<String>,
    pub(crate) index: Option<u32>,
    pub(crate) delegated: Option<String>,
    pub(crate) user: Option<String>,
    pub(crate) context: Option<Value>,
    pub(crate) sts: Option<u32>,
    pub(crate) api_key: Option<String>,
    pub(crate) player_url: Option<String>,
    pub(crate) encrypted_host_flags: Option<String>,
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
    pub(crate) fn supplement(&mut self, data: &Value) -> bool {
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
            self.player_url = [
                &data["PLAYER_JS_URL"],
                &data["WEB_PLAYER_CONTEXT_CONFIGS"]["WEB_PLAYER_CONTEXT_CONFIG_ID_KEVLAR_WATCH"]
                    ["jsUrl"],
                &data["WEB_PLAYER_CONTEXT_CONFIGS"]["WEB_PLAYER_CONTEXT_CONFIG_ID_EMBEDDED_PLAYER"]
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
        if self.encrypted_host_flags.is_none()
            && let Some(flags) = data
                .pointer("/WEB_PLAYER_CONTEXT_CONFIGS/WEB_PLAYER_CONTEXT_CONFIG_ID_EMBEDDED_PLAYER/encryptedHostFlags")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 2048)
        {
            self.encrypted_host_flags = Some(flags.to_owned());
        }
        self.sts = self.sts.or_else(|| number(&data["STS"]).filter(|n| *n > 0));
        if self.api_key.is_none() {
            self.api_key = data["INNERTUBE_API_KEY"]
                .as_str()
                .and_then(identifier)
                .map(str::to_owned);
        }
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
        .is_none_or(|id| number(id) == Some(1) || number(id) == Some(56))
        && [
            data.get("INNERTUBE_CLIENT_NAME"),
            data.pointer("/INNERTUBE_CONTEXT/client/clientName"),
        ]
        .into_iter()
        .flatten()
        .all(|name| name == "WEB" || name == "WEB_EMBEDDED_PLAYER")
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

pub(crate) fn parse(page: &str) -> Option<State> {
    if page.len() > crate::MAX_PAGE {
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
    fn parses_config_and_embedded_flags() {
        let html = r#"<script>
            ytcfg.set({"LOGGED_IN":true,"INNERTUBE_CLIENT_VERSION":"2.20261229.00.00","INNERTUBE_API_KEY":"key123","STS":20123,"PLAYER_JS_URL":"/s/player/e03ac44d/player_es6_tcl.vflset/en_US/base.js","WEB_PLAYER_CONTEXT_CONFIGS":{"WEB_PLAYER_CONTEXT_CONFIG_ID_EMBEDDED_PLAYER":{"encryptedHostFlags":"ENCFLAG123"}}});
        </script>"#;
        let state = parse(html).unwrap();
        assert_eq!(state.login, Some(true));
        assert_eq!(state.config.api_key.as_deref(), Some("key123"));
        assert_eq!(state.config.sts, Some(20123));
        assert_eq!(
            state.config.encrypted_host_flags.as_deref(),
            Some("ENCFLAG123")
        );
    }
}
