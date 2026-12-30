// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! yt-dlp 2026.12.12 InnerTube client profiles, auth headers, and `/youtubei/v1/player` builder.

use crate::{ClientError, login::State};
use reqwest::{
    Client, Request,
    header::{AUTHORIZATION, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::time::{SystemTime, UNIX_EPOCH};

const ORIGIN_URL: &str = "https://www.youtube.com";
const PLAYER: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientProfile {
    TvSamsung,
    Visionos,
    Tv,
    TvDowngraded,
    TvSimply,
    Web,
    WebSafari,
    WebEmbedded,
    WebCreator,
    Mweb,
    Android,
    AndroidVr,
    Ios,
    IosProducer,
}

impl ClientProfile {
    pub fn supports_cookies(self) -> bool {
        matches!(
            self,
            Self::Web
                | Self::WebSafari
                | Self::WebEmbedded
                | Self::WebCreator
                | Self::Mweb
                | Self::Tv
                | Self::TvDowngraded
                | Self::TvSamsung
        )
    }

    pub fn requires_js_player(self) -> bool {
        !matches!(
            self,
            Self::Android | Self::AndroidVr | Self::Ios | Self::IosProducer | Self::Visionos
        )
    }

    pub fn force_sts_suffix(self) -> Option<&'static str> {
        match self {
            Self::Tv | Self::TvDowngraded | Self::TvSimply => Some("001"),
            _ => None,
        }
    }

    pub fn prefers_tv_v5_player(self) -> bool {
        self == Self::TvSamsung
    }

    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::TvSamsung => "tv_samsung",
            Self::Visionos => "visionos",
            Self::Tv => "tv",
            Self::TvDowngraded => "tv_downgraded",
            Self::TvSimply => "tv_simply",
            Self::Web => "web",
            Self::WebSafari => "web_safari",
            Self::WebEmbedded => "web_embedded",
            Self::WebCreator => "web_creator",
            Self::Mweb => "mweb",
            Self::Android => "android",
            Self::AndroidVr => "android_vr",
            Self::Ios => "ios",
            Self::IosProducer => "ios_producer",
        }
    }

    /// True when YouTube rejects this client's direct HTTPS adaptive formats with HTTP 403
    /// unless a GVS PO token (`&pot=...`) is attached (itag 18 and Premium are exempt).
    pub fn requires_gvs_po_token_https(self) -> bool {
        matches!(
            self,
            Self::Web
                | Self::WebSafari
                | Self::WebEmbedded
                | Self::WebCreator
                | Self::Mweb
                | Self::Android
                | Self::AndroidVr
                | Self::Ios
                | Self::TvSimply
        )
    }

    /// True when YouTube rejects this client's HLS manifests without a GVS PO token.
    pub fn requires_gvs_po_token_hls(self) -> bool {
        matches!(self, Self::Ios)
    }

    /// True when a YouTube Premium session exempts this client from GVS PO token requirements.
    pub fn premium_exempt_gvs_po_token(self) -> bool {
        matches!(
            self,
            Self::Web | Self::WebSafari | Self::WebEmbedded | Self::WebCreator | Self::Mweb
        )
    }

    pub fn media_user_agent(self) -> &'static str {
        match self {
            Self::Visionos => {
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"
            }
            Self::Android => "com.google.android.youtube/21.26.364 (Linux; U; Android 11) gzip",
            Self::AndroidVr => {
                "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
            }
            Self::Ios => {
                "com.google.ios.youtube/21.26.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
            }
            Self::IosProducer => {
                "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
            }
            // Match yt-dlp std_headers for browser/TV googlevideo fetches rather than
            // forwarding InnerTube-only downgrade strings like `Cobalt/Version`.
            Self::TvSamsung
            | Self::Tv
            | Self::TvDowngraded
            | Self::TvSimply
            | Self::Web
            | Self::WebSafari
            | Self::WebEmbedded
            | Self::WebCreator
            | Self::Mweb => crate::BROWSER_USER_AGENT,
        }
    }

    fn context(self, state: &State, video_id: Option<&str>) -> (u8, Value) {
        let (code, name, version, mut context) = match self {
            Self::TvSamsung => (
                7,
                "TVHTML5",
                "5.20260707",
                json!({"client":{
                    "deviceMake":"Samsung","deviceModel":"UKS9800",
                    "osName":"Tizen","osVersion":"2.4.0",
                    "userAgent":"Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebKit/538.1 (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1"
                }}),
            ),
            Self::Visionos => (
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
                "7.20260707.07.00",
                json!({"client":{
                    "userAgent":"Mozilla/5.0 (ChromiumStylePlatform) Cobalt/25.lts.30.1034943-gold (unlike Gecko), Unknown_TV_Unknown_0/Unknown (Unknown, Unknown)"
                }}),
            ),
            Self::TvDowngraded => (
                7,
                "TVHTML5",
                "5.20260707",
                json!({"client":{
                    "userAgent":"Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version"
                }}),
            ),
            Self::TvSimply => (75, "TVHTML5_SIMPLY", "1.0", json!({"client":{}})),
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
            Self::WebSafari => (
                1,
                "WEB",
                state.version.as_deref().unwrap_or("2.20260708.00.00"),
                json!({"client":{
                    "userAgent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.5 Safari/605.1.15,gzip(gfe)"
                }}),
            ),
            Self::WebEmbedded => (
                56,
                "WEB_EMBEDDED_PLAYER",
                state.version.as_deref().unwrap_or("2.20260708.00.00"),
                json!({"client":{
                    "userAgent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.5 Safari/605.1.15,gzip(gfe)"
                }}),
            ),
            Self::WebCreator => (62, "WEB_CREATOR", "2.20260708.06.00", json!({"client":{}})),
            Self::Mweb => (
                2,
                "MWEB",
                "2.20260708.00.00",
                json!({"client":{
                    "userAgent":"Mozilla/5.0 (iPad; CPU OS 16_7_10 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.6 Mobile/15E148 Safari/604.1,gzip(gfe)"
                }}),
            ),
            Self::Android => (
                3,
                "ANDROID",
                "21.26.364",
                json!({"client":{
                    "androidSdkVersion":30,
                    "osName":"Android","osVersion":"11",
                    "userAgent":"com.google.android.youtube/21.26.364 (Linux; U; Android 11) gzip"
                }}),
            ),
            Self::AndroidVr => (
                28,
                "ANDROID_VR",
                "1.65.10",
                json!({"client":{
                    "deviceMake":"Oculus","deviceModel":"Quest 3",
                    "androidSdkVersion":32,
                    "osName":"Android","osVersion":"12L",
                    "userAgent":"com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
                }}),
            ),
            Self::Ios => (
                5,
                "IOS",
                "21.26.4",
                json!({"client":{
                    "deviceMake":"Apple","deviceModel":"iPhone16,2",
                    "osName":"iPhone","osVersion":"18.3.2.22D82",
                    "userAgent":"com.google.ios.youtube/21.26.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
                }}),
            ),
            Self::IosProducer => (
                92,
                "IOS_PRODUCER",
                "0.147.945",
                json!({"client":{
                    "deviceMake":"Apple","deviceModel":"iPhone16,2",
                    "osName":"iPhone","osVersion":"18.3.2.22D82",
                    "userAgent":"com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
                }}),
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
        if self == Self::WebEmbedded && video_id.is_some() {
            context["thirdParty"] = json!({"embedUrl": "https://www.reddit.com/"});
        }
        (code, context)
    }

    pub(crate) fn player_request(
        self,
        http: &Client,
        id: &str,
        state: &State,
        sts: Option<u32>,
        session: Option<&HeaderValue>,
        player_po_token: Option<&str>,
    ) -> Result<Request, ClientError> {
        let send_session = session.filter(|_| self.supports_cookies() && state.login == Some(true));
        if session.is_some() && !self.supports_cookies() {
            return Err(ClientError::InvalidSession);
        }
        let (code, context) = self.context(state, Some(id));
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
                client["userAgent"].as_str().unwrap_or(crate::AGENT),
            );
        if self == Self::WebEmbedded {
            builder = builder.header(REFERER, format!("https://www.youtube.com/embed/{id}"));
        }
        if matches!(
            self,
            Self::Web | Self::WebSafari | Self::WebEmbedded | Self::WebCreator | Self::Mweb
        ) && let Some(key) = &state.config.api_key
        {
            builder = builder.query(&[("key", key)]);
        }
        let mut playback = json!({"html5Preference":"HTML5_PREF_WANTS"});
        let fallback_sts = state.config.sts.filter(|n| {
            if let Some(suffix) = self.force_sts_suffix() {
                n.to_string().ends_with(suffix)
            } else if self.prefers_tv_v5_player() {
                *n < 1_000_000
            } else {
                true
            }
        });
        if self.requires_js_player()
            && let Some(sts) = sts.or(fallback_sts)
        {
            playback["signatureTimestamp"] = sts.into();
        }
        if self == Self::WebEmbedded
            && let Some(flags) = &state.config.encrypted_host_flags
        {
            playback["encryptedHostFlags"] = flags.clone().into();
        }
        let mut payload = json!({
            "videoId": id,
            "context": context,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "playbackContext": {"contentPlaybackContext": playback},
        });
        if let Some(pot) = player_po_token.filter(|s| !s.is_empty()) {
            payload["serviceIntegrityDimensions"] = json!({"poToken": pot});
        }
        let mut request = builder.json(&payload).build()?;
        let headers = request.headers_mut();
        if let Some(visitor) = &state.config.visitor {
            headers.insert("X-Goog-Visitor-Id", private_header(visitor)?);
        }
        if let Some(cookies) = send_session {
            apply_account_headers(headers, state, cookies)?;
        }
        Ok(request)
    }
}

