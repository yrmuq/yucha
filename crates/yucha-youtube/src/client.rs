// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! High-speed native YouTube extraction client with:
//! - Reusable HTTP/2 + gzip connection pools isolated by proxy (never baking cookies)
//! - Parallel InnerTube client batching and speculative player JS prefetching
//! - Warm persistent QuickJS-NG challenge solver with disk cache and exact timings

use crate::{
    Error, MAX_PAGE, VideoInfo,
    challenge::{ChallengeSolver, SolveMetrics, SolveStage},
    extract_video_id,
    innertube::{self, ClientProfile},
    is_video_id, locations, login,
    player_version::{self, PlayerAsset, PlayerCache},
    responses::{self, Playability},
};
use reqwest::{
    Client, ClientBuilder, Request, StatusCode,
    header::{ACCEPT_LANGUAGE, COOKIE, HeaderValue, USER_AGENT},
    redirect::Policy,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{sync::Notify, task::JoinSet};
use url::Url;

const HOME: &str = "https://www.youtube.com/";

pub const AGENT: &str = concat!("yucha/", env!("CARGO_PKG_VERSION"));
pub const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36";

const MAX_MANIFEST: usize = 4 * 1024 * 1024;
const MAX_PLAYER: usize = 4 * 1024 * 1024;
const SECONDARY_GRACE: Duration = Duration::from_millis(1200);
const PRIMARY_WAIT: Duration = Duration::from_millis(4500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientError {
    Network,
    Timeout,
    LoginRequired,
    InvalidSession,
    Blocked,
    TryLater,
    Unavailable,
    ChallengeFailed,
    Parse(Error),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network => write!(f, "network error"),
            Self::Timeout => write!(f, "request timed out"),
            Self::LoginRequired | Self::Parse(Error::SignIn) => {
                write!(f, "YouTube requires sign-in")
            }
            Self::Parse(Error::AgeRestricted) => write!(f, "video is age-restricted"),
            Self::Parse(Error::LiveOffline) => write!(f, "live stream is upcoming or offline"),
            Self::Parse(Error::DrmProtected) => write!(f, "video streams are DRM-protected"),
            Self::Parse(Error::NoDirectStreams) => write!(f, "no playable streams returned"),
            Self::InvalidSession => write!(f, "YouTube session cookies are invalid or expired"),
            Self::Blocked => write!(f, "request blocked by YouTube or disallowed URL"),
            Self::TryLater => write!(f, "YouTube rate-limited requests"),
            Self::Unavailable | Self::Parse(Error::Unavailable) => {
                write!(f, "video or resource unavailable")
            }
            Self::ChallengeFailed => write!(f, "failed to solve YouTube JS challenge"),
            Self::Parse(e) => write!(f, "parse error: {e:?}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<reqwest::Error> for ClientError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Network
        }
    }
}

/// Optional configuration for [`YoutubeClient`].
#[derive(Clone, Debug, Default)]
pub struct ClientOptions {
    pub clients: Option<Vec<ClientProfile>>,
    pub player_po_token: Option<String>,
    pub gvs_po_token: Option<String>,
    pub proxy: Option<Url>,
    pub player_cache_dir: Option<PathBuf>,
    pub disable_js_solver: bool,
}

/// Privacy-safe numeric timing breakdown for one video lookup.
#[derive(Clone, Copy, Debug, Default)]
pub struct LookupMetrics {
    pub total: Duration,
    pub watch_fetch: Duration,
    pub watch_parse: Duration,
    pub api_fetch: Duration,
    pub player_fetch: Duration,
    pub js: SolveMetrics,
    pub manifest_fetch: Duration,
    pub ad_wait: Duration,
    pub clients_tried: u8,
    pub n_challenges: u16,
    pub sig_challenges: u16,
    pub video_tracks: u16,
    pub audio_tracks: u16,
    pub muxed_tracks: u16,
    pub has_hls: bool,
    pub has_dash: bool,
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
    if !is_video_id(id) {
        return Err(ClientError::Parse(Error::WrongVideo));
    }
    Ok(format!(
        "{HOME}watch?v={id}&bpctr=9999999999&has_verified=1"
    ))
}

fn embed_url(id: &str) -> Result<String, ClientError> {
    if !is_video_id(id) {
        return Err(ClientError::Parse(Error::WrongVideo));
    }
    Ok(format!("{HOME}embed/{id}"))
}

fn session_header(cookies: &str) -> Result<HeaderValue, ClientError> {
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
    if cookies.is_empty() || cookies.len() > 32768 || !cookies.split(';').all(valid) {
        return Err(ClientError::InvalidSession);
    }
    let mut header = HeaderValue::from_str(cookies).map_err(|_| ClientError::InvalidSession)?;
    header.set_sensitive(true);
    Ok(header)
}

#[derive(Clone, Default)]
struct PlayerFlight(Arc<Mutex<HashMap<Url, Arc<Notify>>>>);

struct BatchResult {
    rank: usize,
    profile: ClientProfile,
    js_url: Option<Url>,
    sts: Option<u32>,
    response: Value,
}

#[derive(Clone)]
pub struct YoutubeClient {
    http: Client,
    media_http: Client,
    players: PlayerCache,
    player_flight: PlayerFlight,
    solver: ChallengeSolver,
    options: ClientOptions,
    #[cfg(test)]
    responses: Option<Arc<Mutex<tests::Script>>>,
}

struct Watch {
    state: login::State,
    player: Option<Value>,
    data: Option<Value>,
    made_for_kids: bool,
    is_premium: bool,
}

fn is_premium_subscriber(signed: bool, data: Option<&Value>) -> bool {
    if !signed {
        return false;
    }
    let Some(tlr) =
        data.and_then(|d| d.pointer("/topbar/desktopTopbarRenderer/logo/topbarLogoRenderer"))
    else {
        return false;
    };
    if tlr.pointer("/iconImage/iconType").and_then(Value::as_str) == Some("YOUTUBE_PREMIUM_LOGO") {
        return true;
    }
    let Some(tooltip) = tlr.pointer("/tooltipText") else {
        return false;
    };
    tooltip
        .get("simpleText")
        .and_then(Value::as_str)
        .is_some_and(|s| s.to_ascii_lowercase().contains("premium"))
        || tooltip
            .get("runs")
            .and_then(Value::as_array)
            .is_some_and(|runs| {
                runs.iter().any(|r| {
                    r.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.to_ascii_lowercase().contains("premium"))
                })
            })
}

impl Watch {
    fn parse(
        page: &str,
        id: &str,
        signed: bool,
        with_metadata: bool,
        solver: &ChallengeSolver,
    ) -> Result<Self, ClientError> {
        let mut state = login::parse(page).unwrap_or_default();
        let result = responses::watch_warm(page, id, solver);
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
            || (signed && page.contains("YOUTUBE_PREMIUM_LOGO"))
            || page.contains("chapteredPlayerBarRenderer")
            || page.contains("macroMarkersListRenderer")
            || missing("/videoDetails/title")
            || (page.contains("expandableVideoDescriptionBodyRenderer")
                && missing("/videoDetails/shortDescription")
                && missing("/microformat/playerMicroformatRenderer/description"))
        {
            crate::page::initial_data_warm(page, solver).ok()
        } else {
            None
        };
        let made_for_kids = page.to_ascii_lowercase().contains("made for kids");
        let is_premium = is_premium_subscriber(signed, data.as_ref());
        Ok(Self {
            state,
            player,
            data,
            made_for_kids,
            is_premium,
        })
    }

    fn add(&mut self, response: Value, prefer_extra_streams: bool) {
        if let Some(initial) = self.player.as_mut() {
            responses::supplement(initial, response, prefer_extra_streams);
        } else {
            self.player = Some(response);
        }
    }

    fn has_playable_raw(&self, id: &str) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| has_playable_raw(p, id))
    }
}

fn item_itag(item: &Value) -> Option<u64> {
    item["itag"]
        .as_u64()
        .or_else(|| item["itag"].as_str()?.parse().ok())
}

