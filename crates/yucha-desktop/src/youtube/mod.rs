// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Resolve only canonical YouTube videos. Keep upstream URLs private.

mod auth;
pub(crate) mod browser;
mod captions;
mod formats;
mod relay;

pub use captions::{Caption, CaptionFile, CaptionJob};
pub use yucha_youtube::Chapter;
pub(crate) use yucha_youtube::{hls, segments};

use formats::Formats;
use reqwest::{Client, ClientBuilder};
use std::{
    collections::VecDeque,
    os::unix::fs::MetadataExt,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use syncplay_client::{Proxy, ProxyKind};
use tokio::{runtime::Runtime, sync::watch, task::JoinHandle, time::timeout};
use url::Url;
use yucha_core::playlist::video_url;
use yucha_youtube::{ClientOptions, YoutubeClient, challenge::ChallengeSolver};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    InvalidUrl,
    Proxy,
    Unavailable,
    LoginRequired,
    Verification,
    Network,
    Blocked,
    TryLater,
    Player,
    Profile,
    Cookies,
    Playback,
    MediaDenied,
    Timeout,
}

#[derive(Clone)]
pub struct Language {
    pub key: String,
    pub label: String,
    damaged: bool,
}

#[derive(Clone)]
pub struct Stream {
    pub video_id: String,
    pub chapters: Vec<Chapter>,
    pub duration: Option<Duration>,
    pub title: String,
    pub height: u16,
    pub fps: u16,
    pub qualities: Vec<u16>,
    pub audio: Vec<Language>,
    pub selected: usize,
    pub captions: Vec<Caption>,
    valid_until: Option<Instant>,
    relay: Arc<relay::Relay>,
}

impl Stream {
    #[cfg(test)]
    pub fn failed(&self) -> bool {
        self.failure().is_some()
    }

    pub fn failure(&self) -> Option<Error> {
        self.relay.failure()
    }

    pub fn recovery(&self) -> Mode {
        Mode::Recover(self.relay.recovery())
    }

    pub(crate) fn source(&self) -> &str {
        &self.relay.source
    }
}

pub(crate) fn self_test() -> bool {
    yucha_youtube::self_test()
}

#[derive(Clone, PartialEq, Eq)]
struct Request {
    watch: String,
    proxy: Option<Url>,
    session: Option<browser::Session>,
}

pub(crate) fn route(settings: Proxy) -> Result<Url, Error> {
    let protocol = match settings.kind {
        ProxyKind::Http => "http",
        ProxyKind::Https => "https",
        ProxyKind::Socks5 => "socks5h",
        ProxyKind::Blocked => return Err(Error::Proxy),
    };
    let host = settings.host.trim();
    if settings.port == 0 || host.is_empty() || host.contains(['/', '?', '#', '@', '\\']) {
        return Err(Error::Proxy);
    }
    let host = if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
        format!("[{ip}]")
    } else {
        host.to_owned()
    };
    let mut url =
        Url::parse(&format!("{protocol}://{host}:{}", settings.port)).map_err(|_| Error::Proxy)?;
    if !settings.username.is_empty() || !settings.password.is_empty() {
        url.set_username(&settings.username)
            .map_err(|_| Error::Proxy)?;
        url.set_password(Some(&settings.password))
            .map_err(|_| Error::Proxy)?;
    }
    Ok(url)
}

fn client(proxy: Option<&Url>) -> Result<ClientBuilder, Error> {
    let mut builder = Client::builder()
        .no_proxy()
        .https_only(true)
        .tcp_nodelay(true)
        .http2_adaptive_window(true)
        .connect_timeout(Duration::from_secs(6))
        .read_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(proxy) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(proxy.clone()).map_err(|_| Error::Proxy)?);
    } else {
        // Keep metadata and both tracks on the same address family, as in v0.18.1.
        builder = builder.local_address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    }
    Ok(builder)
}

// File identity and timestamps only. Cached URLs must not survive a replaced cookie export.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stamp {
    Profile,
    Export {
        dev: u64,
        ino: u64,
        len: u64,
        changed: (i64, i64),
    },
}

impl Request {
    fn stamp(&self) -> Option<Stamp> {
        let Some(browser::Session::Imported(path)) = &self.session else {
            return Some(Stamp::Profile);
        };
        if !browser::valid_path(path) {
            return None;
        }
        let file = path.symlink_metadata().ok()?;
        (file.is_file() && file.len() <= browser::MAX_FILE).then(|| Stamp::Export {
            dev: file.dev(),
            ino: file.ino(),
            len: file.len(),
            changed: (file.ctime(), file.ctime_nsec()),
        })
    }
}

struct Cached {
    stamp: Stamp,
    request: Request,
    formats: Arc<Formats>,
    created: Instant,
}

impl Cached {
    fn reusable(&self) -> bool {
        self.created.elapsed() < LIFETIME && self.formats.reusable()
    }
}

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(40);
const MAX_CACHED: usize = 64;
const LIFETIME: Duration = Duration::from_secs(30 * 60);

// A checked login can be used once to reopen the exact video that prompted it.
pub struct Verified {
    pub session: browser::Session,
    proxy: Option<Url>,
    cookies: String,
}

impl Verified {
    pub fn save(&mut self) -> std::io::Result<bool> {
        self.session = self.session.import(&self.cookies)?;
        Ok(auth::account(&self.cookies))
    }

    #[cfg(test)]
    pub(crate) fn fixture(session: browser::Session) -> Self {
        Self {
            session,
            proxy: None,
            cookies: String::new(),
        }
    }
}

struct MediaConnection {
    proxy: Option<Url>,
    client: Client,
}

