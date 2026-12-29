// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Native YouTube player requests. A session is bound to the YouTube origin,
//! independent of the client that fetches the resulting media.

use crate::{Error, MAX_PAGE, VideoInfo, login};
use reqwest::{
    Client, ClientBuilder, Request, StatusCode,
    header::{COOKIE, HeaderValue, USER_AGENT},
    redirect::Policy,
};
use serde_json::{Value, json};
use std::time::Duration;

const HOME: &str = "https://www.youtube.com/";
const PLAYER: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const AGENT: &str = concat!("yucha/", env!("CARGO_PKG_VERSION"));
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
        #[cfg(test)]
        if let Some(script) = &self.responses {
            return script.lock().unwrap().reply(req, self.signed_in(), max);
        }
        let mut response = self.http.execute(req).await?;
        status(response.status(), self.signed_in())?;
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

    /// Use the same anonymous player format as dev.24. A verified web session
    /// stays on the web client version supplied by its own watch page.
    async fn player(&self, id: &str, version: Option<&str>) -> Result<VideoInfo, ClientError> {
        let (name, version) = match (&self.session, version) {
            (None, None) => ("IOS", "20.03.02"),
            (Some(_), Some(version)) => ("WEB", version),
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
        let id = id.to_owned();
        let signed = self.signed_in();
        tokio::task::spawn_blocking(move || {
            let player: Value =
                serde_json::from_str(&text).map_err(|_| ClientError::Parse(Error::InvalidData))?;
            if signed && login::response_state(&player) != Some(true) {
                return Err(ClientError::InvalidSession);
            }
            VideoInfo::from_player(&player, &id, None).map_err(ClientError::Parse)
        })
        .await
        .map_err(|_| ClientError::Unavailable)?
    }

    pub async fn video(&self, id: &str) -> Result<VideoInfo, ClientError> {
        self.load_video(id, true).await
    }

    /// Skip optional watch-page metadata such as chapter panels when opening tracks.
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
        let (info, version) = tokio::task::spawn_blocking(move || {
            let version = if signed {
                match login::parse(&page) {
                    Some(state) if state.login == Some(true) => state.version,
                    _ => return (Err(ClientError::InvalidSession), None),
                }
            } else {
                None
            };
            let response = crate::player_response(&page);
            // A wrapped player response can contain its own logout marker.
            if signed
                && response
                    .as_ref()
                    .is_ok_and(|p| login::response_state(p) == Some(false))
            {
                return (Err(ClientError::InvalidSession), None);
            }
            let info = response.and_then(|player| {
                let data = if with_metadata {
                    crate::initial_data(&page).ok()
                } else {
                    None
                };
                VideoInfo::from_player(&player, &video_id, data.as_ref())
            });
            match info {
                Err(Error::InvalidData | Error::NoDirectStreams) => {
                    (info.map_err(ClientError::Parse), version)
                }
                _ => (info.map_err(ClientError::Parse), None),
            }
        })
        .await
        .map_err(|_| ClientError::Unavailable)?;
        match version {
            Some(version) => self.player(id, Some(&version)).await,
            None => info,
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