fn cookie<'a>(raw: &'a str, key: &str) -> Option<&'a str> {
    raw.split(';')
        .filter_map(|s| s.trim().split_once('='))
        .find_map(|(name, value)| (name == key && !value.is_empty()).then_some(value))
}

pub(crate) fn has_auth_cookies(value: &HeaderValue) -> bool {
    let Ok(raw) = value.to_str() else {
        return false;
    };
    cookie(raw, "LOGIN_INFO").is_some()
        && ["SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"]
            .iter()
            .any(|key| cookie(raw, key).is_some())
}

/// Default yt-dlp 2026.12.12 client lists for guest vs authenticated extraction.
pub(crate) fn default_clients(session: Option<&HeaderValue>) -> Vec<ClientProfile> {
    match session {
        None => vec![ClientProfile::TvSamsung, ClientProfile::Visionos],
        Some(cookies) if has_auth_cookies(cookies) => {
            vec![ClientProfile::TvDowngraded, ClientProfile::Web]
        }
        Some(_) => vec![ClientProfile::Web],
    }
}

/// Alternate InnerTube clients tried when the default clients' media URLs return HTTP 403.
pub(crate) fn fallback_clients(session: Option<&HeaderValue>) -> Vec<ClientProfile> {
    match session {
        None => vec![
            ClientProfile::Tv,
            ClientProfile::WebSafari,
            ClientProfile::WebEmbedded,
        ],
        Some(cookies) if has_auth_cookies(cookies) => vec![
            ClientProfile::TvSamsung,
            ClientProfile::Tv,
            ClientProfile::WebSafari,
        ],
        Some(_) => vec![ClientProfile::WebSafari, ClientProfile::WebEmbedded],
    }
}