struct ExtractorConnection {
    proxy: Option<Url>,
    client: YoutubeClient,
}

#[derive(Clone)]
struct Cache {
    solver: ChallengeSolver,
    trace: crate::diagnostics::Trace,
    extractor: Arc<Mutex<Option<ExtractorConnection>>>,
    media: Arc<Mutex<Option<MediaConnection>>>,
    entries: Arc<Mutex<VecDeque<Cached>>>,
}

impl Default for Cache {
    fn default() -> Self {
        let solver = match player_cache_dir() {
            Some(dir) => ChallengeSolver::with_disk_cache(dir),
            None => ChallengeSolver::new(),
        };
        Self {
            solver,
            trace: crate::diagnostics::Trace::default(),
            extractor: Arc::new(Mutex::new(None)),
            media: Arc::new(Mutex::new(None)),
            entries: Arc::new(Mutex::new(VecDeque::new())),
        }
    }
}

fn player_cache_dir() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        crate::CHANNEL
            .cache_dir()
            .ok()
            .map(|dir| dir.join("youtube").join("players"))
    }
}

impl Cache {
    // Reuse HTTP/2 connections and player JS cache per route. Cookies are passed per call.
    fn extractor(&self, proxy: &Option<Url>) -> Result<YoutubeClient, Error> {
        let mut current = self.extractor.lock().map_err(|_| Error::Network)?;
        if let Some(conn) = current.as_ref()
            && conn.proxy == *proxy
        {
            return Ok(conn.client.clone());
        }
        let options = ClientOptions {
            proxy: proxy.clone(),
            ..Default::default()
        };
        let client = YoutubeClient::with_shared_solver(options, self.solver.clone())
            .map_err(|e| formats::client_error(e, false))?;
        *current = Some(ExtractorConnection {
            proxy: proxy.clone(),
            client: client.clone(),
        });
        Ok(client)
    }

    // Reuse idle media connections on this route. Never store account headers here.
    fn media(&self, proxy: &Option<Url>) -> Result<Client, Error> {
        let mut current = self.media.lock().map_err(|_| Error::Network)?;
        if let Some(media) = current.as_ref()
            && media.proxy == *proxy
        {
            return Ok(media.client.clone());
        }
        let client = client(proxy.as_ref())?
            .referer(false)
            .redirect(relay::media_redirects())
            .build()
            .map_err(|_| Error::Unavailable)?;
        *current = Some(MediaConnection {
            proxy: proxy.clone(),
            client: client.clone(),
        });
        Ok(client)
    }

    fn get(&self, request: &Request) -> Option<Arc<Formats>> {
        let stamp = request.stamp()?;
        let mut entries = self.entries.lock().ok()?;
        entries.retain(Cached::reusable);
        let index = entries.iter().position(|entry| entry.request == *request)?;
        let hit = entries.remove(index)?;
        if hit.stamp != stamp {
            return None;
        }
        let formats = hit.formats.clone();
        entries.push_back(hit);
        Some(formats)
    }

    fn remove(&self, request: &Request) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|entry| entry.request != *request);
        }
    }

    fn remove_if_current(&self, request: &Request, formats: &Arc<Formats>) {
        if let Ok(mut entries) = self.entries.lock() {
            entries
                .retain(|entry| entry.request != *request || !Arc::ptr_eq(&entry.formats, formats));
        }
    }

    fn insert(&self, request: Request, stamp: Stamp, formats: Arc<Formats>) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|entry| entry.request != request && entry.reusable());
            if !formats.reusable() {
                return;
            }
            // Expanded playlists can hold thousands of URLs. Keep only the most recent ones.
            let max_expanded = 3 - usize::from(formats.expanded_manifest());
            while entries
                .iter()
                .filter(|e| e.formats.expanded_manifest())
                .count()
                > max_expanded
                && let Some(i) = entries.iter().position(|e| e.formats.expanded_manifest())
            {
                entries.remove(i);
            }
            if entries.len() == MAX_CACHED {
                entries.pop_front();
            }
            entries.push_back(Cached {
                request,
                stamp,
                formats,
                created: Instant::now(),
            });
        }
    }
}

pub enum Mode {
    Play,
    Switch,
    Prepare,
    Recover(relay::Recovery),
    AfterLogin(String),
}

type Progress = Option<Result<String, Error>>;

struct Preparation {
    stamp: Option<Stamp>,
    request: Request,
    height: u16,
    started: Instant,
    title: watch::Receiver<Progress>,
    retry_at: Option<Instant>,
    retries: usize,
    task: JoinHandle<Result<Stream, Error>>,
}

impl Preparation {
    fn fresh(&self, valid_until: Option<Instant>) -> bool {
        let now = Instant::now();
        now.duration_since(self.started) < LIFETIME && valid_until.is_none_or(|until| now < until)
    }

    fn matches(&self, request: &Request, height: u16) -> bool {
        self.request == *request
            && self.height == height
            && self.fresh(None)
            && self.stamp == request.stamp()
    }

    fn poll_title(&mut self, now: Instant) -> Option<String> {
        let event = self.title.borrow_and_update();
        if !event.has_changed() {
            return None;
        }
        match event.clone()? {
            Ok(title) => Some(title),
            Err(Error::Network | Error::Timeout | Error::Playback | Error::Player) => {
                if let Some(delay) = [10, 30].get(self.retries) {
                    self.retry_at = Some(now + Duration::from_secs(*delay));
                }
                None
            }
            Err(_) => None,
        }
    }

