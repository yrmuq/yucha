// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Port of YoutubeBaseInfoExtractor.generate_api_headers, _extract_context,
//! _get_sid_authorization_header and YoutubeIE._generate_player_context.
use crate::{ClientError, login::State};
use reqwest::{
    Client, Request,
    header::{AUTHORIZATION, HeaderMap, HeaderValue, ORIGIN, USER_AGENT},
};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::time::{SystemTime, UNIX_EPOCH};

const ORIGIN_URL: &str = "https://www.youtube.com";
pub(super) const PLAYER: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Profile {
    Samsung,
    Vision,
    Tv,
    Web,
}

fn cookie<'a>(raw: &'a str, key: &str) -> Option<&'a str> {
    raw.split(';')
        .filter_map(|s| s.trim().split_once('='))
        .find_map(|(name, value)| (name == key && !value.is_empty()).then_some(value))
}

// YoutubeBaseInfoExtractor._has_auth_cookies also checks for logout after cookie rotation.
fn has_auth_cookies(value: &HeaderValue) -> bool {
    let Ok(raw) = value.to_str() else {
        return false;
    };
    cookie(raw, "LOGIN_INFO").is_some()
        && ["SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"]
            .iter()
            .any(|key| cookie(raw, key).is_some())
}

pub(super) fn requested_clients(session: Option<&HeaderValue>) -> &'static [Profile] {
    match session {
        None => &[Profile::Samsung, Profile::Vision],
        Some(cookies) if has_auth_cookies(cookies) => &[Profile::Tv, Profile::Web],
        Some(_) => &[Profile::Web],
    }
}

impl Profile {
    // INNERTUBE_CLIENTS from yt-dlp 2026.12.12. Account data stays on cookie-capable clients.
    fn context(self, state: &State) -> (u8, Value) {
        let (code, name, version, mut context) = match self {
            Self::Samsung => (
                7,
                "TVHTML5",
                "5.20260707",
                json!({"client":{
                    "deviceMake":"Samsung","deviceModel":"UKS9800",
                    "osName":"Tizen","osVersion":"2.4.0",
                    "userAgent":"Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebKit/538.1 (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1"
                }}),
            ),
            Self::Vision => (
                101,
                "VISIONOS",
                "1.02",
                json!({"client":{
                    "deviceMake":"Apple","deviceModel":"RealityDevice17,1",
                    "osName":"visionOS","osVersion":"26.5.23O471",
                    "userAgent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"
                }}),
            ),
            Self::Tv => (
                7,
                "TVHTML5",
                "5.20260707",
                json!({"client":{
                    "userAgent":"Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version"
                }}),
            ),
            Self::Web => (
                1,
                "WEB",
                state.version.as_deref().unwrap_or("2.20260708.00.00"),
                state
                    .config
                    .context
                    .clone()
                    .unwrap_or_else(|| json!({"client":{}})),
            ),
        };
        let client = &mut context["client"];
        client["clientName"] = name.into();
        client["clientVersion"] = version.into();
        client["hl"] = "en".into();
        client["timeZone"] = "UTC".into();
        client["utcOffsetMinutes"] = 0.into();
        if let Some(visitor) = &state.config.visitor {
            client["visitorData"] = visitor.clone().into();
        }
        (code, context)
    }

    pub(super) fn request(
        self,
        http: &Client,
        id: &str,
        state: &State,
        session: Option<&HeaderValue>,
    ) -> Result<Request, ClientError> {
        if session.is_some() && (state.login != Some(true) || !matches!(self, Self::Web | Self::Tv))
        {
            return Err(ClientError::InvalidSession);
        }
        let (code, context) = self.context(state);
        let client = &context["client"];
        let mut builder = http
            .post(PLAYER)
            .header(ORIGIN, ORIGIN_URL)
            .header("X-YouTube-Client-Name", code.to_string())
            .header(
                "X-YouTube-Client-Version",
                client["clientVersion"].as_str().unwrap(),
            )
            .header(
                USER_AGENT,
                client["userAgent"].as_str().unwrap_or(crate::USER_AGENT),
            );
        if self == Self::Web
            && let Some(key) = &state.config.api_key
        {
            builder = builder.query(&[("key", key)]);
        }
        let mut playback = json!({"html5Preference":"HTML5_PREF_WANTS"});
        if self != Self::Vision
            && let Some(sts) = state.config.sts
        {
            playback["signatureTimestamp"] = sts.into();
        }
        let mut request = builder
            .json(&json!({
                "videoId":id, "context":context,
                "playbackContext":{"contentPlaybackContext":playback}
            }))
            .build()?;
        let headers = request.headers_mut();
        if let Some(visitor) = &state.config.visitor {
            headers.insert("X-Goog-Visitor-Id", private_header(visitor)?);
        }
        if let Some(cookies) = session {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| ClientError::InvalidSession)?;
            // Match round(time.time()) at the boundary between two seconds.
            let now = time.as_secs()
                + u64::from(
                    time.subsec_nanos() > 500_000_000
                        || (time.subsec_nanos() == 500_000_000 && time.as_secs() % 2 == 1),
                );
            account_headers(headers, state, cookies, now)?;
        }
        Ok(request)
    }
}