fn private_header(text: &str) -> Result<HeaderValue, ClientError> {
    let mut value = HeaderValue::from_str(text).map_err(|_| ClientError::InvalidSession)?;
    value.set_sensitive(true);
    Ok(value)
}

fn apply_account_headers(
    headers: &mut HeaderMap,
    state: &State,
    cookies: &HeaderValue,
) -> Result<(), ClientError> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ClientError::InvalidSession)?;
    let now = time.as_secs()
        + u64::from(
            time.subsec_nanos() > 500_000_000
                || (time.subsec_nanos() == 500_000_000 && time.as_secs() % 2 == 1),
        );
    account_headers(headers, state, cookies, now)
}

pub(crate) fn account_headers(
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
    let get = |key: &str| cookie(raw, key);
    let third = get("__Secure-3PAPISID");
    let values = [
        ("SAPISIDHASH", get("SAPISID").or(third)),
        ("SAPISID1PHASH", get("__Secure-1PAPISID")),
        ("SAPISID3PHASH", third),
    ];
    let mut auth = Vec::new();
    for (scheme, sid) in values {
        let Some(sid) = sid else { continue };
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
    fn account_headers_match_yt_dlp_fixture() {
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
    }

    #[test]
    fn embedded_and_po_token_payload_fields() {
        let http = Client::builder().no_proxy().build().unwrap();
        let mut state = State::default();
        state.config.encrypted_host_flags = Some("FLAG".into());
        let req = ClientProfile::WebEmbedded
            .player_request(&http, "abcdefghijk", &state, Some(20001), None, Some("POT"))
            .unwrap();
        let body: Value = serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["contentCheckOk"], true);
        assert_eq!(body["racyCheckOk"], true);
        assert_eq!(body["serviceIntegrityDimensions"]["poToken"], "POT");
        assert_eq!(
            body["context"]["thirdParty"]["embedUrl"],
            "https://www.reddit.com/"
        );
        assert_eq!(
            body["playbackContext"]["contentPlaybackContext"]["encryptedHostFlags"],
            "FLAG"
        );
        assert_eq!(
            body["playbackContext"]["contentPlaybackContext"]["signatureTimestamp"],
            20001
        );
    }

    #[test]
    fn rejects_cookies_on_cookie_incompatible_clients() {
        let http = Client::builder().no_proxy().build().unwrap();
        let state = State {
            login: Some(true),
            ..Default::default()
        };
        let session = HeaderValue::from_static("LOGIN_INFO=a; SAPISID=b");
        for p in [
            ClientProfile::Visionos,
            ClientProfile::Android,
            ClientProfile::AndroidVr,
            ClientProfile::Ios,
            ClientProfile::IosProducer,
        ] {
            assert_eq!(
                p.player_request(&http, "abcdefghijk", &state, None, Some(&session), None)
                    .err(),
                Some(ClientError::InvalidSession)
            );
        }
    }
}