    async fn take_ready(mut self) -> Result<Option<Stream>, Error> {
        // Reuse a finished stream or take over as soon as its metadata is cached.
        let result = tokio::select! {
            biased;
            result = &mut self.task => result.ok(),
            event = self.title.wait_for(Option::is_some) => match event.as_deref() {
                Ok(Some(Err(error))) => Some(Err(*error)),
                _ => None,
            },
        };
        let result = result.map(|r| {
            r.and_then(|stream| match stream.failure() {
                Some(error) => Err(error),
                None => Ok(stream),
            })
        });
        match result {
            // A finished relay can outlive its cached URLs while the previous item plays.
            Some(Ok(stream)) if self.fresh(stream.valid_until) => Ok(Some(stream)),
            Some(Err(
                error @ (Error::TryLater
                | Error::Blocked
                | Error::LoginRequired
                | Error::Verification
                | Error::MediaDenied),
            )) => Err(error),
            _ => Ok(None),
        }
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Job {
    handle: JoinHandle<()>,
    receiver: mpsc::Receiver<Result<Stream, Error>>,
}

pub struct Resolver {
    ctx: egui::Context,
    runtime: Option<Runtime>,
    job: Option<Job>,
    next: Option<Preparation>,
    extra: Option<Preparation>,
    queued: VecDeque<String>,
    cache: Cache,
}

impl Resolver {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            ctx: ctx.clone(),
            runtime: None,
            job: None,
            next: None,
            extra: None,
            queued: VecDeque::new(),
            cache: Cache::default(),
        }
    }

