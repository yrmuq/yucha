// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Resolve only canonical YouTube videos. Keep the two upstream URLs private.

mod auth;
pub(crate) mod browser;
mod formats;
mod relay;

use formats::Formats;
use reqwest::{Client, ClientBuilder};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use syncplay_client::{Proxy, ProxyKind};
use tokio::{runtime::Runtime, task::JoinHandle, time::timeout};
use url::Url;
use yucha_core::playlist::video_url;
use yucha_youtube::YoutubeClient;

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
pub struct Stream {
    pub title: String,
    pub height: u16,
    pub fps: u16,
    pub qualities: Vec<u16>,
    relay: Arc<relay::Relay>,
}

impl Stream {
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

struct Cached {
    request: Request,
    formats: Arc<Formats>,
    created: Instant,
}

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(40);
const MAX_CACHED: usize = 64;
const LIFETIME: Duration = Duration::from_secs(30 * 60);

// A checked login can be used once to reopen the exact video that prompted it.
pub struct Verified {
    pub session: browser::Session,
    proxy: Option<Url>,
    extractor: YoutubeClient,
}

impl Verified {
    #[cfg(test)]
    pub(crate) fn fixture(session: browser::Session) -> Self {
        Self {
            session,
            proxy: None,
            extractor: auth::guest(None).unwrap(),
        }
    }
}

struct Guest {
    proxy: Option<Url>,
    extractor: YoutubeClient,
}

struct MediaConnection {
    proxy: Option<Url>,
    client: Client,
}

#[derive(Default, Clone)]
struct Cache {
    media: Arc<Mutex<Option<MediaConnection>>>,
    entries: Arc<Mutex<VecDeque<Cached>>>,
    guest: Arc<Mutex<Option<Guest>>>,
}

impl Cache {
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

    // Reuse the anonymous client and connection pool across videos on the same route.
    fn guest(&self, proxy: &Option<Url>) -> Result<YoutubeClient, Error> {
        let mut current = self.guest.lock().map_err(|_| Error::Network)?;
        if let Some(guest) = current.as_ref()
            && guest.proxy == *proxy
        {
            return Ok(guest.extractor.clone());
        }
        let extractor = auth::guest(proxy.as_ref())?;
        *current = Some(Guest {
            proxy: proxy.clone(),
            extractor: extractor.clone(),
        });
        Ok(extractor)
    }

    fn get(&self, request: &Request) -> Option<Arc<Formats>> {
        let mut entries = self.entries.lock().ok()?;
        entries.retain(|entry| entry.created.elapsed() < LIFETIME);
        let index = entries.iter().position(|entry| entry.request == *request)?;
        let hit = entries.remove(index)?;
        let formats = hit.formats.clone();
        entries.push_back(hit);
        Some(formats)
    }

