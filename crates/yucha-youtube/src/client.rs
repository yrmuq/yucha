// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Native YouTube player requests. A session is bound to the YouTube origin,
//! independent of the client that fetches the resulting media.

use crate::{Error, MAX_PAGE, VideoInfo, login, responses};
use reqwest::{
    Client, ClientBuilder, Request, StatusCode,
    header::{COOKIE, HeaderValue, USER_AGENT},
    redirect::Policy,
};
use serde_json::{Value, json};
use std::time::Duration;

const HOME: &str = "https://www.youtube.com/";
const PLAYER: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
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
    #[cfg(test)]
    responses: Option<std::sync::Arc<std::sync::Mutex<tests::Script>>>,
}

struct WebRequest {
    version: String,
    player: Option<Value>,
    data: Option<Value>,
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
    fn parse(mut player: Value, id: &str, mut data: Option<Value>) -> Result<Self, ClientError> {
        Self::read(&mut player, id, &mut data)
    }

    fn read(player: &mut Value, id: &str, data: &mut Option<Value>) -> Result<Self, ClientError> {
        let result = VideoInfo::from_player(player, id, data.as_ref());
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
                player: player.take(),
                data: data.take(),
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
            .insert(USER_AGENT, HeaderValue::from_static(AGENT));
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

    /// Use the same anonymous player format as dev.24. A verified web session
    /// stays on the web client version supplied by its own watch page.
    async fn player(&self, id: &str, web: Option<WebRequest>) -> Result<VideoInfo, ClientError> {
        let (name, version) = match (&self.session, web.as_ref()) {
            (None, None) => ("IOS", "20.03.02"),
            (Some(_), Some(request)) => ("WEB", request.version.as_str()),
            _ => return Err(ClientError::InvalidSession),
        };
        let request = self
            .http
            .post(PLAYER)
            .json(&json!({
                "videoId":id,
                "context":{"client":{"clientName":name,"clientVersion":version,"hl":"en"}}
            }))
            .build()?;
        let text = self.fetch(request, MAX_PLAYER).await?;
        let video_id = id.to_owned();
        let signed = self.signed_in();
        let source = tokio::task::spawn_blocking(move || {
            let player: Value =
                serde_json::from_str(&text).map_err(|_| ClientError::Parse(Error::InvalidData))?;
            let mut player = responses::unpack(player).map_err(ClientError::Parse)?;
            if signed && login::response_state(&player) != Some(true) {
                return Err(ClientError::InvalidSession);
            }
            let data = if let Some(web) = web {
                crate::check_video(&player, &video_id).map_err(ClientError::Parse)?;
                if let Some(initial) = web.player {
                    responses::supplement(&mut player, initial);
                }
                web.data
            } else {
                None
            };
            Source::parse(player, &video_id, data)
        })
        .await
        .map_err(|_| ClientError::Unavailable)??;
        self.resolve(id, source).await
    }

    pub async fn video(&self, id: &str) -> Result<VideoInfo, ClientError> {
        self.load_video(id, true).await
    }

    /// Parse optional watch metadata only when the page contains chapters.
    pub async fn playback(&self, id: &str) -> Result<VideoInfo, ClientError> {
        self.load_video(id, false).await
    }

    async fn load_video(&self, id: &str, with_metadata: bool) -> Result<VideoInfo, ClientError> {
        let url = page_url(id)?;
        if !self.signed_in() {
            match self.player(id, None).await {
                Err(ClientError::Parse(Error::InvalidData | Error::NoDirectStreams)) => (),
                other => return other,
            }
        }
        let page = self.fetch(self.http.get(url).build()?, MAX_PAGE).await?;
        let signed = self.signed_in();
        let video_id = id.to_owned();
        let (info, web) = tokio::task::spawn_blocking(move || {
            let response = responses::watch(&page, &video_id);
            let version = if signed {
                let state = login::parse(&page).unwrap_or_default();
                let confirmed = response.as_ref().ok().and_then(login::response_state);
                if state.login == Some(false)
                    || confirmed == Some(false)
                    || state.login.or(confirmed) != Some(true)
                {
                    return (Err(ClientError::InvalidSession), None);
                }
                state.version
            } else {
                None
            };
            let mut data = if with_metadata
                || page.contains("chapteredPlayerBarRenderer")
                || page.contains("macroMarkersListRenderer")
            {
                crate::initial_data(&page).ok()
            } else {
                None
            };
            let mut initial = None;
            let info = response.map_err(ClientError::Parse).and_then(|mut player| {
                let result = Source::read(&mut player, &video_id, &mut data);
                if result.is_err() {
                    initial = Some(player);
                }
                result
            });
            let web = version.map(|version| WebRequest {
                version,
                player: initial,
                data,
            });
            (info, web)
        })
        .await
        .map_err(|_| ClientError::Unavailable)?;
        let result = match info {
            Ok(source) => self.resolve(id, source).await,
            Err(error) => Err(error),
        };
        match (result, web) {
            (Err(ClientError::Parse(Error::InvalidData | Error::NoDirectStreams)), Some(web)) => {
                self.player(id, Some(web)).await
            }
            (result, _) => result,
        }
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
    async fn anonymous_requests_match_the_expected_video_and_never_include_credentials() {
        let (client, script) = mock([sample().to_string()]);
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
        assert_eq!(script.requests.len(), 1);
        let r = &script.requests[0];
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
        let (client, _) = mock([player.to_string()]);
        assert!(client.playback(ID).await.is_ok());
        player["streamingData"]["formats"] = json!([]);
        player["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        let (client, _) = mock([player.to_string()]);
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
        let (client, script) = mock(["{}".to_string(), watch(GUEST, sample())]);
        assert!(client.video(ID).await.is_ok());
        let script = script.lock().unwrap();
        assert_eq!(script.requests.len(), 2);
        let r = &script.requests[1];
        assert_eq!(r.url().as_str(), page_url(ID).unwrap());
        assert!(r.headers().get(COOKIE).is_none());
    }

    #[tokio::test]
    async fn restricted_videos_do_not_trigger_further_requests() {
        for value in ["LOGIN_REQUIRED", "UNPLAYABLE", "ERROR"] {
            let (client, _) = mock([json!({"playabilityStatus":{"status":value}}).to_string()]);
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
        let (client, script) = saved([LOGIN.into(), watch(LOGIN, sample()), sample().to_string()]);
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
        assert_eq!(script.requests.len(), 3);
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