    fn runtime(&mut self) -> Result<&Runtime, Error> {
        if self.runtime.is_none() {
            self.runtime = Some(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("yucha-youtube")
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Unavailable)?,
            );
        }
        self.runtime.as_ref().ok_or(Error::Unavailable)
    }

    pub fn check_profile(
        &mut self,
        session: browser::Session,
        proxy: Option<Proxy>,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<Verified, Error>>, Error> {
        let proxy = proxy.map(route).transpose()?;
        let (mut sender, receiver) = tokio::sync::oneshot::channel();
        let ctx = self.ctx.clone();
        self.runtime()?.spawn(async move {
            tokio::select! {
                _ = sender.closed() => (),
                result = timeout(Duration::from_secs(30), auth::cookies(&session)) => {
                    let _ = sender.send(result.unwrap_or(Err(Error::Timeout)).map(|cookies| Verified { session, proxy, cookies }));
                    ctx.request_repaint();
                }
            }
        });
        Ok(receiver)
    }

    pub fn trace(&self) -> &crate::diagnostics::Trace {
        &self.cache.trace
    }

    /// Pre-warm the embedded QuickJS-NG worker and cached player script without
    /// making any network request or touching cookies or proxy settings.
    pub fn warm_link(&mut self, _height: u16) {
        let solver = self.cache.solver.clone();
        if let Ok(runtime) = self.runtime() {
            runtime.spawn_blocking(move || solver.warm());
        }
    }

    pub fn enqueue(&mut self, watch: &str) {
        if let Some(url) = video_url(watch)
            && !self.queued.contains(&url)
        {
            self.queued.push_back(url);
        }
    }

    pub fn has_queue(&self) -> bool {
        self.extra.is_some() || !self.queued.is_empty()
    }

    // Keep a warm relay for the next video. Other locally added links share the
    // metadata cache; release their media buffers as each lookup completes.
    pub fn prepare_added(
        &mut self,
        height: u16,
        proxy: Option<Proxy>,
        session: Option<browser::Session>,
        local: impl Fn(&str) -> bool,
    ) -> Option<(String, String)> {
        let proxy = proxy.map(route).transpose().ok()?;
        let mut update = None;
        if let Some(extra) = &mut self.extra {
            let watch = extra.request.watch.clone();
            if local(&watch)
                && extra.matches(
                    &Request {
                        watch: watch.clone(),
                        proxy: proxy.clone(),
                        session: session.clone(),
                    },
                    height,
                )
            {
                let finished = extra.task.is_finished();
                update = extra.poll_title(Instant::now()).map(|title| (watch, title));
                if !finished {
                    return update;
                }
            }
            self.extra = None;
        }
        if self.pending() && self.next.as_ref().is_some_and(|p| !p.task.is_finished()) {
            return update;
        }
        while let Some(watch) = self.queued.pop_front() {
            if local(&watch) {
                self.extra = self
                    .prepare(
                        Request {
                            watch,
                            proxy,
                            session,
                        },
                        height,
                        0,
                    )
                    .ok();
                break;
            }
        }
        update
    }

    pub fn prepare_next(
        &mut self,
        watch: &str,
        height: u16,
        proxy: Option<Proxy>,
        session: Option<browser::Session>,
    ) -> Result<Option<String>, Error> {
        let watch = video_url(watch).ok_or(Error::InvalidUrl)?;
        let proxy = proxy.map(route).transpose()?;
        self.queued.retain(|url| url != &watch);
        let request = Request {
            watch,
            proxy,
            session,
        };
        if self
            .extra
            .as_ref()
            .is_some_and(|p| p.matches(&request, height))
        {
            self.next = self.extra.take();
        }
        let mut retries = 0;
        if let Some(next) = self.next.as_mut()
            && next.matches(&request, height)
        {
            let now = Instant::now();
            let title = next.poll_title(now);
            if next.retry_at.is_none_or(|when| now < when) {
                return Ok(title);
            }
            retries = next.retries + 1;
        }
        self.next = None;
        self.next = Some(self.prepare(request, height, retries)?);
        Ok(None)
    }

    fn prepare(
        &mut self,
        request: Request,
        height: u16,
        retries: usize,
    ) -> Result<Preparation, Error> {
        let stamp = request.stamp();
        let background = request.clone();
        let cache = self.cache.clone();
        let (sender, title) = watch::channel(None);
        let ctx = self.ctx.clone();
        let task = self.runtime()?.spawn(async move {
            cache.trace.record("YouTube prefetch started");
            let result = timeout(
                RESOLVE_TIMEOUT,
                resolve(
                    background,
                    height,
                    None,
                    cache.clone(),
                    Mode::Prepare,
                    Some(&sender),
                ),
            )
            .await
            .unwrap_or(Err(Error::Timeout));
            if let Err(error) = &result {
                sender.send_replace(Some(Err(*error)));
                cache.trace.record("YouTube prefetch failed");
            } else {
                cache.trace.record("YouTube prefetch ready");
            }
            ctx.request_repaint();
            result
        });
        Ok(Preparation {
            stamp,
            request,
            height,
            started: Instant::now(),
            task,
            title,
            retry_at: None,
            retries,
        })
    }

    pub fn cancel_preparation(&mut self) {
        self.next = None;
    }

    pub fn request(
        &mut self,
        watch: &str,
        height: u16,
        audio: Option<String>,
        proxy: Option<Proxy>,
        session: Option<browser::Session>,
        mode: Mode,
    ) -> Result<(), Error> {
        self.cancel();
        let request = Request {
            watch: video_url(watch).ok_or(Error::InvalidUrl)?,
            proxy: proxy.map(route).transpose()?,
            session,
        };
        self.start(request, height, audio, mode)
    }

    pub fn after_login(
        &mut self,
        watch: &str,
        height: u16,
        proxy: Option<Proxy>,
        verified: Verified,
        audio: Option<String>,
    ) -> Result<(), Error> {
        let proxy = proxy.map(route).transpose()?;
        if proxy != verified.proxy {
            return Err(Error::Proxy);
        }
        let request = Request {
            watch: video_url(watch).ok_or(Error::InvalidUrl)?,
            proxy,
            session: Some(verified.session),
        };
        self.cancel();
        self.start(request, height, audio, Mode::AfterLogin(verified.cookies))
    }

    fn start(
        &mut self,
        request: Request,
        height: u16,
        audio: Option<String>,
        mode: Mode,
    ) -> Result<(), Error> {
        self.queued.retain(|url| url != &request.watch);
        let prepared = [&mut self.next, &mut self.extra]
            .into_iter()
            .find_map(|slot| {
                if slot.as_ref()?.request.watch != request.watch {
                    return None;
                }
                slot.take().filter(|p| {
                    matches!(mode, Mode::Play) && audio.is_none() && p.matches(&request, height)
                })
            });
        // Keep a slot for the selected video even when both prefetch tasks are busy.
        if prepared.is_none()
            && self.next.as_ref().is_some_and(|p| !p.task.is_finished())
            && self.extra.as_ref().is_some_and(|p| !p.task.is_finished())
            && let Some(later) = self.extra.take()
        {
            self.queued.push_front(later.request.watch.clone());
        }
        let stamp = request.stamp();
        let (sender, receiver) = mpsc::sync_channel(1);
        let ctx = self.ctx.clone();
        let cache = self.cache.clone();
        let handle = self.runtime()?.spawn(async move {
            let load = async {
                if let Some(next) = prepared
                    && let Some(stream) = next.take_ready().await?
                {
                    if stamp != request.stamp() {
                        return Err(Error::Profile);
                    }
                    cache.trace.record("YouTube prefetch reused");
                    return Ok(stream);
                }
                resolve(
                    request.clone(),
                    height,
                    audio.as_deref(),
                    cache.clone(),
                    mode,
                    None,
                )
                .await
            };
            let result = timeout(RESOLVE_TIMEOUT, load)
                .await
                .unwrap_or(Err(Error::Timeout));
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.job = Some(Job { handle, receiver });
        Ok(())
    }

    pub fn pending(&self) -> bool {
        self.job.is_some()
    }

    pub fn poll(&mut self) -> Option<Result<Stream, Error>> {
        let result = match self.job.as_ref()?.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => Err(Error::Unavailable),
            Err(mpsc::TryRecvError::Empty) => return None,
        };
        self.job = None;
        Some(result)
    }

    pub fn invalidate(&mut self) {
        self.cancel();
        self.next = None;
        self.extra = None;
        self.queued.clear();
        self.cache = Cache {
            solver: self.cache.solver.clone(),
            trace: self.cache.trace.clone(),
            extractor: Arc::new(Mutex::new(None)),
            media: Arc::new(Mutex::new(None)),
            entries: Arc::new(Mutex::new(VecDeque::new())),
        };
    }

    pub fn cancel(&mut self) {
        if let Some(job) = self.job.take() {
            job.handle.abort();
        }
    }
}

impl Drop for Resolver {
    fn drop(&mut self) {
        self.cancel();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

async fn resolve(
    request: Request,
    height: u16,
    audio: Option<&str>,
    cache: Cache,
    mode: Mode,
    progress: Option<&watch::Sender<Progress>>,
) -> Result<Stream, Error> {
    let media = cache.media(&request.proxy)?;
    if matches!(&mode, Mode::Recover(r) if r.limited()) {
        return Err(Error::TryLater);
    }
    if let Mode::Recover(previous) = &mode {
        // A failed encoding need not discard other tracks authorized for this exact session.
        if let Some(formats) = cache.get(&request) {
            match formats
                .replace_direct(&media, height, audio, &mode, Some(&cache.trace))
                .await
            {
                Ok(stream) => return Ok(stream),
                Err(Error::TryLater) => return Err(Error::TryLater),
                Err(_) => (),
            }
            if !previous.segmented() && formats.has_manifest() && formats.reusable() {
                match formats
                    .open_adaptive(&media, height, audio, &mode, false, Some(&cache.trace))
                    .await
                {
                    Err(Error::Unavailable | Error::Network | Error::Timeout | Error::Playback) => {
                    }
                    result => return result,
                }
            }
        }
        cache.remove(&Request {
            session: None,
            ..request.clone()
        });
        cache.remove(&request);
    }
    let attempt = |source| fetch_source(source, height, audio, &cache, &mode, &media, progress);
    open_source(&request, &mode, attempt).await
}

async fn refresh_browser_cookies(
    session: &browser::Session,
    previous: Option<&str>,
    trace: &crate::diagnostics::Trace,
) -> Option<String> {
    let browser = session.refresh_source()?;
    trace.record("YouTube session refresh");
    let jar = timeout(Duration::from_secs(10), auth::cookies(&browser))
        .await
        .ok()?
        .ok()?;
    if !auth::account(&jar) {
        return None;
    }
    let fresh = auth::header(&jar).ok()?;
    if previous.is_some_and(|old| old == fresh) {
        return None;
    }
    let _ = tokio::task::spawn_blocking(move || browser.import(&jar)).await;
    Some(fresh)
}

async fn fetch_source(
    source: Request,
    height: u16,
    audio: Option<&str>,
    cache: &Cache,
    mode: &Mode,
    media: &Client,
    progress: Option<&watch::Sender<Progress>>,
) -> Result<Stream, Error> {
    let notify = |formats: &Formats| {
        if let Some(progress) = progress {
            progress.send_replace(Some(Ok(formats.title.clone())));
        }
    };
    if !matches!(mode, Mode::AfterLogin(_))
        && let Some(formats) = cache.get(&source)
    {
        cache.trace.record("YouTube cached tracks");
        notify(&formats);
        match formats
            .open(media, height, audio, mode, Some(&cache.trace))
            .await
        {
            Err(Error::Playback | Error::MediaDenied | Error::Unavailable) => (),
            result => return result,
        }
        cache.remove_if_current(&source, &formats);
    }
    let mut stamp = source.stamp().ok_or(Error::Profile)?;
    let allow_refresh = !matches!(mode, Mode::Prepare | Mode::AfterLogin(_));
    let mut refreshed = false;
    let mut cookies = match (&source.session, mode) {
        (Some(_), Mode::AfterLogin(jar)) => Some(auth::header(jar)?),
        (Some(session), _) => {
            let loaded = match auth::cookies(session).await {
                Ok(jar) => auth::header(&jar),
                Err(err) => Err(err),
            };
            match loaded {
                Ok(header) => Some(header),
                Err(Error::Cookies) if allow_refresh => {
                    refreshed = true;
                    let fresh = refresh_browser_cookies(session, None, &cache.trace)
                        .await
                        .ok_or(Error::Cookies)?;
                    stamp = source.stamp().ok_or(Error::Profile)?;
                    Some(fresh)
                }
                Err(err) => return Err(err),
            }
        }
        (None, _) => None,
    };
    cache.trace.record(if source.proxy.is_some() {
        "YouTube via proxy"
    } else {
        "YouTube direct"
    });
    cache.trace.record(if cookies.is_some() {
        "YouTube session"
    } else {
        "YouTube guest"
    });
    let extractor = cache.extractor(&source.proxy)?;
    let opening = matches!(mode, Mode::Play | Mode::AfterLogin(_));
    let signed = cookies.is_some();
    let (info, metrics) = match extractor
        .video_for_playback(&source.watch, cookies.as_deref())
        .await
        .map_err(|err| formats::client_error(err, signed))
    {
        Ok(ok) => ok,
        Err(Error::Cookies)
            if allow_refresh
                && !refreshed
                && let Some(session) = &source.session
                && let Some(fresh) =
                    refresh_browser_cookies(session, cookies.as_deref(), &cache.trace).await =>
        {
            stamp = source.stamp().ok_or(Error::Profile)?;
            cookies = Some(fresh);
            extractor
                .video_for_playback(&source.watch, cookies.as_deref())
                .await
                .map_err(|err| formats::client_error(err, signed))?
        }
        Err(err) => return Err(err),
    };
    cache.trace.lookup(opening, metrics);
    let formats = Arc::new(formats::adapt(info)?);
    cache.trace.record("YouTube tracks parsed");
    if source.stamp() != Some(stamp) {
        return Err(Error::Profile);
    }
    cache.insert(source.clone(), stamp, formats.clone());
    notify(&formats);
    let result = formats
        .open(media, height, audio, mode, Some(&cache.trace))
        .await;
    if result.is_err() {
        cache.remove_if_current(&source, &formats);
    }
    if matches!(result, Err(Error::MediaDenied)) && !matches!(mode, Mode::Prepare) {
        cache.trace.record("YouTube fallback clients");
        match extractor
            .video_for_playback_fallback(&source.watch, cookies.as_deref())
            .await
        {
            Ok((alt_info, alt_metrics)) => {
                cache.trace.lookup(opening, alt_metrics);
                if let Ok(alt_formats) = formats::adapt(alt_info).map(Arc::new) {
                    cache.trace.record("YouTube tracks parsed");
                    if source.stamp() != Some(stamp) {
                        return Err(Error::Profile);
                    }
                    let alt_result = alt_formats
                        .open(media, height, audio, mode, Some(&cache.trace))
                        .await;
                    if alt_result.is_ok() {
                        cache.insert(source.clone(), stamp, alt_formats);
                        return alt_result;
                    }
                    if matches!(alt_result, Err(Error::TryLater | Error::MediaDenied)) {
                        return alt_result;
                    }
                }
            }
            Err(yucha_youtube::ClientError::TryLater) => return Err(Error::TryLater),
            Err(_) => (),
        }
    }
    result
}

async fn open_source<T, F: Future<Output = Result<T, Error>>>(
    request: &Request,
    mode: &Mode,
    attempt: impl Fn(Request) -> F,
) -> Result<T, Error> {
    let open = async |source: &Request| {
        if !matches!(mode, Mode::Prepare) {
            for delay in [350, 700] {
                match attempt(source.clone()).await {
                    Err(Error::Network | Error::Timeout) => {
                        tokio::time::sleep(Duration::from_millis(delay)).await
                    }
                    result => return result,
                }
            }
        }
        attempt(source.clone()).await
    };
    // A saved session belongs only to an explicitly selected item. Do not retry access refusals.
    let signed = match open(request).await {
        Err(err @ (Error::Player | Error::Profile | Error::Cookies))
            if request.session.is_some()
                && (err == Error::Player || !matches!(mode, Mode::AfterLogin(_))) =>
        {
            err
        }
        result => return result,
    };
    let public = Request {
        session: None,
        ..request.clone()
    };
    open(&public)
        .await
        .map_err(|error| retry_error(error, signed))
}

// Keep a known media error when the signed-in format was unreadable, and
// surface sign-in requirements when a saved session is missing or expired.
fn retry_error(public: Error, signed: Error) -> Error {
    match (public, signed) {
        (Error::TryLater, _) => Error::TryLater,
        (Error::LoginRequired | Error::MediaDenied, Error::Cookies | Error::Profile) => public,
        (Error::Playback | Error::MediaDenied, Error::Player) => public,
        _ => signed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_compatibility_errors_do_not_mask_playback_or_repeat_login() {
        for error in [Error::MediaDenied, Error::Playback, Error::TryLater] {
            assert_eq!(retry_error(error, Error::Player), error);
        }
        for stale in [Error::Cookies, Error::Profile] {
            assert_eq!(
                retry_error(Error::LoginRequired, stale),
                Error::LoginRequired
            );
            assert_eq!(retry_error(Error::MediaDenied, stale), Error::MediaDenied);
            assert_eq!(retry_error(Error::Player, stale), stale);
        }
        assert_eq!(
            retry_error(Error::LoginRequired, Error::Player),
            Error::Player
        );
        assert_eq!(
            retry_error(Error::MediaDenied, Error::TryLater),
            Error::TryLater
        );
    }

    fn seed(cache: &Cache, req: Request) {
        let stamp = req.stamp().unwrap();
        cache.insert(req, stamp, Arc::new(Formats::new(String::new())));
    }

    fn request(index: usize) -> Request {
        Request {
            watch: format!("https://www.youtube.com/watch?v={index:011}"),
            proxy: None,
            session: None,
        }
    }

    #[tokio::test]
    async fn saved_session_is_first_and_only_when_available() {
        let mut req = request(0);
        req.session = Some(browser::Session::Imported("fixture".into()));
        let calls = std::cell::RefCell::new(Vec::new());
        let signed = open_source(&req, &Mode::Play, async |source| {
            calls.borrow_mut().push(source.session.is_some());
            Ok(source.session.is_some())
        })
        .await
        .unwrap();
        assert!(signed);
        assert_eq!(*calls.borrow(), [true]);
        for error in [
            Error::TryLater,
            Error::Blocked,
            Error::Verification,
            Error::MediaDenied,
        ] {
            let result = open_source(&req, &Mode::Play, async |source| {
                assert!(source.session.is_some());
                Err::<(), _>(error)
            })
            .await;
            assert_eq!(result, Err(error));
        }
    }

    #[tokio::test]
    async fn stale_profile_uses_public_playback_without_repeating_the_signed_request() {
        let mut req = request(0);
        req.session = Some(browser::Session::Imported("fixture".into()));
        req.proxy = Some(Url::parse("http://127.0.0.1:8080").unwrap());
        for cause in [Error::Profile, Error::Cookies] {
            let calls = std::cell::RefCell::new(Vec::new());
            open_source(&req, &Mode::Switch, async |source| {
                assert_eq!(source.proxy, req.proxy);
                calls.borrow_mut().push(source.session.is_some());
                if source.session.is_some() {
                    Err(cause)
                } else {
                    Ok(())
                }
            })
            .await
            .unwrap();
            assert_eq!(*calls.borrow(), [true, false]);
        }
    }

    #[tokio::test]
    async fn preparation_retries_only_transient_failures_and_never_replaces_a_signed_request() {
        let now = Instant::now();
        for (error, retries, delay) in [
            (Error::Timeout, 0, Some(10)),
            (Error::Network, 1, Some(30)),
            (Error::Playback, 2, None),
            (Error::TryLater, 0, None),
            (Error::MediaDenied, 0, None),
        ] {
            let (sender, title) = watch::channel(None);
            let mut prep = Preparation {
                stamp: Some(Stamp::Profile),
                request: request(1),
                height: 720,
                started: now,
                title,
                retry_at: None,
                retries,
                task: tokio::spawn(async move { Err(error) }),
            };
            sender.send(Some(Err(error))).unwrap();
            assert!(prep.poll_title(now).is_none());
            assert_eq!(prep.retry_at, delay.map(|n| now + Duration::from_secs(n)));
            let mut signed = request(1);
            assert!(prep.matches(&signed, 720));
            signed.session = Some(browser::Session::Imported("fixture".into()));
            assert!(!prep.matches(&signed, 720));
        }
    }

    #[test]
    fn cache_drops_expired_media_even_within_the_local_lifetime() {
        let cache = Cache::default();
        let req = request(1);
        let mut expired = Formats::new(String::new());
        expired.valid_until = Some(Instant::now());
        cache.insert(req.clone(), Stamp::Profile, Arc::new(expired));
        assert!(cache.entries.lock().unwrap().is_empty());

        seed(&cache, request(2));
        seed(&cache, req.clone());
        {
            let mut entries = cache.entries.lock().unwrap();
            let formats = Arc::get_mut(&mut entries.back_mut().unwrap().formats).unwrap();
            formats.valid_until = Some(Instant::now());
        }
        assert!(cache.get(&req).is_none());
        assert!(cache.get(&request(2)).is_some());
    }

    #[tokio::test]
    async fn prepared_media_must_be_within_both_deadlines() {
        let (_sender, title) = watch::channel(None);
        let mut prep = Preparation {
            stamp: Some(Stamp::Profile),
            request: request(1),
            height: 720,
            started: Instant::now(),
            title,
            retry_at: None,
            retries: 0,
            task: tokio::spawn(std::future::pending()),
        };
        let later = Instant::now() + LIFETIME;
        assert!(prep.fresh(None));
        assert!(prep.fresh(Some(later)));
        assert!(!prep.fresh(Some(Instant::now())));
        prep.started -= LIFETIME;
        assert!(!prep.fresh(Some(later)));
    }

    #[test]
    fn format_cache_is_lru_expires_and_isolates_profiles_and_routes() {
        let cache = Cache::default();
        for index in 0..MAX_CACHED {
            seed(&cache, request(index));
        }
        let first = request(0);
        let hit = cache.get(&first).unwrap();
        seed(&cache, request(MAX_CACHED));
        assert!(cache.get(&request(1)).is_none());
        assert!(Arc::ptr_eq(&hit, &cache.get(&first).unwrap()));
        let mut other = first.clone();
        other.proxy = Some(Url::parse("http://127.0.0.1:8080").unwrap());
        assert!(cache.get(&other).is_none());
        other.proxy = None;
        other.session = Some(browser::Session::Imported("test".into()));
        assert!(cache.get(&other).is_none());
        cache.remove(&request(2));
        assert!(cache.get(&request(2)).is_none());
        cache.entries.lock().unwrap().back_mut().unwrap().created -= LIFETIME;
        assert!(cache.get(&first).is_none());
        assert!(cache.get(&request(3)).is_some());
    }

    #[test]
    fn replacing_an_imported_file_invalidates_only_its_cached_sources() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cookies.txt");
        std::fs::write(&path, "fixture").unwrap();
        let mut signed = request(3);
        signed.session = Some(browser::Session::Imported(path.clone()));
        let cache = Cache::default();
        seed(&cache, request(3));
        seed(&cache, signed.clone());
        assert!(cache.get(&signed).is_some());
        let next = dir.path().join("replacement.txt");
        std::fs::write(&next, "updated").unwrap();
        std::fs::rename(next, &path).unwrap();
        assert!(cache.get(&signed).is_none());
        seed(&cache, signed.clone());
        std::fs::remove_file(path).unwrap();
        assert!(cache.get(&signed).is_none());
        assert!(cache.get(&request(3)).is_some());
    }

    #[tokio::test]
    async fn a_manual_start_uses_available_metadata_without_waiting_for_warm_media() {
        let cache = Cache::default();
        let req = request(1);
        let (sender, title) = watch::channel(None);
        let mut prep = Preparation {
            stamp: Some(Stamp::Profile),
            request: req.clone(),
            height: 720,
            started: Instant::now(),
            title,
            retry_at: None,
            retries: 0,
            task: tokio::spawn(std::future::pending()),
        };
        let formats = Arc::new(Formats::new("prepared".to_owned()));
        cache.insert(req.clone(), Stamp::Profile, formats.clone());
        sender.send_replace(Some(Ok(formats.title.clone())));
        assert_eq!(prep.poll_title(Instant::now()).as_deref(), Some("prepared"));
        assert!(prep.poll_title(Instant::now()).is_none());
        let stream = timeout(Duration::from_millis(100), prep.take_ready())
            .await
            .unwrap()
            .unwrap();
        assert!(stream.is_none());
        assert!(Arc::ptr_eq(&cache.get(&req).unwrap(), &formats));
        seed(&cache, req.clone());
        cache.remove_if_current(&req, &formats);
        assert!(cache.get(&req).is_some());
    }

    #[tokio::test]
    async fn a_failed_preparation_cannot_restart_a_refused_request() {
        for error in [
            Error::TryLater,
            Error::Blocked,
            Error::LoginRequired,
            Error::Verification,
            Error::MediaDenied,
        ] {
            let (sender, title) = watch::channel(None);
            let prep = Preparation {
                stamp: Some(Stamp::Profile),
                request: request(1),
                height: 720,
                started: Instant::now(),
                title,
                retry_at: None,
                retries: 0,
                task: tokio::spawn(std::future::pending()),
            };
            sender.send_replace(Some(Err(error)));
            assert!(matches!(prep.take_ready().await, Err(actual) if actual == error));
        }
    }

    #[tokio::test]
    async fn prepared_login_is_bound_to_the_imported_file_and_never_used_for_a_guest() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("export.txt");
        std::fs::write(&path, "first").unwrap();
        let mut signed = request(1);
        signed.session = Some(browser::Session::Imported(path.clone()));
        let (_, title) = watch::channel(None);
        let prep = Preparation {
            stamp: signed.stamp(),
            request: signed.clone(),
            height: 720,
            started: Instant::now(),
            title,
            retries: 0,
            retry_at: None,
            task: tokio::spawn(std::future::pending()),
        };
        assert!(prep.matches(&signed, 720));
        assert!(!prep.matches(&request(1), 720));
        std::fs::write(&path, "replacement").unwrap();
        assert!(!prep.matches(&signed, 720));
    }

    #[tokio::test]
    async fn a_manual_selection_joins_the_lookup_until_cancelled() {
        let (_sender, title) = watch::channel(None);
        let (dropped, done) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _guard = dropped;
            std::future::pending().await
        });
        let prep = Preparation {
            stamp: Some(Stamp::Profile),
            request: request(1),
            height: 720,
            started: Instant::now(),
            title,
            retry_at: None,
            retries: 0,
            task,
        };
        timeout(Duration::from_secs(3), async {
            assert!(
                timeout(Duration::from_millis(810), prep.take_ready())
                    .await
                    .is_err()
            );
            assert!(done.await.is_err());
        })
        .await
        .unwrap();
    }

    #[test]
    fn invalidation_discards_background_work_and_cached_sources() {
        let mut resolver = Resolver::new(&egui::Context::default());
        let req = request(0);
        let cache = resolver.cache.clone();
        let task = resolver.runtime().unwrap().spawn(std::future::pending());
        let (sender, title) = watch::channel(None);
        resolver.next = Some(Preparation {
            stamp: Some(Stamp::Profile),
            request: req.clone(),
            height: 720,
            started: Instant::now(),
            title,
            retry_at: None,
            retries: 0,
            task,
        });
        sender.send(Some(Ok("ready".to_owned()))).unwrap();
        let title = resolver.prepare_next(&req.watch, 720, None, None).unwrap();
        assert_eq!(title.as_deref(), Some("ready"));
        assert!(!resolver.pending());
        resolver.invalidate();
        assert!(resolver.next.is_none());
        seed(&cache, req.clone());
        assert!(resolver.cache.get(&req).is_none());
    }

    #[tokio::test]
    async fn missing_saved_profile_keeps_the_public_fallback_on_the_same_proxy() {
        let temp = tempfile::tempdir().unwrap();
        let mut req = request(42);
        req.session = Some(browser::Session::Browser {
            key: "firefox",
            path: temp.path().join("missing"),
        });
        req.proxy = Some(Url::parse("http://127.0.0.1:8080").unwrap());
        let public = open_source(&req, &Mode::Play, async |source| {
            if let Some(session) = &source.session {
                auth::cookies(session).await?;
            }
            Ok(source)
        })
        .await
        .unwrap();
        assert!(public.session.is_none());
        assert_eq!(public.proxy, req.proxy);
        assert_eq!(public.watch, req.watch);
    }

    #[tokio::test]
    async fn recovery_discards_stale_sources_before_requesting_new_formats() {
        let mut req = request(42);
        req.watch = "invalid".into();
        req.proxy = Some(Url::parse("http://127.0.0.1:8080").unwrap());
        let cache = Cache::default();
        seed(&cache, req.clone());
        let result = resolve(
            req.clone(),
            720,
            None,
            cache.clone(),
            Mode::Recover(Default::default()),
            None,
        )
        .await;
        assert!(matches!(result, Err(Error::InvalidUrl | Error::Player)));
        assert!(cache.get(&req).is_none());
    }

    #[test]
    fn guest_connections_are_isolated_by_proxy_and_never_used_for_changed_logins() {
        let cache = Cache::default();
        cache.media(&None).unwrap();
        let other = Some(Url::parse("http://127.0.0.1:8080").unwrap());
        cache.media(&other).unwrap();
        assert_eq!(cache.media.lock().unwrap().as_ref().unwrap().proxy, other);
        let mut resolver = Resolver::new(&egui::Context::default());
        let mut login = Verified::fixture(browser::Session::Imported("fixture".into()));
        login.proxy = other;
        assert_eq!(
            resolver.after_login(&request(1).watch, 720, None, login, None),
            Err(Error::Proxy)
        );
        assert!(!resolver.pending());
    }

    #[test]
    fn reject_bad_routes_before_starting_any_resolver() {
        let mut proxy = Proxy {
            kind: ProxyKind::Blocked,
            host: "::1".into(),
            port: 1080,
            username: "test user".into(),
            password: String::new(),
        };
        let mut resolver = Resolver::new(&egui::Context::default());
        let video = "https://youtu.be/aqz-KE-bpKQ";
        assert!(matches!(
            resolver.check_profile(
                browser::Session::Imported("missing".into()),
                Some(proxy.clone())
            ),
            Err(Error::Proxy)
        ));
        assert!(resolver.runtime.is_none());
        assert_eq!(
            resolver.request(video, 720, None, Some(proxy.clone()), None, Mode::Play),
            Err(Error::Proxy)
        );
        assert_eq!(
            resolver.request("https://example.com/", 720, None, None, None, Mode::Play),
            Err(Error::InvalidUrl)
        );
        assert!(!resolver.pending());
        proxy.kind = ProxyKind::Socks5;
        let endpoint = route(proxy.clone()).unwrap();
        assert_eq!(endpoint.scheme(), "socks5h");
        assert_eq!(endpoint.host_str(), Some("[::1]"));
        assert_eq!(endpoint.username(), "test%20user");
        proxy.host = "valid.example@other.example".into();
        assert_eq!(route(proxy.clone()), Err(Error::Proxy));
        proxy.host = "valid.example".into();
        proxy.port = 0;
        assert_eq!(route(proxy), Err(Error::Proxy));
    }
}