/// Apply yt-dlp 2026.12.12 GVS PO-token filtering (dropping formats that YouTube rejects
/// with HTTP 403 when no GVS PO token is supplied), tag client identity and pre-roll ad wait,
/// and attach the client's media User-Agent.
fn prepare_client_response(
    profile: ClientProfile,
    response: &mut Value,
    is_premium: bool,
    has_gvs_pot: bool,
    has_player_pot: bool,
    started: Instant,
    metrics: &mut LookupMetrics,
) {
    let wait_ms = responses::preroll_wait_ms(response);
    let ready_ms = (wait_ms > 0).then(|| {
        metrics.ad_wait = metrics.ad_wait.max(Duration::from_millis(wait_ms));
        (started.elapsed().as_millis() as u64).saturating_add(wait_ms)
    });
    let Some(data) = response
        .get_mut("streamingData")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let mobile_player_pot = has_player_pot
        && matches!(
            profile,
            ClientProfile::Android | ClientProfile::AndroidVr | ClientProfile::Ios
        );
    let missing_https_pot = !has_gvs_pot
        && profile.requires_gvs_po_token_https()
        && !(is_premium && profile.premium_exempt_gvs_po_token())
        && !mobile_player_pot;
    let missing_hls_pot = !has_gvs_pot && profile.requires_gvs_po_token_hls() && !mobile_player_pot;

    let ua = profile.media_user_agent();
    let tag = profile.tag();
    for field in ["formats", "adaptiveFormats"] {
        let Some(items) = data.get_mut(field).and_then(Value::as_array_mut) else {
            continue;
        };
        if missing_https_pot {
            // yt-dlp exempts itag 18 from GVS PO token enforcement.
            items.retain(|item| item_itag(item) == Some(18));
        }
        for item in items.iter_mut() {
            if let Some(obj) = item.as_object_mut() {
                obj.insert("_yucha_ua".into(), Value::String(ua.to_owned()));
                obj.insert("_yucha_client".into(), Value::String(tag.to_owned()));
                if let Some(ms) = ready_ms {
                    obj.insert("_yucha_ready_ms".into(), Value::from(ms));
                }
            }
        }
    }
    if missing_https_pot {
        data.remove("dashManifestUrl");
    } else if data.get("dashManifestUrl").is_some_and(Value::is_string) {
        data.insert("_yucha_dash_ua".into(), Value::String(ua.to_owned()));
        if let Some(ms) = ready_ms {
            data.insert("_yucha_dash_ready_ms".into(), Value::from(ms));
        }
    }
    if missing_hls_pot {
        data.remove("hlsManifestUrl");
    } else if data.get("hlsManifestUrl").is_some_and(Value::is_string) {
        data.insert("_yucha_hls_ua".into(), Value::String(ua.to_owned()));
        if let Some(ms) = ready_ms {
            data.insert("_yucha_hls_ready_ms".into(), Value::from(ms));
        }
    }
}

fn has_direct_raw(player: &Value, id: &str) -> bool {
    if responses::classify_playability(player) != Playability::Ok {
        return false;
    }
    let sd = &player["streamingData"];
    if crate::expiry::lifetime(sd) == Some(0) {
        return false;
    }
    let has_fmt = ["formats", "adaptiveFormats"].iter().any(|field| {
        sd[field]
            .as_array()
            .is_some_and(|arr| arr.iter().any(responses::is_playable_item))
    });
    has_fmt && crate::check_video(player, id).is_ok()
}

fn has_playable_raw(player: &Value, id: &str) -> bool {
    if has_direct_raw(player, id) {
        return true;
    }
    if responses::classify_playability(player) != Playability::Ok {
        return false;
    }
    let sd = &player["streamingData"];
    if crate::expiry::lifetime(sd) == Some(0) {
        return false;
    }
    let has_manifest = sd["hlsManifestUrl"].is_string() || sd["dashManifestUrl"].is_string();
    has_manifest && crate::check_video(player, id).is_ok()
}

fn build_http_clients(proxy: Option<&Url>) -> Result<(Client, Client), ClientError> {
    let apply_route = |mut b: ClientBuilder| -> Result<ClientBuilder, ClientError> {
        b = b
            .no_proxy()
            .https_only(true)
            .referer(false)
            .tcp_nodelay(true)
            .http2_adaptive_window(true);
        if let Some(proxy) = proxy {
            let p = reqwest::Proxy::all(proxy.clone()).map_err(|_| ClientError::Blocked)?;
            b = b.proxy(p);
        } else {
            // Keep metadata and media tracks on the same IPv4 family so YouTube
            // does not bind stream URLs to IPv6 while the media relay uses IPv4.
            b = b.local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        }
        Ok(b)
    };
    let api = apply_route(
        Client::builder()
            .redirect(Policy::limited(4))
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(18)),
    )?
    .build()
    .map_err(|_| ClientError::Unavailable)?;

    let media = apply_route(
        Client::builder()
            .redirect(Policy::limited(5))
            .connect_timeout(Duration::from_secs(6))
            .read_timeout(Duration::from_secs(15)),
    )?
    .build()
    .map_err(|_| ClientError::Unavailable)?;

    Ok((api, media))
}

impl YoutubeClient {
    pub fn with_shared_solver(
        options: ClientOptions,
        solver: ChallengeSolver,
    ) -> Result<Self, ClientError> {
        let (http, media_http) = build_http_clients(options.proxy.as_ref())?;
        Ok(Self {
            http,
            media_http,
            players: PlayerCache::default(),
            player_flight: PlayerFlight::default(),
            solver,
            options,
            #[cfg(test)]
            responses: None,
        })
    }

    pub fn with_options(options: ClientOptions) -> Result<Self, ClientError> {
        let solver = match &options.player_cache_dir {
            Some(dir) => ChallengeSolver::with_disk_cache(dir.clone()),
            None => ChallengeSolver::new(),
        };
        Self::with_shared_solver(options, solver)
    }

    pub fn warm(&self) {
        self.solver.warm();
    }

    pub fn solver(&self) -> &ChallengeSolver {
        &self.solver
    }

    async fn fetch_youtube(
        &self,
        mut req: Request,
        max: usize,
        session: Option<&HeaderValue>,
    ) -> Result<String, ClientError> {
        let url = req.url();
        if url.scheme() != "https"
            || !matches!(
                url.host_str(),
                Some("www.youtube.com" | "youtube.com" | "m.youtube.com" | "music.youtube.com")
            )
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(ClientError::Blocked);
        }
        req.headers_mut()
            .entry(USER_AGENT)
            .or_insert(HeaderValue::from_static(BROWSER_USER_AGENT));
        req.headers_mut()
            .entry(ACCEPT_LANGUAGE)
            .or_insert(HeaderValue::from_static("en-US,en;q=0.9"));
        if let Some(cookies) = session {
            req.headers_mut().insert(COOKIE, cookies.clone());
        }
        self.send(req, max, session.is_some()).await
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

    /// Single-flight player JS download with in-memory cache. Never sends account cookies.
    async fn load_player_asset(&self, url: &Url) -> Result<Option<PlayerAsset>, ClientError> {
        loop {
            if let Some(asset) = self.players.get(url) {
                return Ok(Some(asset));
            }
            let waiter = {
                let mut map = self
                    .player_flight
                    .0
                    .lock()
                    .map_err(|_| ClientError::Unavailable)?;
                if let Some(notify) = map.get(url).cloned() {
                    Some(notify)
                } else {
                    map.insert(url.clone(), Arc::new(Notify::new()));
                    None
                }
            };
            if let Some(notify) = waiter {
                notify.notified().await;
                continue;
            }
            let _guard = PlayerFlightGuard {
                flight: self.player_flight.clone(),
                url: url.clone(),
            };
            let request = self
                .http
                .get(url.clone())
                .header(USER_AGENT, BROWSER_USER_AGENT)
                .timeout(Duration::from_secs(15))
                .build()?;
            let source = match self.send(request, player_version::MAX_SCRIPT, false).await {
                Ok(text) => text,
                Err(
                    ClientError::Network
                    | ClientError::Timeout
                    | ClientError::Unavailable
                    | ClientError::Parse(_),
                ) => return Ok(None),
                Err(error) => return Err(error),
            };
            let sts = tokio::task::spawn_blocking({
                let source = source.clone();
                move || player_version::timestamp(&source)
            })
            .await
            .map_err(|_| ClientError::Unavailable)?;
            let asset = PlayerAsset {
                sts,
                source: Arc::new(source),
            };
            self.players.insert(url.clone(), asset.clone());
            return Ok(Some(asset));
        }
    }

