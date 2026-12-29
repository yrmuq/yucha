// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Native YouTube player requests. A session is bound to the YouTube origin,
//! independent of the client that fetches the resulting media.

#[cfg(test)]
use crate::innertube::PLAYER;
use crate::{
    Error, MAX_PAGE, VideoInfo,
    innertube::{self, Profile},
    login, player_version, responses,
};
use reqwest::{
    Client, ClientBuilder, Request, StatusCode,
    header::{COOKIE, HeaderValue, USER_AGENT},
    redirect::Policy,
};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::time::Duration;

const HOME: &str = "https://www.youtube.com/";

pub const AGENT: &str = concat!("yucha/", env!("CARGO_PKG_VERSION"));
const MAX_MANIFEST: usize = 2 * 1024 * 1024;
const MAX_PLAYER: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientError {
    Network,
    Timeout,
    LoginRequired,
    InvalidSession,
    Blocked,
    TryLater,
    Unavailable,
    Parse(Error),
}

impl From<reqwest::Error> for ClientError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Network
        }
    }
}

fn status(code: StatusCode, signed: bool) -> Result<(), ClientError> {
    use ClientError::*;
    match code {
        StatusCode::OK => Ok(()),
        StatusCode::UNAUTHORIZED if signed => Err(InvalidSession),
        StatusCode::UNAUTHORIZED => Err(LoginRequired),
        StatusCode::FORBIDDEN | StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS => Err(Blocked),
        StatusCode::TOO_MANY_REQUESTS => Err(TryLater),
        StatusCode::REQUEST_TIMEOUT => Err(Timeout),
        s if s.is_server_error() => Err(Network),
        s if s.is_redirection() && signed => Err(InvalidSession),
        _ => Err(Unavailable),
    }
}

fn page_url(id: &str) -> Result<String, ClientError> {
    if id.len() != 11
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(ClientError::Parse(Error::WrongVideo));
    }
    Ok(format!("{HOME}watch?v={id}"))
}

fn session_header(cookies: String) -> Result<HeaderValue, ClientError> {
    let valid = |pair: &str| {
        let Some((name, value)) = pair.trim_start_matches(' ').split_once('=') else {
            return false;
        };
        !name.is_empty()
            && name
                .bytes()
                .chain(value.bytes())
                .all(|b| b.is_ascii_graphic() && b != b';')
    };
    if cookies.len() > 32768 || !cookies.split(';').all(valid) {
        return Err(ClientError::InvalidSession);
    }
    let mut header = HeaderValue::try_from(cookies).map_err(|_| ClientError::InvalidSession)?;
    header.set_sensitive(true);
    Ok(header)
}

#[derive(Clone)]
pub struct YoutubeClient {
    http: Client,
    session: Option<HeaderValue>,
    versions: player_version::Versions,
    #[cfg(test)]
    responses: Option<std::sync::Arc<std::sync::Mutex<tests::Script>>>,
}

struct Watch {
    state: login::State,
    player: Option<Value>,
    data: Option<Value>,
}

impl Watch {
    fn parse(page: &str, id: &str, signed: bool, with_metadata: bool) -> Result<Self, ClientError> {
        let mut state = login::parse(page).unwrap_or_default();
        let result = responses::watch(page, id);
        if signed {
            let confirmed = result.as_ref().ok().and_then(login::response_state);
            if state.login == Some(false)
                || confirmed == Some(false)
                || state.login.or(confirmed) != Some(true)
            {
                return Err(ClientError::InvalidSession);
            }
            state.login = Some(true);
        }
        let player = match result {
            Ok(response) => {
                if !state.config.supplement(&response) && signed {
                    return Err(ClientError::InvalidSession);
                }
                Some(response)
            }
            Err(Error::InvalidData) => None,
            Err(error) => return Err(ClientError::Parse(error)),
        };
        let missing = |key: &str| {
            player
                .as_ref()
                .and_then(|p| p.pointer(key))
                .is_none_or(|v| v.is_null() || v == "")
        };
        let data = if with_metadata
            || page.contains("chapteredPlayerBarRenderer")
            || page.contains("macroMarkersListRenderer")
            || missing("/videoDetails/title")
            || (page.contains("expandableVideoDescriptionBodyRenderer")
                && missing("/videoDetails/shortDescription")
                && missing("/microformat/playerMicroformatRenderer/description"))
        {
            crate::initial_data(page).ok()
        } else {
            None
        };
        Ok(Self {
            state,
            player,
            data,
        })
    }

    fn add(&mut self, profile: Profile, mut response: Value) {
        if let Some(initial) = self.player.as_mut() {
            // Keep the watch metadata, but rank the requested TV formats before WEB duplicates.
            if profile == Profile::Tv {
                std::mem::swap(
                    &mut initial["streamingData"],
                    &mut response["streamingData"],
                );
            }
            responses::supplement(initial, response);
        } else {
            self.player = Some(response);
        }
    }

    fn has_formats(&self, id: &str) -> bool {
        self.player.as_ref().is_some_and(|p| {
            crate::Streams::parse(p, id).is_ok()
                || p["streamingData"]["dashManifestUrl"]
                    .as_str()
                    .and_then(|raw| crate::segments::manifest_url(raw, true))
                    .is_some_and(|url| crate::expiry::Clock::new().fresh(&url))
                    && crate::expiry::lifetime(&p["streamingData"]) != Some(0)
        })
    }

    fn source(self, id: &str) -> Result<Source, ClientError> {
        let player = self.player.ok_or(ClientError::Parse(Error::InvalidData))?;
        Source::parse(player, id, self.data)
    }
}

enum Source {
    Ready(Box<VideoInfo>),
    Manifest {
        url: url::Url,
        player: Value,
        data: Option<Value>,
        fallback: Option<Box<VideoInfo>>,
    },
}