fn private_header(text: &str) -> Result<HeaderValue, ClientError> {
    let mut value = HeaderValue::from_str(text).map_err(|_| ClientError::InvalidSession)?;
    value.set_sensitive(true);
    Ok(value)
}

fn account_headers(
    headers: &mut HeaderMap,
    state: &State,
    cookies: &HeaderValue,
    now: u64,
) -> Result<(), ClientError> {
    let config = &state.config;
    headers.insert(
        "X-YouTube-Bootstrap-Logged-In",
        HeaderValue::from_static("true"),
    );
    if let Some(channel) = &config.delegated {
        headers.insert("X-Goog-PageId", private_header(channel)?);
    }
    if config.index.is_some() || config.delegated.is_some() {
        headers.insert(
            "X-Goog-AuthUser",
            private_header(&config.index.unwrap_or(0).to_string())?,
        );
    }
    let raw = cookies.to_str().map_err(|_| ClientError::InvalidSession)?;
    let cookie = |key: &str| cookie(raw, key);
    let third = cookie("__Secure-3PAPISID");
    let values = [
        ("SAPISIDHASH", cookie("SAPISID").or(third)),
        ("SAPISID1PHASH", cookie("__Secure-1PAPISID")),
        ("SAPISID3PHASH", third),
    ];
    let mut auth = Vec::new();
    for (scheme, sid) in values {
        let Some(sid) = sid else { continue };
        // YouTube defines the digest and field order for a signed-in API request.
        let mut digest = Sha1::new();
        if let Some(user) = &config.user {
            digest.update(user);
            digest.update(b" ");
        }
        digest.update(now.to_string());
        digest.update(b" ");
        digest.update(sid);
        digest.update(b" ");
        digest.update(ORIGIN_URL);
        let suffix = if config.user.is_some() { "_u" } else { "" };
        auth.push(format!("{scheme} {now}_{:x}{suffix}", digest.finalize()));
    }
    if !auth.is_empty() {
        headers.insert(AUTHORIZATION, private_header(&auth.join(" "))?);
        headers.insert("X-Origin", HeaderValue::from_static(ORIGIN_URL));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_headers_match_the_upstream_fixture_and_redact_private_values() {
        let mut state = State::default();
        state.config.user = Some("channel_user".into());
        state.config.delegated = Some("channel_id".into());
        let mut h = HeaderMap::new();
        let cookies = HeaderValue::from_static(
            "__Secure-3PAPISID=third; SAPISID=example; __Secure-1PAPISID=first",
        );
        account_headers(&mut h, &state, &cookies, 1700000000).unwrap();
        assert_eq!(
            h[AUTHORIZATION],
            concat!(
                "SAPISIDHASH 1700000000_aa10dcaa17fe5601025dfe60a51febe6920c9ee4_u ",
                "SAPISID1PHASH 1700000000_fef67efdc317e8f431d5792fce73fa6a2278fcb5_u ",
                "SAPISID3PHASH 1700000000_214a2dc284f2e9e451f3f2379338030f263bc1c1_u"
            )
        );
        assert_eq!(h["X-Goog-AuthUser"], "0");
        assert_eq!(h["X-Origin"], ORIGIN_URL);
        for name in ["authorization", "x-goog-pageid", "x-goog-authuser"] {
            assert!(h[name].is_sensitive());
        }
    }

    #[test]
    fn stale_session_id_alone_cannot_select_an_account_profile() {
        for value in [
            "SAPISID=old",
            "__Secure-3PAPISID=old",
            "LOGIN_INFO=one",
            "LOGIN_INFO=; SAPISID=old",
        ] {
            let session = HeaderValue::from_str(value).unwrap();
            assert!(requested_clients(Some(&session)) == [Profile::Web]);
        }
        let session = HeaderValue::from_static("LOGIN_INFO=one; __Secure-1PAPISID=new");
        assert!(requested_clients(Some(&session)) == [Profile::Tv, Profile::Web]);
    }

    #[test]
    fn fallback_cookie_and_no_user_id_match_yt_dlp() {
        let mut h = HeaderMap::new();
        let cookies = HeaderValue::from_static("PREF=abc; __Secure-3PAPISID=third");
        account_headers(&mut h, &State::default(), &cookies, 1700000000).unwrap();
        assert_eq!(
            h[AUTHORIZATION],
            concat!(
                "SAPISIDHASH 1700000000_087409a51eb3ce9f7cb1463013c16bb280321850 ",
                "SAPISID3PHASH 1700000000_087409a51eb3ce9f7cb1463013c16bb280321850"
            )
        );
        assert!(!h.contains_key("X-Goog-AuthUser"));
    }

    #[test]
    fn cookie_incompatible_clients_never_send_a_session() {
        let state = State {
            login: Some(true),
            ..Default::default()
        };
        let http = Client::builder().no_proxy().build().unwrap();
        let session = HeaderValue::from_static("SAPISID=example");
        for profile in [Profile::Samsung, Profile::Vision] {
            assert_eq!(
                profile
                    .request(&http, "abcdefghijk", &state, Some(&session))
                    .err(),
                Some(ClientError::InvalidSession)
            );
        }
    }
}