    async fn player_for_profile(
        &self,
        id: &str,
        profile: ClientProfile,
        state: &login::State,
        sts: Option<u32>,
        session: Option<&HeaderValue>,
        optional: bool,
    ) -> Result<Value, ClientError> {
        let send_session = session.filter(|_| profile.supports_cookies());
        let mut request = profile.player_request(
            &self.http,
            id,
            state,
            sts,
            send_session,
            self.options.player_po_token.as_deref(),
        )?;
        if optional {
            *request.timeout_mut() = Some(Duration::from_secs(6));
        }
        let send_signed = send_session.is_some();
        if send_signed && let Some(cookies) = send_session {
            request.headers_mut().insert(COOKIE, cookies.clone());
        }
        let text = self.send(request, MAX_PLAYER, send_signed).await?;
        let video_id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let raw =
                serde_json::from_str(&text).map_err(|_| ClientError::Parse(Error::InvalidData))?;
            let player = responses::unpack(raw).map_err(ClientError::Parse)?;
            if let Some(returned_id) = player
                .pointer("/videoDetails/videoId")
                .and_then(Value::as_str)
                && returned_id != video_id
            {
                return Err(ClientError::Parse(Error::WrongVideo));
            }
            if send_signed {
                match login::response_state(&player) {
                    Some(true) => (),
                    None if matches!(
                        profile,
                        ClientProfile::Tv | ClientProfile::TvDowngraded | ClientProfile::TvSamsung
                    ) => {}
                    _ => return Err(ClientError::InvalidSession),
                }
            }
            Ok(player)
        })
        .await
        .map_err(|_| ClientError::Unavailable)?
    }

    async fn solve_challenges_in_place(
        &self,
        player: &mut Value,
        player_url: Option<&Url>,
        sts_hint: Option<u32>,
        metrics: &mut LookupMetrics,
    ) -> Result<(), ClientError> {
        let mut n_inputs = Vec::new();
        let mut sig_inputs = Vec::new();
        locations::collect_challenges(player, &mut n_inputs, &mut sig_inputs);
        metrics.n_challenges = metrics
            .n_challenges
            .saturating_add(u16::try_from(n_inputs.len()).unwrap_or(u16::MAX));
        metrics.sig_challenges = metrics
            .sig_challenges
            .saturating_add(u16::try_from(sig_inputs.len()).unwrap_or(u16::MAX));
        if n_inputs.is_empty() && sig_inputs.is_empty() {
            if let Some(pot) = self.options.gvs_po_token.as_deref() {
                locations::apply_solved(player, &Default::default(), Some(pot));
            }
            return Ok(());
        }
        if self.options.disable_js_solver {
            if let Some(pot) = self.options.gvs_po_token.as_deref() {
                locations::apply_solved(player, &Default::default(), Some(pot));
            }
            return Ok(());
        }
        let Some(url) = player_url else {
            return Ok(());
        };
        let key = url.as_str().to_owned();
        let mut resolved_sts = sts_hint;
        let raw_source = if self.solver.has_preprocessed(&key) {
            None
        } else {
            let t = Instant::now();
            let asset = self.load_player_asset(url).await?;
            metrics.player_fetch += t.elapsed();
            if let Some(a) = asset {
                resolved_sts = a.sts.or(resolved_sts);
                Some(a.source)
            } else {
                None
            }
        };
        if raw_source.is_none() && !self.solver.has_preprocessed(&key) {
            return Ok(());
        }
        let had_sig = !sig_inputs.is_empty();
        let solver = self.solver.clone();
        let solved = tokio::task::spawn_blocking(move || {
            solver.solve_timed(
                &key,
                raw_source.as_deref().map(String::as_str),
                resolved_sts,
                &n_inputs,
                &sig_inputs,
            )
        })
        .await
        .map_err(|_| ClientError::ChallengeFailed)?;
        match solved {
            Ok((solved, js_metrics)) => {
                metrics.js.merge(js_metrics);
                locations::apply_solved(player, &solved, self.options.gvs_po_token.as_deref());
                Ok(())
            }
            Err(_) => {
                if let Some(pot) = self.options.gvs_po_token.as_deref() {
                    locations::apply_solved(player, &Default::default(), Some(pot));
                }
                if had_sig {
                    Err(ClientError::ChallengeFailed)
                } else {
                    Ok(())
                }
            }
        }
    }

    async fn resolve_manifests(
        &self,
        id: &str,
        mut player: Value,
        data: Option<Value>,
        started: Instant,
        metrics: &mut LookupMetrics,
    ) -> Result<VideoInfo, ClientError> {
        let initial = VideoInfo::from_player_with_origin(&player, id, data.as_ref(), Some(started));
        let needs_dash = match &initial {
            Ok(info) => !info.streams.has_direct() && info.streams.dash_url.is_some(),
            Err(Error::NoDirectStreams) => true,
            _ => false,
        };
        if needs_dash
            && crate::expiry::lifetime(&player["streamingData"]) != Some(0)
            && let Some(dash_url) = player["streamingData"]["dashManifestUrl"]
                .as_str()
                .and_then(|raw| crate::segments::manifest_url(raw, true))
            && crate::expiry::Clock::new().fresh(&dash_url)
        {
            if let Some(ready_ms) = player["streamingData"]["_yucha_dash_ready_ms"].as_u64() {
                let until = started + Duration::from_millis(ready_ms);
                let wait = until.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            let fallback = initial.ok();
            let dash_ua = player["streamingData"]["_yucha_dash_ua"]
                .as_str()
                .unwrap_or(BROWSER_USER_AGENT);
            let mut request = self
                .media_http
                .get(dash_url.clone())
                .header(USER_AGENT, dash_ua);
            if fallback.is_some() {
                request = request.timeout(Duration::from_secs(5));
            }
            let t = Instant::now();
            let xml = match self.send(request.build()?, MAX_MANIFEST, false).await {
                Ok(text) => Some(text),
                Err(
                    ClientError::Network
                    | ClientError::Timeout
                    | ClientError::Parse(Error::InvalidData),
                ) if fallback.is_some() => None,
                Err(e) => return Err(e),
            };
            metrics.manifest_fetch += t.elapsed();
            if let Some(xml) = xml {
                let id = id.to_owned();
                return tokio::task::spawn_blocking(move || {
                    let variants = if crate::dash::expand(&mut player, &xml) {
                        Vec::new()
                    } else {
                        crate::dash_segments::parse(&dash_url, &xml)
                    };
                    let streams = crate::Streams::with_dash(&player, &id, variants, Some(started))
                        .map_err(ClientError::Parse)?;
                    let details = crate::VideoDetails::parse(&player, data.as_ref())
                        .ok_or(ClientError::Parse(Error::InvalidData))?;
                    Ok(VideoInfo { details, streams })
                })
                .await
                .map_err(|_| ClientError::Unavailable)?;
            }
            return fallback.ok_or(ClientError::Parse(Error::NoDirectStreams));
        }
        initial.map_err(ClientError::Parse)
    }

    /// Extract video info for playback (skips heavy `ytInitialData` unless chapters/title/Premium need it).
    pub async fn video_for_playback(
        &self,
        id_or_url: &str,
        cookies: Option<&str>,
    ) -> Result<(VideoInfo, LookupMetrics), ClientError> {
        let id = extract_video_id(id_or_url).ok_or(ClientError::Parse(Error::WrongVideo))?;
        let session = cookies.map(session_header).transpose()?;
        self.load_video(&id, session.as_ref(), false, None).await
    }

    /// Extract video info using alternate InnerTube clients (e.g. TvSamsung, Tv, WebSafari HLS)
    /// when media URLs from the default clients return HTTP 403.
    pub async fn video_for_playback_fallback(
        &self,
        id_or_url: &str,
        cookies: Option<&str>,
    ) -> Result<(VideoInfo, LookupMetrics), ClientError> {
        let id = extract_video_id(id_or_url).ok_or(ClientError::Parse(Error::WrongVideo))?;
        let session = cookies.map(session_header).transpose()?;
        let clients = innertube::fallback_clients(session.as_ref());
        self.load_video(&id, session.as_ref(), false, Some(clients))
            .await
    }

    async fn resolve_profile_sts(
        &self,
        profile: ClientProfile,
        state: &login::State,
    ) -> Result<(Option<u32>, Option<Url>, Duration), ClientError> {
        let mut profile_sts = state.config.sts;
        let mut profile_player_url = None;
        let mut fetch_time = Duration::ZERO;
        if profile.requires_js_player()
            && let Some(raw_js) = state.config.player_url.as_deref()
            && let Some(js_url) = player_version::variant_url(
                raw_js,
                profile.force_sts_suffix(),
                profile.prefers_tv_v5_player(),
            )
        {
            let needs_sts = match (
                profile_sts,
                profile.force_sts_suffix(),
                profile.prefers_tv_v5_player(),
            ) {
                (None, _, _) => true,
                (Some(n), Some(suffix), _) => !n.to_string().ends_with(suffix),
                (Some(n), None, true) => n >= 1_000_000,
                (Some(_), None, false) => false,
            };
            if needs_sts {
                profile_sts = None;
                if let Some(cached) = self.solver.cached_sts(js_url.as_str()) {
                    profile_sts = Some(cached);
                } else {
                    let t = Instant::now();
                    if let Ok(Some(asset)) = self.load_player_asset(&js_url).await
                        && let Some(sts) = asset.sts
                    {
                        profile_sts = Some(sts);
                    }
                    fetch_time = t.elapsed();
                }
            }
            profile_player_url = Some(js_url);
        }
        Ok((profile_sts, profile_player_url, fetch_time))
    }

    async fn load_video(
        &self,
        id: &str,
        session: Option<&HeaderValue>,
        with_metadata: bool,
        clients_override: Option<Vec<ClientProfile>>,
    ) -> Result<(VideoInfo, LookupMetrics), ClientError> {
        let started = Instant::now();
        let mut metrics = LookupMetrics::default();
        let url = page_url(id)?;
        let signed = session.is_some();
        let has_gvs_pot = self.options.gvs_po_token.is_some();
        let has_player_pot = self.options.player_po_token.is_some();

        let t_watch = Instant::now();
        let page = self
            .fetch_youtube(self.http.get(url).build()?, MAX_PAGE, session)
            .await?;
        metrics.watch_fetch = t_watch.elapsed();

        let t_parse = Instant::now();
        let video_id = id.to_owned();
        let solver = self.solver.clone();
        let mut watch = tokio::task::spawn_blocking(move || {
            Watch::parse(&page, &video_id, signed, with_metadata, &solver)
        })
        .await
        .map_err(|_| ClientError::Unavailable)??;
        metrics.watch_parse = t_parse.elapsed();

        let is_premium = watch.is_premium;
        let custom_clients = clients_override.is_some() || self.options.clients.is_some();
        let initial_clients = clients_override
            .or_else(|| self.options.clients.clone())
            .unwrap_or_else(|| innertube::default_clients(session));
        let mut scheduled: HashSet<ClientProfile> = initial_clients.iter().copied().collect();
        let mut queue: VecDeque<ClientProfile> = VecDeque::new();
        let enqueue = |queue: &mut VecDeque<ClientProfile>,
                       scheduled: &mut HashSet<ClientProfile>,
                       profile: ClientProfile| {
            if scheduled.insert(profile) {
                queue.push_back(profile);
            }
        };

        let watch_player_url: Option<Url> = watch
            .state
            .config
            .player_url
            .as_deref()
            .and_then(player_version::script);
        let mut last_player_url = watch_player_url.clone();

        if let Some(initial) = watch.player.as_mut() {
            if !scheduled.contains(&ClientProfile::Web) {
                initial["streamingData"] = Value::Null;
            } else {
                prepare_client_response(
                    ClientProfile::Web,
                    initial,
                    is_premium,
                    has_gvs_pot,
                    has_player_pot,
                    started,
                    &mut metrics,
                );
            }
        }

        let mut saw_sign_in = false;
        let mut saw_age_gated = false;
        let note_playability = |player: &Value, sign_in: &mut bool, age_gated: &mut bool| {
            match responses::classify_playability(player) {
                Playability::LoginRequired | Playability::GatedCommunity => *sign_in = true,
                Playability::AgeGated => *age_gated = true,
                _ => (),
            }
        };
        let note_error = |err: ClientError, sign_in: &mut bool, age_gated: &mut bool| match err {
            ClientError::LoginRequired | ClientError::Parse(Error::SignIn) => *sign_in = true,
            ClientError::Parse(Error::AgeRestricted) => *age_gated = true,
            _ => (),
        };

        if let Some(initial) = &watch.player {
            note_playability(initial, &mut saw_sign_in, &mut saw_age_gated);
            if responses::is_live_response(initial) {
                if !signed {
                    enqueue(&mut queue, &mut scheduled, ClientProfile::Android);
                } else {
                    enqueue(&mut queue, &mut scheduled, ClientProfile::Mweb);
                }
            }
            match responses::classify_playability(initial) {
                Playability::AgeGated => {
                    enqueue(&mut queue, &mut scheduled, ClientProfile::WebEmbedded);
                    if signed {
                        enqueue(&mut queue, &mut scheduled, ClientProfile::WebCreator);
                    }
                }
                Playability::GatedCommunity => {
                    enqueue(&mut queue, &mut scheduled, ClientProfile::WebEmbedded);
                }
                _ => (),
            }
        }

        // Watch HTML already supplies the Web response when Web is part of the default list.
        let web_ready = scheduled.contains(&ClientProfile::Web)
            && watch
                .player
                .as_ref()
                .is_some_and(|p| responses::classify_playability(p) == Playability::Ok);
        let mut embedded_fetched = false;
        let mut has_non_web_streams = false;
        let mut last_error: Option<ClientError> = None;

        // Stage 1: Run the initial client batch in parallel (e.g. TvSamsung + Visionos)
        // and speculatively fetch/precompile player JS in parallel with those API calls.
        let batch: Vec<ClientProfile> = initial_clients
            .into_iter()
            .filter(|&p| !(p == ClientProfile::Web && web_ready))
            .filter(|&p| !signed || p.supports_cookies())
            .collect();

        let mut speculative_js = Vec::new();
        if !self.options.disable_js_solver
            && let Some(raw_js) = watch.state.config.player_url.as_deref()
        {
            let mut seen_js = HashSet::new();
            for &profile in &batch {
                if profile.requires_js_player()
                    && let Some(js_url) = player_version::variant_url(
                        raw_js,
                        profile.force_sts_suffix(),
                        profile.prefers_tv_v5_player(),
                    )
                    && seen_js.insert(js_url.clone())
                {
                    if self.solver.has_preprocessed(js_url.as_str()) {
                        // Overlap disk-cache compilation with the in-flight InnerTube API calls.
                        self.solver.precompile_cached(js_url.as_str());
                    } else if profile.force_sts_suffix().is_none()
                        && !profile.prefers_tv_v5_player()
                    {
                        let client = self.clone();
                        speculative_js.push(tokio::spawn(async move {
                            let _ = client.load_player_asset(&js_url).await;
                        }));
                    }
                }
            }
        }

        if !batch.is_empty() {
            let t_api = Instant::now();
            let mut set = JoinSet::new();
            for (rank, profile) in batch.iter().copied().enumerate() {
                let client = self.clone();
                let vid = id.to_owned();
                let state = watch.state.clone();
                let sess = session.cloned();
                let optional = rank > 0;
                set.spawn(async move {
                    let (sts, js_url, pf_time) =
                        match client.resolve_profile_sts(profile, &state).await {
                            Ok(v) => v,
                            Err(e) => return (rank, profile, None, None, Duration::ZERO, Err(e)),
                        };
                    let res = client
                        .player_for_profile(&vid, profile, &state, sts, sess.as_ref(), optional)
                        .await;
                    (rank, profile, js_url, sts, pf_time, res)
                });
            }

            let mut results: Vec<BatchResult> = Vec::with_capacity(batch.len());
            let mut grace_deadline: Option<tokio::time::Instant> = None;

            while !set.is_empty() {
                let next = match grace_deadline {
                    Some(deadline) => tokio::time::timeout_at(deadline, set.join_next())
                        .await
                        .ok()
                        .flatten(),
                    None => set.join_next().await,
                };
                let Some(joined) = next else {
                    // Grace period expired for a slow secondary client; cancel it cleanly.
                    set.abort_all();
                    break;
                };
                let Ok((rank, profile, js_url, sts, pf_time, res)) = joined else {
                    continue;
                };
                metrics.clients_tried = metrics.clients_tried.saturating_add(1);
                metrics.player_fetch += pf_time;
                match res {
                    Ok(mut resp) => {
                        prepare_client_response(
                            profile,
                            &mut resp,
                            is_premium,
                            has_gvs_pot,
                            has_player_pot,
                            started,
                            &mut metrics,
                        );
                        let direct = has_direct_raw(&resp, id);
                        let playable = direct || has_playable_raw(&resp, id);
                        if playable && !set.is_empty() {
                            let wait = if direct {
                                SECONDARY_GRACE
                            } else {
                                PRIMARY_WAIT
                            };
                            let target = tokio::time::Instant::now() + wait;
                            grace_deadline =
                                Some(grace_deadline.map_or(target, |cur| cur.min(target)));
                        }
                        results.push(BatchResult {
                            rank,
                            profile,
                            js_url,
                            sts,
                            response: resp,
                        });
                    }
                    Err(ClientError::TryLater) => {
                        set.abort_all();
                        for h in speculative_js {
                            h.abort();
                        }
                        return Err(ClientError::TryLater);
                    }
                    Err(ClientError::InvalidSession) if signed => {
                        set.abort_all();
                        for h in speculative_js {
                            h.abort();
                        }
                        return Err(ClientError::InvalidSession);
                    }
                    Err(err) => {
                        note_error(err, &mut saw_sign_in, &mut saw_age_gated);
                        last_error = Some(err);
                    }
                }
            }
            metrics.api_fetch += t_api.elapsed();

            // Solve any surviving initial watch formats (e.g. Web itag 18 / Premium / HLS) ONCE
            // against the watch page's own player URL before merging API responses.
            if web_ready
                && let Some(initial) = watch.player.as_mut()
                && let Err(err) = self
                    .solve_challenges_in_place(
                        initial,
                        watch_player_url.as_ref(),
                        watch.state.config.sts,
                        &mut metrics,
                    )
                    .await
            {
                last_error = Some(err);
            }

            // Merge in deterministic profile priority order and solve each response ONCE.
            results.sort_by_key(|item| item.rank);
            for BatchResult {
                profile,
                js_url,
                sts,
                response: mut resp,
                ..
            } in results
            {
                if let Some(u) = &js_url {
                    last_player_url = Some(u.clone());
                }
                let solver_url = js_url.as_ref().or(last_player_url.as_ref());
                if let Err(err) = self
                    .solve_challenges_in_place(&mut resp, solver_url, sts, &mut metrics)
                    .await
                {
                    last_error = Some(err);
                }
                self.handle_response_triggers(
                    profile,
                    &resp,
                    signed,
                    watch.made_for_kids,
                    &mut queue,
                    &mut scheduled,
                );
                note_playability(&resp, &mut saw_sign_in, &mut saw_age_gated);
                if !watch.state.config.supplement(&resp) && signed {
                    for h in speculative_js {
                        h.abort();
                    }
                    return Err(ClientError::InvalidSession);
                }
                let prefer_extra = !has_non_web_streams
                    && matches!(
                        profile,
                        ClientProfile::Tv | ClientProfile::TvDowngraded | ClientProfile::TvSamsung
                    );
                if matches!(
                    profile,
                    ClientProfile::Tv | ClientProfile::TvDowngraded | ClientProfile::TvSamsung
                ) && responses::has_usable_streams(&resp)
                {
                    has_non_web_streams = true;
                }
                watch.add(resp, prefer_extra);
            }
        } else if web_ready
            && let Some(initial) = watch.player.as_mut()
            && let Err(err) = self
                .solve_challenges_in_place(
                    initial,
                    watch_player_url.as_ref(),
                    watch.state.config.sts,
                    &mut metrics,
                )
                .await
        {
            last_error = Some(err);
        }

        for h in speculative_js {
            h.abort();
        }

        let mut ready = watch.has_playable_raw(id);
        let mut emergency_fallback = false;
        if !ready && queue.is_empty() && !custom_clients {
            emergency_fallback = true;
            for fallback in [
                ClientProfile::Tv,
                ClientProfile::TvSamsung,
                ClientProfile::WebSafari,
                ClientProfile::Web,
                ClientProfile::WebEmbedded,
                ClientProfile::AndroidVr,
            ] {
                if signed && !fallback.supports_cookies() {
                    continue;
                }
                enqueue(&mut queue, &mut scheduled, fallback);
            }
        }

        // Stage 2: Dynamic fallbacks (age-gated, made-for-kids, live, or exhausted defaults).
        while let Some(profile) = queue.pop_front() {
            if profile == ClientProfile::Web && web_ready {
                continue;
            }
            if signed && !profile.supports_cookies() {
                continue;
            }
            if profile == ClientProfile::WebEmbedded
                && !embedded_fetched
                && watch.state.config.encrypted_host_flags.is_none()
            {
                embedded_fetched = true;
                if let Ok(embed) = embed_url(id)
                    && let Ok(req) = self.http.get(embed).build()
                    && let Ok(embed_html) = self.fetch_youtube(req, MAX_PAGE, session).await
                    && let Some(embed_state) = login::parse(&embed_html)
                {
                    if watch.state.config.encrypted_host_flags.is_none() {
                        watch.state.config.encrypted_host_flags =
                            embed_state.config.encrypted_host_flags;
                    }
                    if watch.state.config.player_url.is_none() {
                        watch.state.config.player_url = embed_state.config.player_url;
                    }
                }
            }

            let t_api = Instant::now();
            let (profile_sts, profile_player_url, pf_time) =
                self.resolve_profile_sts(profile, &watch.state).await?;
            metrics.player_fetch += pf_time;

            let response = match self
                .player_for_profile(id, profile, &watch.state, profile_sts, session, ready)
                .await
            {
                Ok(mut resp) => {
                    metrics.clients_tried = metrics.clients_tried.saturating_add(1);
                    metrics.api_fetch += t_api.elapsed();
                    prepare_client_response(
                        profile,
                        &mut resp,
                        is_premium,
                        has_gvs_pot,
                        has_player_pot,
                        started,
                        &mut metrics,
                    );
                    if let Some(u) = &profile_player_url {
                        last_player_url = Some(u.clone());
                    }
                    let solver_url = profile_player_url.as_ref().or(last_player_url.as_ref());
                    if let Err(err) = self
                        .solve_challenges_in_place(&mut resp, solver_url, profile_sts, &mut metrics)
                        .await
                    {
                        last_error = Some(err);
                    }
                    resp
                }
                Err(ClientError::TryLater) => return Err(ClientError::TryLater),
                Err(ClientError::InvalidSession) if signed => {
                    return Err(ClientError::InvalidSession);
                }
                Err(err) => {
                    metrics.clients_tried = metrics.clients_tried.saturating_add(1);
                    metrics.api_fetch += t_api.elapsed();
                    note_error(err, &mut saw_sign_in, &mut saw_age_gated);
                    last_error = Some(err);
                    continue;
                }
            };

            self.handle_response_triggers(
                profile,
                &response,
                signed,
                watch.made_for_kids,
                &mut queue,
                &mut scheduled,
            );
            note_playability(&response, &mut saw_sign_in, &mut saw_age_gated);
            if !watch.state.config.supplement(&response) && signed {
                return Err(ClientError::InvalidSession);
            }
            let prefer_extra = !has_non_web_streams
                && matches!(
                    profile,
                    ClientProfile::Tv | ClientProfile::TvDowngraded | ClientProfile::TvSamsung
                );
            if matches!(
                profile,
                ClientProfile::Tv | ClientProfile::TvDowngraded | ClientProfile::TvSamsung
            ) && responses::has_usable_streams(&response)
            {
                has_non_web_streams = true;
            }
            watch.add(response, prefer_extra);
            ready = watch.has_playable_raw(id);
            if emergency_fallback && ready {
                break;
            }

            if !ready && queue.is_empty() && !custom_clients {
                emergency_fallback = true;
                for fallback in [
                    ClientProfile::Tv,
                    ClientProfile::TvSamsung,
                    ClientProfile::WebSafari,
                    ClientProfile::Web,
                    ClientProfile::WebEmbedded,
                    ClientProfile::AndroidVr,
                ] {
                    if signed && !fallback.supports_cookies() {
                        continue;
                    }
                    enqueue(&mut queue, &mut scheduled, fallback);
                }
            }
        }

        let fallback_auth_error = || {
            if saw_sign_in {
                Some(ClientError::Parse(Error::SignIn))
            } else if saw_age_gated {
                Some(ClientError::Parse(Error::AgeRestricted))
            } else {
                None
            }
        };

        let player = watch.player.ok_or_else(|| {
            fallback_auth_error()
                .or(last_error)
                .unwrap_or(ClientError::Parse(Error::InvalidData))
        })?;

        let info = match self
            .resolve_manifests(id, player, watch.data, started, &mut metrics)
            .await
        {
            Ok(info) => info,
            Err(
                err @ ClientError::Parse(
                    Error::NoDirectStreams | Error::Unavailable | Error::InvalidData,
                ),
            ) => {
                if let Some(auth_err) = fallback_auth_error() {
                    return Err(auth_err);
                }
                if err == ClientError::Parse(Error::NoDirectStreams) {
                    return Err(last_error.unwrap_or(err));
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        metrics.video_tracks =
            u16::try_from(info.streams.video.iter().filter(|v| !v.combined).count())
                .unwrap_or(u16::MAX);
        metrics.muxed_tracks =
            u16::try_from(info.streams.video.iter().filter(|v| v.combined).count())
                .unwrap_or(u16::MAX);
        metrics.audio_tracks = u16::try_from(info.streams.audio.len()).unwrap_or(u16::MAX);
        metrics.has_hls = info.streams.hls.is_some();
        metrics.has_dash = !info.streams.dash.is_empty() || info.streams.dash_url.is_some();
        metrics.total = started.elapsed();
        Ok((info, metrics))
    }

    fn handle_response_triggers(
        &self,
        profile: ClientProfile,
        response: &Value,
        signed: bool,
        made_for_kids: bool,
        queue: &mut VecDeque<ClientProfile>,
        scheduled: &mut HashSet<ClientProfile>,
    ) {
        let mut enqueue = |p: ClientProfile| {
            if scheduled.insert(p) {
                queue.push_back(p);
            }
        };
        let playability = responses::classify_playability(response);
        if responses::is_live_response(response) {
            if !signed {
                enqueue(ClientProfile::Android);
            } else {
                enqueue(ClientProfile::Mweb);
            }
        }
        match playability {
            Playability::AgeGated => {
                enqueue(ClientProfile::WebEmbedded);
                if signed {
                    enqueue(ClientProfile::WebCreator);
                }
            }
            Playability::GatedCommunity => {
                enqueue(ClientProfile::WebEmbedded);
            }
            Playability::Unplayable | Playability::Invalid
                if matches!(profile, ClientProfile::Visionos | ClientProfile::AndroidVr)
                    && made_for_kids =>
            {
                enqueue(ClientProfile::IosProducer);
                enqueue(ClientProfile::WebEmbedded);
            }
            _ => (),
        }
    }
}

struct PlayerFlightGuard {
    flight: PlayerFlight,
    url: Url,
}

impl Drop for PlayerFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.flight.0.lock()
            && let Some(notify) = map.remove(&self.url)
        {
            notify.notify_waiters();
        }
    }
}

pub fn format_stage(stage: SolveStage) -> &'static str {
    match stage {
        SolveStage::ResultCache => "result cache",
        SolveStage::CompiledCache => "warm cache",
        SolveStage::DiskCache => "disk cache",
        SolveStage::Preprocessed => "cold preprocess",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "abcdefghijk";
    const GUEST: &str =
        r#"<script>ytcfg.set({"LOGGED_IN":false,"INNERTUBE_API_KEY":"pubKey"});</script>"#;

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
        let mut client = YoutubeClient::with_options(ClientOptions::default()).unwrap();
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
            "videoDetails": {"videoId": ID, "title": "Sample Video"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "formats": [{
                    "mimeType": "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"",
                    "height": 360,
                    "url": "https://cdn.googlevideo.com/videoplayback?itag=18",
                    "itag": 18
                }]
            }
        })
    }

    #[tokio::test]
    async fn age_gated_watch_falls_back_to_web_embedded() {
        let gated = json!({
            "videoDetails": {"videoId": ID, "title": "Restricted"},
            "playabilityStatus": {
                "status": "LOGIN_REQUIRED",
                "reason": "Sign in to confirm your age"
            }
        });
        let watch_html = format!("{GUEST}<script>var ytInitialPlayerResponse = {gated};</script>");
        let embed_html = r#"<script>ytcfg.set({"WEB_PLAYER_CONTEXT_CONFIGS":{"WEB_PLAYER_CONTEXT_CONFIG_ID_EMBEDDED_PLAYER":{"encryptedHostFlags":"EHF"}}});</script>"#;
        let (client, script) = mock([
            watch_html,
            gated.to_string(),
            gated.to_string(),
            embed_html.to_owned(),
            sample().to_string(),
        ]);
        let (info, metrics) = client.video_for_playback(ID, None).await.unwrap();
        assert_eq!(info.details.title, "Restricted");
        assert_eq!(info.streams.video[0].track.itag, 18);
        assert!(metrics.clients_tried >= 3);
        let log = script.lock().unwrap();
        assert!(log.requests.iter().any(|r| {
            r.headers()
                .get("X-YouTube-Client-Name")
                .and_then(|v| v.to_str().ok())
                == Some("56")
        }));
    }

    #[tokio::test]
    async fn live_video_triggers_android_fallback_for_hls() {
        let live_watch = json!({
            "videoDetails": {"videoId": ID, "title": "Live Stream", "isLive": true, "isLiveContent": true},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {}
        });
        let mut live_hls = live_watch.clone();
        live_hls["streamingData"]["hlsManifestUrl"] =
            json!("https://manifest.googlevideo.com/api/manifest/hls_variant/id/live/index.m3u8");
        let watch_html =
            format!("{GUEST}<script>var ytInitialPlayerResponse = {live_watch};</script>");
        let (client, script) = mock([
            watch_html,
            live_watch.to_string(),
            live_watch.to_string(),
            live_hls.to_string(),
        ]);
        let (info, _) = client.video_for_playback(ID, None).await.unwrap();
        assert!(info.details.is_live);
        assert!(info.streams.hls.is_some());
        let log = script.lock().unwrap();
        assert!(log.requests.iter().any(|r| {
            r.headers()
                .get("X-YouTube-Client-Name")
                .and_then(|v| v.to_str().ok())
                == Some("3")
        }));
    }

    #[tokio::test]
    async fn signed_session_solves_n_once_and_skips_web_missing_pot_formats() {
        let dir = tempfile::tempdir().unwrap();
        let player_path = "/s/player/e03ac44d/player_es6_tcl.vflset/en_US/base.js";
        let player_url = format!("https://www.youtube.com{player_path}");
        // Non-idempotent solver: double-solving would produce "s_s_..." instead of "s_...".
        let mock_preprocessed = r#"
_result.n = (input) => "s_" + input;
_result.sig = (input) => "sig_" + input;
"#;
        let cache_solver = ChallengeSolver::with_disk_cache(dir.path().to_owned());
        cache_solver.seed_test_player(&player_url, Some(20802001), mock_preprocessed);

        let web_watch = json!({
            "responseContext": {"mainAppWebResponseContext": {"loggedOut": false}},
            "videoDetails": {"videoId": ID, "title": "Signed Video"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "formats": [{
                    "mimeType": "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"",
                    "height": 360,
                    "url": "https://cdn.googlevideo.com/videoplayback?itag=18&n=web18N",
                    "itag": 18
                }],
                "adaptiveFormats": [{
                    "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                    "height": 1080,
                    "qualityLabel": "1080p Premium",
                    "url": "https://cdn.googlevideo.com/videoplayback?itag=356&n=webPotBlocked",
                    "itag": 356
                }]
            }
        });
        let tv_resp = json!({
            "responseContext": {"mainAppWebResponseContext": {"loggedOut": false}},
            "videoDetails": {"videoId": ID, "title": "Signed Video"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                        "height": 1080,
                        "url": "https://cdn.googlevideo.com/videoplayback?itag=137&n=tv1080N",
                        "itag": 137
                    },
                    {
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "url": "https://cdn.googlevideo.com/videoplayback?itag=140&n=tvAudioN",
                        "itag": 140
                    }
                ]
            }
        });
        let watch_html = format!(
            r#"<script>ytcfg.set({{"LOGGED_IN":true,"INNERTUBE_API_KEY":"pubKey","STS":20802001,"PLAYER_JS_URL":"{player_path}"}});</script><script>var ytInitialPlayerResponse = {web_watch};</script>"#
        );
        let mut client =
            YoutubeClient::with_shared_solver(ClientOptions::default(), cache_solver).unwrap();
        let script = Arc::new(Mutex::new(Script {
            replies: [watch_html, tv_resp.to_string()]
                .into_iter()
                .map(|text| (StatusCode::OK, text))
                .collect(),
            requests: vec![],
        }));
        client.responses = Some(script);

        let (info, metrics) = client
            .video_for_playback(ID, Some("LOGIN_INFO=a; SAPISID=b"))
            .await
            .unwrap();
        assert_eq!(metrics.clients_tried, 1);
        let v1080 = info
            .streams
            .video
            .iter()
            .find(|v| v.track.itag == 137)
            .unwrap();
        // Must NOT leak Web's PO-token-blocked 1080p Premium format on a non-Premium account!
        assert!(info.streams.video.iter().all(|v| v.track.itag != 356));
        // Must come from TvDowngraded (not Web's PO-token-blocked 1080p) and be solved ONCE!
        assert!(
            v1080.track.url.as_str().contains("n=s_tv1080N"),
            "unexpected 1080p url: {}",
            v1080.track.url
        );
        assert!(!v1080.track.url.as_str().contains("s_s_"));
        assert_eq!(v1080.track.user_agent.as_deref(), Some(BROWSER_USER_AGENT));
        let v360 = info
            .streams
            .video
            .iter()
            .find(|v| v.track.itag == 18)
            .unwrap();
        assert!(
            v360.track.url.as_str().contains("n=s_web18N"),
            "unexpected 360p url: {}",
            v360.track.url
        );
        assert_eq!(
            v360.track.user_agent.as_deref(),
            Some(ClientProfile::Web.media_user_agent())
        );
        assert!(
            info.streams.audio[0]
                .track
                .url
                .as_str()
                .contains("n=s_tvAudioN")
        );
    }

    #[tokio::test]
    async fn empty_ok_and_unplayable_fallbacks_never_mask_sign_in_required() {
        // Watch HTML says OK (with Web formats cleared in guest mode), Stage 1 clients say
        // LOGIN_REQUIRED, and fallback clients return either ERROR/UNPLAYABLE or OK with
        // only PO-token-stripped adaptiveFormats. Must surface SignIn, not NoDirectStreams.
        let watch_ok = json!({
            "videoDetails": {"videoId": ID, "title": "Bot Checked"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [{
                    "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                    "height": 1080,
                    "url": "https://cdn.googlevideo.com/videoplayback?itag=137",
                    "itag": 137
                }]
            }
        });
        let login_req = json!({
            "playabilityStatus": {
                "status": "LOGIN_REQUIRED",
                "reason": "Sign in to confirm you’re not a bot"
            }
        });
        let unavail = json!({
            "playabilityStatus": {"status": "ERROR", "reason": "This video is unavailable"}
        });
        let pot_only_ok = json!({
            "videoDetails": {"videoId": ID, "title": "Bot Checked"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [{
                    "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                    "height": 1080,
                    "url": "https://cdn.googlevideo.com/videoplayback?itag=137",
                    "itag": 137
                }]
            }
        });
        let watch_html =
            format!("{GUEST}<script>var ytInitialPlayerResponse = {watch_ok};</script>");
        let embed_html = r#"<script>ytcfg.set({"LOGGED_IN":false});</script>"#;
        let (client, _) = mock([
            watch_html,
            login_req.to_string(),
            unavail.to_string(),
            login_req.to_string(),
            pot_only_ok.to_string(),
            pot_only_ok.to_string(),
            embed_html.to_owned(),
            unavail.to_string(),
            pot_only_ok.to_string(),
        ]);
        assert_eq!(
            client.video_for_playback(ID, None).await.unwrap_err(),
            ClientError::Parse(Error::SignIn)
        );
    }

    #[tokio::test]
    async fn members_only_and_private_unplayable_responses_require_sign_in() {
        for response in [
            json!({
                "playabilityStatus": {
                    "status": "UNPLAYABLE",
                    "reason": "Join this channel to get access to members-only content."
                }
            }),
            json!({
                "playabilityStatus": {
                    "status": "ERROR",
                    "errorScreen": {
                        "playerErrorMessageRenderer": {
                            "reason": {"simpleText": "Private video"},
                            "subreason": {"simpleText": "Sign in if you've been granted access to this video"}
                        }
                    }
                }
            }),
        ] {
            let watch_html =
                format!("{GUEST}<script>var ytInitialPlayerResponse = {response};</script>");
            let embed_html = r#"<script>ytcfg.set({"LOGGED_IN":false});</script>"#;
            let unavail = json!({"playabilityStatus": {"status": "UNPLAYABLE"}});
            let (client, _) = mock([
                watch_html,
                unavail.to_string(),
                unavail.to_string(),
                unavail.to_string(),
                unavail.to_string(),
                unavail.to_string(),
                embed_html.to_owned(),
                unavail.to_string(),
                unavail.to_string(),
            ]);
            assert_eq!(
                client.video_for_playback(ID, None).await.unwrap_err(),
                ClientError::Parse(Error::SignIn)
            );
        }
    }

    #[tokio::test]
    async fn drm_only_primary_client_triggers_fallback_clients() {
        let drm_resp = json!({
            "responseContext": {"mainAppWebResponseContext": {"loggedOut": false}},
            "videoDetails": {"videoId": ID, "title": "DRM on TV"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [{
                    "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                    "height": 1080,
                    "drmFamilies": ["WIDEVINE"],
                    "url": "https://cdn.googlevideo.com/videoplayback?itag=137",
                    "itag": 137
                }]
            }
        });
        let web_empty = json!({
            "responseContext": {"mainAppWebResponseContext": {"loggedOut": false}},
            "videoDetails": {"videoId": ID, "title": "DRM on TV"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [{
                    "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                    "height": 1080,
                    "qualityLabel": "1080p Premium",
                    "url": "https://cdn.googlevideo.com/videoplayback?itag=356",
                    "itag": 356
                }]
            }
        });
        let tv_ok = json!({
            "responseContext": {"mainAppWebResponseContext": {"loggedOut": false}},
            "videoDetails": {"videoId": ID, "title": "DRM on TV"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "formats": [{
                    "mimeType": "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"",
                    "height": 720,
                    "url": "https://cdn.googlevideo.com/videoplayback?itag=22",
                    "itag": 22
                }]
            }
        });
        let watch_html = format!(
            r#"<script>ytcfg.set({{"LOGGED_IN":true,"INNERTUBE_API_KEY":"pubKey"}});</script><script>var ytInitialPlayerResponse = {web_empty};</script><script>window.ytplayer.config={{args:{{raw_player_response:window.ytplayer.bootstrapPlayerResponse}}}};</script>"#
        );
        let (client, _) = mock([watch_html, drm_resp.to_string(), tv_ok.to_string()]);
        let (info, metrics) = client
            .video_for_playback(ID, Some("LOGIN_INFO=a; SAPISID=b"))
            .await
            .unwrap();
        // Watch page parsed cleanly (web_ready=true), TvDowngraded returned DRM-only (ready=false),
        // Stage 2 emergency fallback ran Tv (client #2) and stopped immediately once playable!
        assert_eq!(metrics.clients_tried, 2);
        assert_eq!(info.streams.video[0].track.itag, 22);
    }

    #[tokio::test]
    async fn tv_samsung_uses_5digit_tv_player_and_fallback_keeps_multiple_client_urls() {
        let dir = tempfile::tempdir().unwrap();
        let watch_path = "/s/player/e03ac44d/player_es6_tcl.vflset/en_US/base.js";
        let watch_url = format!("https://www.youtube.com{watch_path}");
        let tv_v5_url =
            "https://www.youtube.com/s/player/e03ac44d/tv-player-ias.vflset/tv-player-ias.js";
        let solver = ChallengeSolver::with_disk_cache(dir.path().to_owned());
        solver.seed_test_player(
            &watch_url,
            Some(20802001),
            r#"_result.n = (s) => "v8_" + s; _result.sig = (s) => "sig8_" + s;"#,
        );
        solver.seed_test_player(
            tv_v5_url,
            Some(20802),
            r#"_result.n = (s) => "v5_" + s; _result.sig = (s) => "sig5_" + s;"#,
        );

        let watch_resp = json!({
            "responseContext": {"mainAppWebResponseContext": {"loggedOut": false}},
            "videoDetails": {"videoId": ID, "title": "Fallback Test"},
            "playabilityStatus": {"status": "OK"},
            "streamingData": {}
        });
        let make_resp = |tag: &str, with_ad: bool| {
            let mut v = json!({
                "responseContext": {"mainAppWebResponseContext": {"loggedOut": false}},
                "videoDetails": {"videoId": ID, "title": "Fallback Test"},
                "playabilityStatus": {"status": "OK"},
                "streamingData": {
                    "adaptiveFormats": [
                        {
                            "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                            "height": 1080,
                            "url": format!("https://cdn.googlevideo.com/videoplayback?itag=137&c={tag}&n={tag}N"),
                            "itag": 137
                        },
                        {
                            "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                            "url": format!("https://cdn.googlevideo.com/videoplayback?itag=140&c={tag}&n={tag}A"),
                            "itag": 140
                        }
                    ]
                }
            });
            if with_ad {
                v["adPlacements"] = json!([{
                    "adPlacementRenderer": {
                        "config": {"adPlacementConfig": {"kind": "AD_PLACEMENT_KIND_START"}},
                        "renderer": {"instreamVideoAdRenderer": {"skipOffsetMilliseconds": 5000}}
                    }
                }]);
            }
            v
        };
        let watch_html = format!(
            r#"<script>ytcfg.set({{"LOGGED_IN":true,"INNERTUBE_API_KEY":"pubKey","STS":20802001,"PLAYER_JS_URL":"{watch_path}"}});</script><script>var ytInitialPlayerResponse = {watch_resp};</script>"#
        );
        let mut client =
            YoutubeClient::with_shared_solver(ClientOptions::default(), solver).unwrap();
        let script = Arc::new(Mutex::new(Script {
            replies: [
                watch_html,
                make_resp("samsung", true).to_string(),
                make_resp("tv", false).to_string(),
                json!({
                    "responseContext": {"mainAppWebResponseContext": {"loggedOut": false}},
                    "videoDetails": {"videoId": ID, "title": "Fallback Test"},
                    "playabilityStatus": {"status": "OK"},
                    "streamingData": {
                        "hlsManifestUrl": "https://manifest.googlevideo.com/api/manifest/hls_variant/n/hlsN/index.m3u8"
                    }
                })
                .to_string(),
            ]
            .into_iter()
            .map(|text| (StatusCode::OK, text))
            .collect(),
            requests: vec![],
        }));
        client.responses = Some(script.clone());

        let (info, metrics) = client
            .video_for_playback_fallback(ID, Some("LOGIN_INFO=a; SAPISID=b"))
            .await
            .unwrap();
        assert_eq!(metrics.clients_tried, 3);
        assert_eq!(metrics.ad_wait, Duration::from_secs(5));
        assert_eq!(metrics.video_tracks, 2);
        assert_eq!(metrics.audio_tracks, 2);
        assert!(metrics.has_hls);
        // TvSamsung stays ahead of Tv and uses its 5-digit STS player (v5_...), while Tv keeps
        // its own 1080p URL (v8_...) as an alternate candidate rather than being deduped away.
        assert!(
            info.streams.video[0]
                .track
                .url
                .as_str()
                .contains("n=v5_samsungN")
        );
        assert!(info.streams.video[0].track.available_at.is_some());
        assert!(
            info.streams.video[1]
                .track
                .url
                .as_str()
                .contains("n=v8_tvN")
        );
        assert!(info.streams.video[1].track.available_at.is_none());
        assert!(
            info.streams
                .hls
                .as_ref()
                .unwrap()
                .as_str()
                .contains("/n/v8_hlsN/")
        );
        // Verify TvSamsung API request sent 5-digit STS 20802 while Tv sent 8-digit STS 20802001.
        let log = script.lock().unwrap();
        let sts_values: Vec<u64> = log
            .requests
            .iter()
            .filter_map(|req| {
                let body: Value = serde_json::from_slice(req.body()?.as_bytes()?).ok()?;
                body.pointer("/playbackContext/contentPlaybackContext/signatureTimestamp")?
                    .as_u64()
            })
            .collect();
        assert!(sts_values.contains(&20802), "sts_values={sts_values:?}");
        assert!(sts_values.contains(&20802001), "sts_values={sts_values:?}");
    }

    #[test]
    fn rejects_invalid_cookie_headers() {
        assert!(session_header("").is_err());
        assert!(session_header("bad_cookie_without_eq").is_err());
        assert!(session_header("a=b\nc=d").is_err());
        assert!(session_header("SID=abc; SAPISID=xyz").is_ok());
    }

    #[tokio::test]
    #[ignore = "live public YouTube extraction and warm-cache benchmark"]
    async fn live_benchmark() {
        let dir = tempfile::tempdir().unwrap();
        let options = ClientOptions {
            player_cache_dir: Some(dir.path().to_owned()),
            ..Default::default()
        };
        let client = YoutubeClient::with_options(options.clone()).unwrap();

        let (info1, m1) = client
            .video_for_playback("aqz-KE-bpKQ", None)
            .await
            .unwrap();
        assert!(!info1.streams.video.is_empty());
        assert!(!info1.streams.audio.is_empty());
        eprintln!(
            "RUN1 (cold)   title={:?} video={} audio={} hls={} metrics={m1:?}",
            info1.details.title,
            info1.streams.video.len(),
            info1.streams.audio.len(),
            info1.streams.hls.is_some(),
        );
        // Verify a resolved stream URL actually returns media bytes (not 403).
        let probe = client
            .media_http
            .get(info1.streams.video[0].track.url.clone())
            .header(USER_AGENT, AGENT)
            .header(reqwest::header::RANGE, "bytes=0-16383")
            .send()
            .await
            .unwrap();
        eprintln!(
            "RUN1 media probe status={} len={:?}",
            probe.status(),
            probe.content_length()
        );
        assert!(probe.status().is_success(), "status={}", probe.status());

        // Second different video on the same warm client (compiled JS + open HTTP/2 pool).
        let (info2, m2) = client
            .video_for_playback("jNQXAC9IVRw", None)
            .await
            .unwrap();
        assert!(!info2.streams.video.is_empty());
        eprintln!(
            "RUN2 (warm)   title={:?} video={} audio={} metrics={m2:?}",
            info2.details.title,
            info2.streams.video.len(),
            info2.streams.audio.len(),
        );

        // Simulated app restart: new client reading disk cache + warm() on link dialog open.
        let client2 = YoutubeClient::with_options(options).unwrap();
        client2.warm();
        tokio::time::sleep(Duration::from_millis(400)).await;
        let (info3, m3) = client2
            .video_for_playback("aqz-KE-bpKQ", None)
            .await
            .unwrap();
        assert!(!info3.streams.video.is_empty());
        eprintln!(
            "RUN3 (disk+warm) title={:?} video={} audio={} metrics={m3:?}",
            info3.details.title,
            info3.streams.video.len(),
            info3.streams.audio.len(),
        );
    }
}