impl Source {
    fn parse(player: Value, id: &str, data: Option<Value>) -> Result<Self, ClientError> {
        let result = VideoInfo::from_player(&player, id, data.as_ref());
        let needs_manifest = match &result {
            Ok(info) => !info.streams.has_direct(),
            Err(Error::NoDirectStreams) => true,
            _ => false,
        };
        if needs_manifest
            && crate::expiry::lifetime(&player["streamingData"]) != Some(0)
            && let Some(url) = player["streamingData"]["dashManifestUrl"]
                .as_str()
                .and_then(|raw| crate::segments::manifest_url(raw, true))
            && crate::expiry::Clock::new().fresh(&url)
        {
            return Ok(Self::Manifest {
                url,
                player,
                data,
                fallback: result.ok().map(Box::new),
            });
        }
        result
            .map(Box::new)
            .map(Self::Ready)
            .map_err(ClientError::Parse)
    }
}

impl YoutubeClient {
    pub fn guest(builder: ClientBuilder) -> Result<Self, ClientError> {
        let http = builder
            .https_only(true)
            .referer(false)
            .redirect(Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| ClientError::Unavailable)?;
        Ok(Self {
            http,
            session: None,
            versions: player_version::Versions::default(),
            #[cfg(test)]
            responses: None,
        })
    }

    /// Reopen an imported session. Validate it on the requested watch page.
    pub fn saved(builder: ClientBuilder, cookies: String) -> Result<Self, ClientError> {
        let session = session_header(cookies)?;
        let mut client = Self::guest(builder)?;
        client.session = Some(session);
        Ok(client)
    }

    /// An explicit import needs a positive sign-in check before saving the reference.
    pub async fn verify(builder: ClientBuilder, cookies: String) -> Result<Self, ClientError> {
        Self::saved(builder, cookies)?.check_sign_in().await
    }

    async fn check_sign_in(self) -> Result<Self, ClientError> {
        let page = self.fetch(self.http.get(HOME).build()?, MAX_PAGE).await?;
        let verified = tokio::task::spawn_blocking(move || login::signed_in(&page) == Some(true))
            .await
            .map_err(|_| ClientError::Unavailable)?;
        if !verified {
            return Err(ClientError::InvalidSession);
        }
        Ok(self)
    }

    /// Whether this client sends account credentials. Each response still needs verification.
    pub fn signed_in(&self) -> bool {
        self.session.is_some()
    }