    fn remove(&self, request: &Request) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|entry| entry.request != *request);
        }
    }

    fn insert(&self, request: Request, formats: Formats) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|entry| entry.request != request && entry.created.elapsed() < LIFETIME);
            if entries.len() == MAX_CACHED {
                entries.pop_front();
            }
            entries.push_back(Cached {
                request,
                formats: Arc::new(formats),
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
    AfterLogin(YoutubeClient),
}

struct Preparation {
    request: Request,
    height: u16,
    started: Instant,
    title: mpsc::Receiver<Result<String, Error>>,
    retry_at: Option<Instant>,
    retries: usize,
    task: JoinHandle<Result<Stream, Error>>,
}

impl Preparation {
    fn matches(&self, request: &Request, height: u16) -> bool {
        self.request == *request && self.height == height && self.started.elapsed() < LIFETIME
    }

    fn poll_title(&mut self, now: Instant) -> Option<String> {
        match self.title.try_recv().ok()? {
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

    async fn take_ready(mut self) -> Option<Stream> {
        // A manual selection must not inherit the entire background timeout.
        timeout(Duration::from_millis(750), &mut self.task)
            .await
            .ok()?
            .ok()?
            .ok()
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
    cache: Cache,
}

impl Resolver {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            ctx: ctx.clone(),
            runtime: None,
            job: None,
            next: None,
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
                result = timeout(Duration::from_secs(30), auth::client(proxy.as_ref(), &session)) => {
                    let _ = sender.send(result.unwrap_or(Err(Error::Timeout)).map(|extractor| Verified { session, proxy, extractor }));
                    ctx.request_repaint();
                }
            }
        });
        Ok(receiver)
    }

    pub fn prepare_next(
        &mut self,
        watch: &str,
        height: u16,
        proxy: Option<Proxy>,
    ) -> Result<Option<String>, Error> {
        let watch = video_url(watch).ok_or(Error::InvalidUrl)?;
        let proxy = proxy.map(route).transpose()?;
        let request = Request {
            watch,
            proxy,
            session: None,
        };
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
        let background = request.clone();
        let cache = self.cache.clone();
        let (sender, title) = mpsc::channel();
        let task = self.runtime()?.spawn(async move {
            let result = timeout(
                RESOLVE_TIMEOUT,
                resolve(background, height, cache, Mode::Prepare),
            )
            .await
            .unwrap_or(Err(Error::Timeout));
            let _ = sender.send(
                result
                    .as_ref()
                    .map(|stream| stream.title.clone())
                    .map_err(|e| *e),
            );
            result
        });
        self.next = Some(Preparation {
            request,
            height,
            started: Instant::now(),
            task,
            title,
            retry_at: None,
            retries,
        });
        Ok(None)
    }

    pub fn defer_preparation(&mut self) {
        if self
            .next
            .as_ref()
            .is_some_and(|next| !next.task.is_finished())
        {
            self.cancel_preparation();
        }
    }

    pub fn cancel_preparation(&mut self) {
        self.next = None;
    }

    pub fn request(
        &mut self,
        watch: &str,
        height: u16,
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
        self.start(request, height, mode)
    }

    pub fn after_login(
        &mut self,
        watch: &str,
        height: u16,
        proxy: Option<Proxy>,
        verified: Verified,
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
        self.start(request, height, Mode::AfterLogin(verified.extractor))
    }

    fn start(&mut self, request: Request, height: u16, mode: Mode) -> Result<(), Error> {
        let prepared = self
            .next
            .take()
            .filter(|next| matches!(mode, Mode::Play) && next.matches(&request, height));
        let (sender, receiver) = mpsc::sync_channel(1);
        let ctx = self.ctx.clone();
        let cache = self.cache.clone();
        let handle = self.runtime()?.spawn(async move {
            let load = async {
                if let Some(next) = prepared
                    && let Some(stream) = next.take_ready().await
                    && !stream.failed()
                {
                    return Ok(stream);
                }
                resolve(request, height, cache, mode).await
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
        self.cache = Cache::default();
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

async fn resolve(request: Request, height: u16, cache: Cache, mode: Mode) -> Result<Stream, Error> {
    let prepare = matches!(mode, Mode::Prepare);
    if prepare && request.session.is_some() {
        return Err(Error::Unavailable);
    }
    let media = cache.media(&request.proxy)?;
    if matches!(&mode, Mode::Recover(r) if r.limited()) {
        return Err(Error::TryLater);
    }
    let recover = matches!(mode, Mode::Recover(_));
    if recover {
        cache.remove(&Request {
            session: None,
            ..request.clone()
        });
        cache.remove(&request);
    }
    let attempt = |source| fetch_source(source, height, &cache, &mode, &media);
    open_source(&request, &mode, attempt).await
}

async fn fetch_source(
    source: Request,
    height: u16,
    cache: &Cache,
    mode: &Mode,
    media: &Client,
) -> Result<Stream, Error> {
    if !matches!(mode, Mode::AfterLogin(_))
        && let Some(formats) = cache.get(&source)
    {
        match formats.open(media, height, mode).await {
            Err(Error::Playback | Error::MediaDenied | Error::Unavailable) => (),
            result => return result,
        }
        cache.remove(&source);
    }
    let extractor = match (&source.session, mode) {
        (Some(_), Mode::AfterLogin(extractor)) => extractor.clone(),
        (Some(session), _) => auth::saved(source.proxy.as_ref(), session).await?,
        (None, _) => cache.guest(&source.proxy)?,
    };
    let formats = formats::native(&source, &extractor).await?;
    let stream = formats.open(media, height, mode).await?;
    cache.insert(source, formats);
    Ok::<_, Error>(stream)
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

// Keep a known media error when the signed-in format was unreadable.
fn retry_error(public: Error, signed: Error) -> Error {
    match (public, signed) {
        (Error::TryLater, _) => Error::TryLater,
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
        assert_eq!(
            retry_error(Error::LoginRequired, Error::Player),
            Error::Player
        );
        assert_eq!(retry_error(Error::Player, Error::Cookies), Error::Cookies);
        assert_eq!(
            retry_error(Error::MediaDenied, Error::TryLater),
            Error::TryLater
        );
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
        for cause in [Error::Profile, Error::Cookies, Error::Player] {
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
            let (sender, title) = mpsc::channel();
            let mut prep = Preparation {
                request: request(1),
                height: 720,
                started: now,
                title,
                retry_at: None,
                retries,
                task: tokio::spawn(async move { Err(error) }),
            };
            sender.send(Err(error)).unwrap();
            assert!(prep.poll_title(now).is_none());
            assert_eq!(prep.retry_at, delay.map(|n| now + Duration::from_secs(n)));
            let mut signed = request(1);
            assert!(prep.matches(&signed, 720));
            signed.session = Some(browser::Session::Imported("fixture".into()));
            assert!(!prep.matches(&signed, 720));
        }
    }

    #[test]
    fn format_cache_is_lru_expires_and_isolates_profiles_and_routes() {
        let cache = Cache::default();
        for index in 0..MAX_CACHED {
            cache.insert(request(index), Formats::new(String::new()));
        }
        let first = request(0);
        let hit = cache.get(&first).unwrap();
        cache.insert(request(MAX_CACHED), Formats::new(String::new()));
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

    #[tokio::test]
    async fn preparation_never_uses_saved_sessions_or_replaces_their_results() {
        let mut req = request(0);
        req.session = Some(browser::Session::Imported("missing".into()));
        let cache = Cache::default();
        cache.insert(req.clone(), Formats::new(String::new()));
        let result = resolve(req.clone(), 720, cache.clone(), Mode::Prepare).await;
        assert!(matches!(result, Err(Error::Unavailable)));
        assert!(cache.get(&req).is_some());
    }

    #[tokio::test]
    async fn a_manual_selection_cancels_stalled_background_preparation() {
        let (_, title) = mpsc::channel();
        let (dropped, done) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _guard = dropped;
            std::future::pending().await
        });
        let prep = Preparation {
            request: request(1),
            height: 720,
            started: Instant::now(),
            title,
            retry_at: None,
            retries: 0,
            task,
        };
        timeout(Duration::from_secs(3), async {
            assert!(prep.take_ready().await.is_none());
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
        let (sender, title) = mpsc::channel();
        resolver.next = Some(Preparation {
            request: req.clone(),
            height: 720,
            started: Instant::now(),
            title,
            retry_at: None,
            retries: 0,
            task,
        });
        sender.send(Ok("ready".to_owned())).unwrap();
        let title = resolver.prepare_next(&req.watch, 720, None).unwrap();
        assert_eq!(title.as_deref(), Some("ready"));
        assert!(!resolver.pending());
        resolver.invalidate();
        assert!(resolver.next.is_none());
        cache.insert(req.clone(), Formats::new(String::new()));
        assert!(resolver.cache.get(&req).is_none());
    }

    #[tokio::test]
    async fn missing_saved_profile_keeps_the_public_fallback_on_the_same_proxy() {
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = proxy.local_addr().unwrap();
        let reject = tokio::spawn(async move {
            if let Ok((socket, _)) = proxy.accept().await {
                drop(socket);
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let request = Request {
            watch: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            proxy: Some(Url::parse(&format!("http://{addr}")).unwrap()),
            session: Some(browser::Session::Browser {
                key: "firefox",
                path: temp.path().join("missing"),
            }),
        };
        let result = resolve(request, 720, Cache::default(), Mode::Play).await;
        assert!(matches!(result, Err(Error::Profile)));
        timeout(Duration::from_secs(2), reject)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn recovery_discards_stale_sources_and_uses_the_same_proxy() {
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut req = request(42);
        req.proxy = Some(Url::parse(&format!("http://{}", proxy.local_addr().unwrap())).unwrap());
        let cache = Cache::default();
        cache.insert(req.clone(), Formats::new(String::new()));
        let reject = tokio::spawn(async move {
            let _ = proxy.accept().await.unwrap();
        });
        let result = resolve(
            req.clone(),
            720,
            cache.clone(),
            Mode::Recover(Default::default()),
        )
        .await;
        assert!(result.is_err());
        assert!(cache.get(&req).is_none());
        timeout(Duration::from_secs(2), reject)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn guest_connections_are_isolated_by_proxy_and_never_used_for_changed_logins() {
        let cache = Cache::default();
        cache.guest(&None).unwrap();
        let other = Some(Url::parse("http://127.0.0.1:8080").unwrap());
        cache.guest(&other).unwrap();
        assert_eq!(cache.guest.lock().unwrap().as_ref().unwrap().proxy, other);
        let mut resolver = Resolver::new(&egui::Context::default());
        let mut login = Verified::fixture(browser::Session::Imported("fixture".into()));
        login.proxy = other;
        assert_eq!(
            resolver.after_login(&request(1).watch, 720, None, login),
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
            resolver.request(video, 720, Some(proxy.clone()), None, Mode::Play),
            Err(Error::Proxy)
        );
        assert_eq!(
            resolver.request("https://example.com/", 720, None, None, Mode::Play),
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