    pub fn user_agent(&self) -> &'static str {
        AGENT
    }

    async fn fetch(&self, mut req: Request, max: usize) -> Result<String, ClientError> {
        let url = req.url();
        if url.scheme() != "https"
            || url.host_str() != Some("www.youtube.com")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || !matches!(url.path(), "/" | "/watch" | "/youtubei/v1/player")
        {
            return Err(ClientError::Blocked);
        }
        req.headers_mut()
            .entry(USER_AGENT)
            .or_insert(HeaderValue::from_static(AGENT));
        if let Some(session) = &self.session {
            req.headers_mut().insert(COOKIE, session.clone());
        }
        self.send(req, max, self.signed_in()).await
    }

    async fn send(&self, req: Request, max: usize, signed: bool) -> Result<String, ClientError> {
        #[cfg(test)]
        if let Some(script) = &self.responses {
            return script.lock().unwrap().reply(req, signed, max);
        }
        let mut response = self.http.execute(req).await?;
        status(response.status(), signed)?;
        if response
            .content_length()
            .is_some_and(|size| size > max as u64)
        {
            return Err(ClientError::Parse(Error::InvalidData));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if chunk.len() > max - bytes.len() {
                return Err(ClientError::Parse(Error::InvalidData));
            }
            bytes.extend_from_slice(&chunk);
        }
        String::from_utf8(bytes).map_err(|_| ClientError::Parse(Error::InvalidData))
    }

    async fn resolve(&self, id: &str, source: Source) -> Result<VideoInfo, ClientError> {
        match source {
            Source::Ready(info) => Ok(*info),
            Source::Manifest {
                url,
                mut player,
                data,
                fallback,
            } => {
                // A media origin must never receive the account cookie.
                let mut request = self.http.get(url.clone()).header(USER_AGENT, AGENT);
                if fallback.is_some() {
                    request = request.timeout(Duration::from_secs(2));
                }
                let xml = match self.send(request.build()?, MAX_MANIFEST, false).await {
                    Err(
                        error @ (ClientError::Network
                        | ClientError::Timeout
                        | ClientError::Parse(Error::InvalidData)),
                    ) => {
                        return fallback.map(|info| *info).ok_or(error);
                    }
                    result => result?,
                };
                let id = id.to_owned();
                tokio::task::spawn_blocking(move || {
                    let variants = if crate::dash::expand(&mut player, &xml) {
                        Vec::new()
                    } else {
                        crate::dash_segments::parse(&url, &xml)
                    };
                    let streams = crate::Streams::with_dash(&player, &id, variants)
                        .map_err(ClientError::Parse)?;
                    let details = crate::VideoDetails::parse(&player, data.as_ref())
                        .ok_or(ClientError::Parse(Error::InvalidData))?;
                    Ok(VideoInfo { details, streams })
                })
                .await
                .map_err(|_| ClientError::Unavailable)?
            }
        }
    }

    async fn build_number(&self, state: &mut login::State) -> Result<(), ClientError> {
        let config = &mut state.config;
        if config.sts.is_some() {
            return Ok(());
        }
        let Some(url) = config
            .player_url
            .as_deref()
            .and_then(player_version::script)
        else {
            return Ok(());
        };
        if let Some(version) = self.versions.get(&url) {
            config.sts = Some(version);
            return Ok(());
        }
        let request = self
            .http
            .get(url.clone())
            .header(USER_AGENT, AGENT)
            .timeout(Duration::from_secs(4))
            .build()?;
        let source = match self.send(request, player_version::MAX_SCRIPT, false).await {
            Ok(text) => text,
            Err(
                ClientError::Network
                | ClientError::Timeout
                | ClientError::Unavailable
                | ClientError::Parse(_),
            ) => return Ok(()),
            Err(error) => return Err(error),
        };
        let version = tokio::task::spawn_blocking(move || player_version::timestamp(&source))
            .await
            .map_err(|_| ClientError::Unavailable)?;
        if let Some(version) = version {
            self.versions.insert(url, version);
            config.sts = Some(version);
        }
        Ok(())
    }

    async fn player(
        &self,
        id: &str,
        profile: Profile,
        state: &login::State,
        optional: bool,
    ) -> Result<Value, ClientError> {
        let mut request = profile.request(&self.http, id, state, self.session.as_ref())?;
        if optional {
            *request.timeout_mut() = Some(Duration::from_secs(2));
        }
        let text = self.fetch(request, MAX_PLAYER).await?;
        let signed = self.signed_in();
        let video_id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let raw =
                serde_json::from_str(&text).map_err(|_| ClientError::Parse(Error::InvalidData))?;
            let player = responses::unpack(raw).map_err(ClientError::Parse)?;
            crate::check_video(&player, &video_id).map_err(ClientError::Parse)?;
            if signed {
                match login::response_state(&player) {
                    Some(true) => (),
                    // TV does not use WEB account markers. The signed watch page verified this session.
                    None if profile == Profile::Tv => (),
                    _ => return Err(ClientError::InvalidSession),
                }
            }
            Ok(player)
        })
        .await
        .map_err(|_| ClientError::Unavailable)?
    }

    pub async fn video(&self, id: &str) -> Result<VideoInfo, ClientError> {
        self.load_video(id, true).await
    }

    pub async fn playback(&self, id: &str) -> Result<VideoInfo, ClientError> {
        self.load_video(id, false).await
    }

    async fn load_video(&self, id: &str, with_metadata: bool) -> Result<VideoInfo, ClientError> {
        let url = page_url(id)?;
        let signed = self.signed_in();
        let page = self.fetch(self.http.get(url).build()?, MAX_PAGE).await?;
        let video_id = id.to_owned();
        let mut watch = tokio::task::spawn_blocking(move || {
            Watch::parse(&page, &video_id, signed, with_metadata)
        })
        .await
        .map_err(|_| ClientError::Unavailable)??;
        let clients = innertube::requested_clients(self.session.as_ref());
        // YoutubeIE._extract_player_responses keeps initial metadata for all clients.
        if !clients.contains(&Profile::Web)
            && let Some(initial) = watch.player.as_mut()
        {
            initial["streamingData"] = Value::Null;
        }
        let web_ready = watch.has_formats(id);
        let mut ready = web_ready;
        if !web_ready || clients != [Profile::Web] {
            self.build_number(&mut watch.state).await?;
        }
        for &profile in clients {
            if profile == Profile::Web && web_ready {
                continue;
            }
            let response = match self.player(id, profile, &watch.state, ready).await {
                Ok(response) => response,
                Err(ClientError::Parse(Error::InvalidData)) => continue,
                Err(ClientError::Network | ClientError::Timeout) if ready => continue,
                Err(error) => return Err(error),
            };
            if !watch.state.config.supplement(&response) && signed {
                return Err(ClientError::InvalidSession);
            }
            watch.add(profile, response);
            ready = watch.has_formats(id);
        }
        let video_id = id.to_owned();
        let source = tokio::task::spawn_blocking(move || watch.source(&video_id))
            .await
            .map_err(|_| ClientError::Unavailable)??;
        self.resolve(id, source).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    const ID: &str = "abcdefghijk";
    const LOGIN: &str = r#"<script>ytcfg.set({"LOGGED_IN":true,"INNERTUBE_CLIENT_VERSION":"2.20261229.00.00"});</script>"#;
    const GUEST: &str = r#"<script>ytcfg.set({"LOGGED_IN":false});</script>"#;
    const COOKIE_FIXTURE: &str = "example=demo; local=value=123";
    pub(super) struct Script {
        replies: VecDeque<(StatusCode, String)>,
        requests: Vec<Request>,
    }
    impl Script {
        pub(super) fn reply(
            &mut self,
            req: Request,
            signed: bool,
            max: usize,
        ) -> Result<String, ClientError> {
            self.requests.push(req);
            let (code, text) = self
                .replies
                .pop_front()
                .expect("unexpected additional request");
            status(code, signed)?;
            if text.len() > max {
                return Err(ClientError::Parse(Error::InvalidData));
            }
            Ok(text)
        }
    }

    fn mock(pages: impl IntoIterator<Item = String>) -> (YoutubeClient, Arc<Mutex<Script>>) {
        scripted(
            YoutubeClient::guest(Client::builder().no_proxy()).unwrap(),
            pages,
        )
    }

    fn saved(pages: impl IntoIterator<Item = String>) -> (YoutubeClient, Arc<Mutex<Script>>) {
        scripted(
            YoutubeClient::saved(Client::builder().no_proxy(), COOKIE_FIXTURE.into()).unwrap(),
            pages,
        )
    }

    fn scripted(
        mut client: YoutubeClient,
        pages: impl IntoIterator<Item = String>,
    ) -> (YoutubeClient, Arc<Mutex<Script>>) {
        let script = Arc::new(Mutex::new(Script {
            replies: pages
                .into_iter()
                .map(|text| (StatusCode::OK, text))
                .collect(),
            requests: vec![],
        }));
        client.responses = Some(script.clone());
        (client, script)
    }

    fn sample() -> Value {
        json!({
            "videoDetails":{"videoId":ID,"title":"Title"},
            "playabilityStatus":{"status":"OK"},
            "responseContext":{"mainAppWebResponseContext":{"loggedOut":false}},
            "streamingData":{"formats":[{"mimeType":"video/mp4","height":360,
                "url":"https://cdn.googlevideo.com/videoplayback","itag":18}]}
        })
    }

    fn watch(login: &str, player: Value) -> String {
        format!("{login}<script>var ytInitialPlayerResponse = {player};</script>")
    }

    #[tokio::test]
    async fn signed_extraction_keeps_the_account_on_the_player_api_only() {
        let mut initial = sample();
        initial["streamingData"] = json!({});
        let cfg = json!({
            "LOGGED_IN":true,"INNERTUBE_CLIENT_VERSION":"2.20261229.00.00",
            "INNERTUBE_API_KEY":"publicKey",
            "SESSION_INDEX":"2","DATASYNC_ID":"channel_id||user_id",
            "VISITOR_DATA":"visit%3D","PLAYER_JS_URL":"/s/player/demo/en_US/base.js",
            "INNERTUBE_CONTEXT":{"client":{"clientName":"WEB","gl":"FR","platform":"DESKTOP"}}
        });
        let page = watch(&format!("<script>ytcfg.set({cfg});</script>"), initial);
        let mut first = sample();
        first["streamingData"] = json!({"adaptiveFormats":[{"url":"https://v.googlevideo.com/videoplayback","itag":137,"height":1080,"mimeType":"video/mp4"}]});
        let mut second = sample();
        second["streamingData"] = json!({"adaptiveFormats":[{"url":"https://a.googlevideo.com/videoplayback","itag":140,"mimeType":"audio/mp4"}]});
        let api = YoutubeClient::saved(
            Client::builder().no_proxy(),
            "LOGIN_INFO=fixture; SAPISID=example; PREF=x".into(),
        )
        .unwrap();
        let (api, script) = scripted(
            api,
            [
                page.clone(),
                "p={signatureTimestamp:20001};".into(),
                first.to_string(),
                second.to_string(),
                page,
                first.to_string(),
                second.to_string(),
            ],
        );
        for _ in 0..2 {
            let video = api.playback(ID).await.unwrap();
            assert!(video.streams.has_direct());
            assert_eq!(video.streams.video[0].height, 1080);
            assert_eq!(video.streams.audio[0].track.itag, 140);
        }
        let script = script.lock().unwrap();
        assert_eq!(script.requests.len(), 7);
        let asset = &script.requests[1];
        assert_eq!(
            asset.url().as_str(),
            "https://www.youtube.com/s/player/demo/en_US/base.js"
        );
        assert!(!asset.headers().contains_key("cookie"));
        for r in &script.requests {
            if r.url().path() != "/youtubei/v1/player" {
                assert!(!r.headers().contains_key("authorization"));
                assert!(!r.headers().contains_key("x-goog-pageid"));
                continue;
            }
            assert_eq!(r.headers()["X-Goog-Visitor-Id"], "visit%3D");
            assert_eq!(r.headers()["X-Goog-AuthUser"], "2");
            assert_eq!(r.headers()["X-Goog-PageId"], "channel_id");
            assert!(r.headers()["authorization"].is_sensitive());
            assert!(r.headers()["cookie"].is_sensitive());
            let body: Value =
                serde_json::from_slice(r.body().unwrap().as_bytes().unwrap()).unwrap();
            assert_eq!(
                body["playbackContext"]["contentPlaybackContext"]["signatureTimestamp"],
                20001
            );
            let context = &body["context"]["client"];
            assert_eq!(context["timeZone"], "UTC");
            assert_eq!(context["utcOffsetMinutes"], 0);
            assert_eq!(context["visitorData"], "visit%3D");
            assert_eq!(
                context["clientVersion"],
                r.headers()["X-YouTube-Client-Version"].to_str().unwrap()
            );
        }
        assert_eq!(script.requests[2].headers()["X-YouTube-Client-Name"], "7");
        let web = &script.requests[3];
        assert_eq!(web.headers()["X-YouTube-Client-Name"], "1");
        assert_eq!(
            web.headers()["X-YouTube-Client-Version"],
            "2.20261229.00.00"
        );
        assert!(
            web.url()
                .query_pairs()
                .any(|(k, v)| k == "key" && v == "publicKey")
        );
        let body: Value = serde_json::from_slice(web.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["context"]["client"]["gl"], "FR");
    }

    #[tokio::test]
    async fn guest_metadata_survives_while_requested_clients_supply_the_formats() {
        let initial = sample();
        let mut first = sample();
        first["videoDetails"]["title"] = json!("TV title");
        first["streamingData"]["formats"][0]["height"] = json!(720);
        first["streamingData"]["formats"][0]["url"] =
            json!("https://first.googlevideo.com/videoplayback");
        let mut second = first.clone();
        second["streamingData"]["formats"][0]["url"] =
            json!("https://second.googlevideo.com/videoplayback");
        let mut high = second["streamingData"]["formats"][0].clone();
        high["height"] = json!(1080);
        high["itag"] = json!(37);
        second["streamingData"]["formats"]
            .as_array_mut()
            .unwrap()
            .push(high);
        let (api, log) = mock([watch(GUEST, initial), first.to_string(), second.to_string()]);
        let info = api.playback(ID).await.unwrap();
        assert_eq!(info.details.title, "Title");
        assert_eq!(
            info.streams
                .video
                .iter()
                .map(|v| v.height)
                .collect::<Vec<_>>(),
            [1080, 720]
        );
        assert_eq!(
            info.streams.video[1].track.url.host_str(),
            Some("first.googlevideo.com")
        );
        let log = log.lock().unwrap();
        assert_eq!(log.requests[1].headers()["X-YouTube-Client-Name"], "7");
        assert_eq!(log.requests[2].headers()["X-YouTube-Client-Name"], "101");
    }

    #[tokio::test]
    async fn verified_tv_session_requires_the_same_account_but_not_a_web_only_marker() {
        for conflict in [true, false] {
            let config =
                r#"<script>ytcfg.set({"LOGGED_IN":true,"DATASYNC_ID":"primary||"});</script>"#;
            let mut tv = sample();
            tv["responseContext"] = if conflict {
                json!({"mainAppWebResponseContext":{"datasyncId":"other||"}})
            } else {
                json!({})
            };
            tv["streamingData"]["formats"][0]["height"] = json!(720);
            let session = YoutubeClient::saved(
                Client::builder().no_proxy(),
                "LOGIN_INFO=one; SAPISID=two".to_owned(),
            )
            .unwrap();
            let (api, requests) = scripted(session, [watch(config, sample()), tv.to_string()]);
            let result = api.playback(ID).await;
            if conflict {
                assert_eq!(result.err(), Some(ClientError::InvalidSession));
            } else {
                let info = result.unwrap();
                assert_eq!(info.streams.video.len(), 2);
                assert_eq!(info.streams.video[0].height, 720);
            }
            assert_eq!(requests.lock().unwrap().requests.len(), 2);
        }
    }

    #[tokio::test]
    async fn guest_uses_the_published_build_number_and_never_adopts_an_account() {
        let cfg = json!({"INNERTUBE_CLIENT_VERSION":"2.20261229.00.00","STS":20001,
            "PLAYER_JS_URL":"/s/player/demo/en_US/base.js","SESSION_INDEX":2,
            "DATASYNC_ID":"private||user","VISITOR_DATA":"visit"});
        let page = format!("<script>ytcfg.set({cfg});</script>");
        let (client, log) = mock([page, sample().to_string(), sample().to_string()]);
        client.playback(ID).await.unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.requests.len(), 3);
        let req = &log.requests[1];
        for key in [
            "cookie",
            "authorization",
            "X-Goog-AuthUser",
            "X-Goog-PageId",
            "X-Origin",
            "X-YouTube-Bootstrap-Logged-In",
        ] {
            assert!(!req.headers().contains_key(key));
        }
        let data: Value = serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(
            data["playbackContext"]["contentPlaybackContext"]["signatureTimestamp"],
            20001
        );
        assert_eq!(data["context"]["client"]["clientName"], "TVHTML5");
        assert_eq!(req.headers()["X-YouTube-Client-Name"], "7");
        assert_eq!(req.headers()["X-Goog-Visitor-Id"], "visit");
    }

    #[tokio::test]
    async fn player_status_stops_extraction_before_another_profile() {
        for value in ["LOGIN_REQUIRED", "UNPLAYABLE", "ERROR"] {
            let (api, log) = mock([
                GUEST.to_string(),
                json!({"playabilityStatus":{"status":value}}).to_string(),
            ]);
            assert!(api.playback(ID).await.is_err());
            assert_eq!(log.lock().unwrap().requests.len(), 2);
        }
        let (api, log) = mock([GUEST.to_string(), sample().to_string()]);
        log.lock().unwrap().replies[1].0 = StatusCode::TOO_MANY_REQUESTS;
        assert_eq!(api.playback(ID).await.err(), Some(ClientError::TryLater));
        assert_eq!(log.lock().unwrap().requests.len(), 2);
    }

    #[tokio::test]
    async fn anonymous_requests_match_the_expected_video_and_never_include_credentials() {
        let (client, script) = mock([GUEST.to_owned(), sample().to_string(), sample().to_string()]);
        for bad in ["../short", "abcdefghij&", "abcdefghijk?v=x", "юabcdefghij"] {
            assert_eq!(
                client.video(bad).await.err(),
                Some(ClientError::Parse(Error::WrongVideo))
            );
        }
        let info = client.playback(ID).await.unwrap();
        assert_eq!(info.details.id, ID);
        assert_eq!(info.details.title, "Title");
        assert_eq!(info.streams.video[0].track.itag, 18);
        let script = script.lock().unwrap();
        assert_eq!(script.requests.len(), 3);
        assert_eq!(script.requests[0].url().as_str(), page_url(ID).unwrap());
        assert!(!script.requests[0].headers().contains_key(COOKIE));
        let r = &script.requests[1];
        assert_eq!(r.url().as_str(), PLAYER);
        assert!(r.headers().get(COOKIE).is_none());
        let body: Value = serde_json::from_slice(r.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["videoId"], ID);
    }

    #[tokio::test]
    async fn direct_manifest_keeps_chapters_and_receives_no_login() {
        let mut player = sample();
        let url = "https://manifest.googlevideo.com/api/manifest/dash/id/sample";
        player["streamingData"] = json!({"dashManifestUrl":url});
        player["videoDetails"]["lengthSeconds"] = json!("60");
        let chapter = json!({"macroMarkersListItemRenderer":{"title":{"simpleText":"Intro"},
            "timeDescription":{"simpleText":"0:00"}}});
        let data = json!({"engagementPanels":[{"engagementPanelSectionListRenderer":{"content":{
            "macroMarkersListRenderer":{"contents":[chapter]}
        }}}]});
        let page = format!(
            "{}<script>var ytInitialData = {data};</script>",
            watch(LOGIN, player)
        );
        let xml = r#"<MPD><Period>
            <AdaptationSet mimeType="video/mp4"><Representation id="137" height="1080" bandwidth="2000000">
            <BaseURL>https://cdn.googlevideo.com/videoplayback?itag=137</BaseURL></Representation></AdaptationSet>
            <AdaptationSet mimeType="audio/mp4"><Representation id="140" bandwidth="130000">
            <BaseURL>https://cdn.googlevideo.com/videoplayback?itag=140</BaseURL></Representation></AdaptationSet>
            </Period></MPD>"#;
        let (client, script) = saved([page, xml.into()]);
        let info = client.playback(ID).await.unwrap();
        assert_eq!(info.details.chapters[0].title, "Intro");
        assert_eq!(info.streams.video[0].height, 1080);
        let requests = &script.lock().unwrap().requests;
        assert_eq!(requests.len(), 2);
        assert!(requests[0].headers().contains_key(COOKIE));
        assert_eq!(requests[1].url().as_str(), url);
        assert!(!requests[1].headers().contains_key(COOKIE));
    }

    #[tokio::test]
    async fn never_fetch_foreign_or_restricted_manifests_or_probe_playable_sources() {
        let mut player = sample();
        player["streamingData"]["dashManifestUrl"] =
            json!("https://manifest.googlevideo.com/api/manifest/dash");
        let (client, _) = mock([
            watch(GUEST, player.clone()),
            player.to_string(),
            player.to_string(),
        ]);
        assert!(client.playback(ID).await.is_ok());
        player["streamingData"]["formats"] = json!([]);
        player["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        let (client, _) = mock([watch(GUEST, player.clone())]);
        assert_eq!(
            client.playback(ID).await.err(),
            Some(ClientError::Parse(Error::SignIn))
        );
        player["playabilityStatus"]["status"] = json!("OK");
        for bad in [
            "https://other.example/api/manifest/dash",
            "https://cdn.googlevideo.com/login",
            "http://cdn.googlevideo.com/api/manifest/dash",
        ] {
            player["streamingData"]["dashManifestUrl"] = json!(bad);
            assert!(matches!(
                Source::parse(player.clone(), ID, None),
                Err(ClientError::Parse(Error::NoDirectStreams))
            ));
        }
    }

    #[tokio::test]
    async fn static_segment_lists_reach_playback_without_sharing_the_session() {
        let mut player = sample();
        player["streamingData"] = json!({"dashManifestUrl":"https://manifest.googlevideo.com/api/manifest/dash/id/movie"});
        let xml = r#"<MPD type="static" mediaPresentationDuration="PT6S"><Period>
          <AdaptationSet mimeType="video/mp4">
          <SegmentTemplate timescale="1" duration="2" initialization="https://cdn.googlevideo.com/videoplayback/video-init.mp4" media="https://cdn.googlevideo.com/videoplayback/video$Number$.m4s"/>
          <Representation id="134" height="360" bandwidth="600000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="ru">
          <SegmentTemplate timescale="1" duration="2" initialization="https://cdn.googlevideo.com/videoplayback/audio-init.mp4" media="https://cdn.googlevideo.com/videoplayback/audio$Number$.m4s"/>
          <Representation id="140" bandwidth="128000"/></AdaptationSet>
          </Period></MPD>"#;
        let (client, script) = saved([watch(LOGIN, player), xml.into()]);
        let info = client.playback(ID).await.unwrap();
        assert!(!info.streams.has_direct());
        assert_eq!(info.streams.dash[0].video.segments.len(), 3);
        assert_eq!(info.streams.dash[0].audio[0].language, "ru");
        assert!(
            !script.lock().unwrap().requests[1]
                .headers()
                .contains_key(COOKIE)
        );
    }

    #[tokio::test]
    async fn optional_dash_failure_keeps_hls_but_respects_rate_limits() {
        let mut player = sample();
        let hls = "https://cdn.googlevideo.com/api/manifest/hls_variant/id/test";
        player["streamingData"] = json!({
            "hlsManifestUrl":hls,
            "dashManifestUrl":"https://cdn.googlevideo.com/api/manifest/dash/id/test"
        });
        for status in [StatusCode::GATEWAY_TIMEOUT, StatusCode::TOO_MANY_REQUESTS] {
            let (client, script) = saved([watch(LOGIN, player.clone())]);
            script
                .lock()
                .unwrap()
                .replies
                .push_back((status, String::new()));
            let result = client.playback(ID).await;
            if status == StatusCode::TOO_MANY_REQUESTS {
                assert_eq!(result.err(), Some(ClientError::TryLater));
            } else {
                assert_eq!(result.unwrap().streams.hls.unwrap().as_str(), hls);
            }
            assert_eq!(script.lock().unwrap().requests.len(), 2);
        }
    }

    #[tokio::test]
    async fn only_an_authorized_player_can_offer_a_segmented_playlist() {
        let url = "https://manifest.googlevideo.com/api/manifest/hls_variant/id/test";
        let mut player = sample();
        player["streamingData"] = json!({"hlsManifestUrl":url});
        let (client, script) = saved([watch(LOGIN, player.clone())]);
        let info = client.playback(ID).await.unwrap();
        assert_eq!(info.streams.hls.unwrap().as_str(), url);
        assert!(info.streams.video.is_empty());
        assert_eq!(script.lock().unwrap().requests.len(), 1);
        for bad in [
            "https://unrelated.test/api/manifest/hls_playlist",
            "http://manifest.googlevideo.com/api/manifest/hls_variant",
        ] {
            let mut other = player.clone();
            other["streamingData"]["hlsManifestUrl"] = json!(bad);
            assert!(matches!(
                Source::parse(other, ID, None),
                Err(ClientError::Parse(Error::NoDirectStreams))
            ));
        }
        for (field, value) in [("isLive", json!(true)), ("videoId", json!("zzzzzzzzzzz"))] {
            let mut other = player.clone();
            other["videoDetails"][field] = value;
            assert!(Source::parse(other, ID, None).is_err());
        }
        player["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        assert!(matches!(
            Source::parse(player, ID, None),
            Err(ClientError::Parse(Error::SignIn))
        ));
    }

    #[tokio::test]
    async fn compatibility_fallback_is_limited_to_unreadable_data() {
        let (client, script) = mock([GUEST.to_string(), "{}".to_string(), sample().to_string()]);
        assert!(client.video(ID).await.is_ok());
        let script = script.lock().unwrap();
        assert_eq!(script.requests.len(), 3);
        assert_eq!(script.requests[0].url().as_str(), page_url(ID).unwrap());
        for (r, code) in script.requests[1..].iter().zip(["7", "101"]) {
            assert_eq!(r.url().as_str(), PLAYER);
            assert_eq!(r.headers()["X-YouTube-Client-Name"], code);
            assert!(r.headers().get(COOKIE).is_none());
        }
    }

    #[tokio::test]
    async fn restricted_videos_do_not_trigger_further_requests() {
        for value in ["LOGIN_REQUIRED", "UNPLAYABLE", "ERROR"] {
            let (client, _) = mock([watch(GUEST, json!({"playabilityStatus":{"status":value}}))]);
            assert!(client.video(ID).await.is_err());
        }
        assert_eq!(
            status(StatusCode::FORBIDDEN, false),
            Err(ClientError::Blocked)
        );
        assert_eq!(
            status(StatusCode::TOO_MANY_REQUESTS, true),
            Err(ClientError::TryLater)
        );
        assert_eq!(
            status(StatusCode::FOUND, true),
            Err(ClientError::InvalidSession)
        );
    }

    #[tokio::test]
    async fn verify_and_play_are_isolated_from_the_anonymous_pool() {
        let (client, script) = saved([
            LOGIN.into(),
            watch(LOGIN, sample()),
            watch(GUEST, sample()),
            sample().to_string(),
            sample().to_string(),
        ]);
        let mut guest = YoutubeClient::guest(Client::builder().no_proxy()).unwrap();
        guest.responses = Some(script.clone());
        let client = client.check_sign_in().await.unwrap();
        assert!(client.signed_in());
        assert!(client.video(ID).await.is_ok());
        let external = client
            .http
            .get("https://cdn.googlevideo.com/videoplayback")
            .build()
            .unwrap();
        assert_eq!(
            client.fetch(external, 128).await.err(),
            Some(ClientError::Blocked)
        );
        assert!(guest.video(ID).await.is_ok());
        let script = script.lock().unwrap();
        assert_eq!(script.requests.len(), 5);
        assert_eq!(script.requests[0].url().as_str(), HOME);
        assert_eq!(script.requests[1].url().as_str(), page_url(ID).unwrap());
        for r in &script.requests[..2] {
            let value = &r.headers()[COOKIE];
            assert!(value.is_sensitive() && value == COOKIE_FIXTURE);
        }
        assert!(script.requests[2].headers().get(COOKIE).is_none());
    }

    #[tokio::test]
    async fn saved_session_confirms_login_and_opens_tracks_in_one_watch_request() {
        let (client, script) = saved([watch(LOGIN, sample())]);
        let info = client.playback(ID).await.unwrap();
        assert_eq!(info.details.id, ID);
        assert_eq!(info.details.title, "Title");
        assert_eq!(info.streams.video[0].track.itag, 18);
        let script = script.lock().unwrap();
        assert_eq!(script.requests.len(), 1);
        let request = &script.requests[0];
        assert_eq!(request.url().as_str(), page_url(ID).unwrap());
        assert!(request.headers()[COOKIE].is_sensitive());
    }

    #[tokio::test]
    async fn saved_login_needs_positive_confirmation_before_using_any_tracks() {
        let mut player = sample();
        player.as_object_mut().unwrap().remove("responseContext");
        for marker in [GUEST, ""] {
            let (client, script) = saved([watch(marker, player.clone())]);
            assert_eq!(
                client.playback(ID).await.err(),
                Some(ClientError::InvalidSession)
            );
            assert_eq!(script.lock().unwrap().requests.len(), 1);
        }
        let mut blocked = sample();
        blocked["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        let (client, _) = saved([watch(LOGIN, blocked)]);
        assert_eq!(
            client.playback(ID).await.err(),
            Some(ClientError::Parse(Error::SignIn))
        );
    }

    #[tokio::test]
    async fn wrapped_player_logout_contradicts_the_page_login() {
        let mut player = sample();
        player["responseContext"]["mainAppWebResponseContext"]["loggedOut"] = Value::Bool(true);
        let wrapped = serde_json::to_string(&player.to_string()).unwrap();
        let html =
            format!("{LOGIN}<script>var ytInitialPlayerResponse = JSON.parse({wrapped});</script>");
        let (client, _) = saved([html]);
        assert_eq!(
            client.playback(ID).await.err(),
            Some(ClientError::InvalidSession)
        );
    }

    #[tokio::test]
    async fn web_player_requires_a_verified_response_and_uses_the_same_session() {
        for out in [false, true] {
            let mut initial = sample();
            initial["streamingData"] = json!({});
            let mut data = sample();
            data["responseContext"]["mainAppWebResponseContext"]["loggedOut"] = Value::Bool(out);
            let (client, script) = saved([watch(LOGIN, initial), data.to_string()]);
            let result = client.playback(ID).await;
            if out {
                assert_eq!(result.err(), Some(ClientError::InvalidSession));
            } else {
                assert!(result.is_ok());
            }
            let script = script.lock().unwrap();
            assert_eq!(script.requests.len(), 2);
            assert_eq!(script.requests[0].url().as_str(), page_url(ID).unwrap());
            let req = &script.requests[1];
            assert_eq!(req.url().as_str(), PLAYER);
            assert!(req.headers()[COOKIE].is_sensitive());
            let body: Value =
                serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
            assert_eq!(body["context"]["client"]["clientName"], "WEB");
            assert_eq!(
                body["context"]["client"]["clientVersion"],
                "2.20261229.00.00"
            );
        }
    }

    #[tokio::test]
    async fn one_watch_request_collects_only_the_requested_video() {
        let mut first = sample();
        let mut other = sample();
        other["videoDetails"]["videoId"] = json!("12345678901");
        other["streamingData"]["formats"][0]["height"] = json!(2160);
        first["streamingData"] = json!({"adaptiveFormats":[{
            "mimeType":"video/mp4","height":1080,"itag":137,
            "url":"https://v.googlevideo.com/videoplayback/id/current/itag/137"}]});
        let mut second = sample();
        second["streamingData"] = json!({"expiresInSeconds":60,"adaptiveFormats":[{
            "mimeType":"audio/mp4","itag":140,"url":"https://a.googlevideo.com/videoplayback"}]});
        let config = json!({"args":{"player_response":second.to_string()}});
        let html = format!(
            "{}{}<script>ytplayer.config={config};</script>",
            watch(LOGIN, first),
            watch("", other)
        );
        let info = VideoInfo::from_page(&html, ID).unwrap();
        assert_eq!(info.streams.video.len(), 1);
        assert_eq!(info.streams.video[0].height, 1080);
        assert_eq!(info.streams.audio[0].track.itag, 140);
        assert!(info.streams.valid_until.is_some());
        let (client, script) = saved([html]);
        assert!(client.playback(ID).await.unwrap().streams.has_direct());
        assert_eq!(script.lock().unwrap().requests.len(), 1);
    }

    #[tokio::test]
    async fn extra_player_data_never_overrides_an_explicit_refusal_or_logout() {
        let blocked = json!({"playabilityStatus":{"status":"LOGIN_REQUIRED"}});
        let (client, _) = saved([format!("{}{}", watch(LOGIN, sample()), watch("", blocked))]);
        assert_eq!(
            client.playback(ID).await.err(),
            Some(ClientError::Parse(Error::SignIn))
        );
        for first in [true, false] {
            for logout in [true, false] {
                let mut denied = sample();
                let error = if logout {
                    denied["responseContext"]["mainAppWebResponseContext"]["loggedOut"] =
                        json!(true);
                    ClientError::InvalidSession
                } else {
                    denied["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
                    ClientError::Parse(Error::SignIn)
                };
                let blocked =
                    format!("<script>ytplayer.bootstrapPlayerResponse = {denied};</script>");
                let allowed = watch("", sample());
                let page = if first {
                    format!("{LOGIN}{blocked}{allowed}")
                } else {
                    format!("{LOGIN}{allowed}{blocked}")
                };
                let (client, script) = saved([page]);
                assert_eq!(client.playback(ID).await.err(), Some(error));
                assert_eq!(script.lock().unwrap().requests.len(), 1);
            }
        }
    }

    #[tokio::test]
    async fn wrapped_web_response_confirms_the_session_and_explicit_logout_still_wins() {
        let raw = serde_json::to_string(&sample().to_string()).unwrap();
        let html = format!("<script>ytInitialPlayerResponse = JSON.parse({raw});</script>");
        let (client, _) = saved([html.clone()]);
        assert!(client.playback(ID).await.is_ok());
        let (client, _) = saved([format!("{GUEST}{html}")]);
        assert_eq!(
            client.playback(ID).await.err(),
            Some(ClientError::InvalidSession)
        );
    }

    #[tokio::test]
    async fn web_request_keeps_watch_metadata_but_drops_expired_locations() {
        let mut initial = sample();
        initial["streamingData"] = json!({"expiresInSeconds":"0",
            "dashManifestUrl":"https://cdn.googlevideo.com/api/manifest/dash"});
        initial["videoDetails"]["title"] = json!("Watch title");
        initial["videoDetails"]["lengthSeconds"] = json!("302");
        let mut second = sample();
        second["videoDetails"] = json!({"videoId":ID});
        let wrapped = json!({"playerResponse":second.to_string()});
        let (client, script) = saved([watch(LOGIN, initial), wrapped.to_string()]);
        let info = client.playback(ID).await.unwrap();
        assert_eq!(info.details.title, "Watch title");
        assert_eq!(info.details.duration, Some(302));
        let script = script.lock().unwrap();
        assert_eq!(script.requests.len(), 2);
        assert_eq!(script.requests[1].url().as_str(), PLAYER);
    }

    #[tokio::test]
    async fn stale_and_invalid_logins_do_not_open_a_video() {
        for text in [
            "",
            "bad",
            "bad=first\r\nHeader: second",
            "=no",
            " a=b; broken",
        ] {
            assert!(session_header(text.to_owned()).is_err());
        }
        for page in [GUEST, "", "<html>no account status</html>"] {
            let (client, _) = saved([page.into()]);
            assert_eq!(
                client.check_sign_in().await.err(),
                Some(ClientError::InvalidSession)
            );
        }
        let (client, _) = saved([LOGIN.into(), watch(GUEST, sample())]);
        let signed = client.check_sign_in().await.unwrap();
        assert_eq!(
            signed.video(ID).await.err(),
            Some(ClientError::InvalidSession)
        );
    }
}
