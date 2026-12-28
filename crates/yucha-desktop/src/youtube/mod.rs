// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Resolve only canonical YouTube videos. Keep the two upstream URLs private.

pub(crate) mod browser;
mod formats;
mod relay;

use formats::Formats;
use futures_util::FutureExt;
use reqwest::{Client, ClientBuilder};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use syncplay_client::{Proxy, ProxyKind};
use tokio::{runtime::Runtime, task::JoinHandle, time::timeout};
use url::Url;
use yucha_core::playlist::video_url;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    InvalidUrl,
    Proxy,
    Unavailable,
    MissingTool,
    Cookies,
    Playback,
    Timeout,
}

#[derive(Clone)]
pub struct Stream {
    pub title: String,
    pub height: u16,
    pub fps: u16,
    pub qualities: Vec<u16>,
    pub fallback: bool,
    relay: Arc<relay::Relay>,
}

impl Stream {
    pub fn failed(&self) -> bool {
        self.relay.failed.load(Ordering::Acquire)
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

impl Request {
    fn client(&self) -> Result<ClientBuilder, Error> {
        let mut builder = Client::builder()
            .no_proxy()
            .https_only(true)
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = &self.proxy {
            builder = builder.proxy(reqwest::Proxy::all(proxy.clone()).map_err(|_| Error::Proxy)?);
        }
        Ok(builder)
    }
}

struct Cached {
    request: Request,
    formats: Arc<Formats>,
    created: Instant,
}

const MAX_CACHED: usize = 64;
const LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Default, Clone)]
struct Cache(Arc<Mutex<VecDeque<Cached>>>);

impl Cache {
    fn get(&self, request: &Request) -> Option<Arc<Formats>> {
        let mut entries = self.0.lock().ok()?;
        entries.retain(|entry| entry.created.elapsed() < LIFETIME);
        let index = entries.iter().position(|entry| entry.request == *request)?;
        let hit = entries.remove(index)?;
        let formats = hit.formats.clone();
        entries.push_back(hit);
        Some(formats)
    }

    fn remove(&self, request: &Request) {
        if let Ok(mut entries) = self.0.lock() {
            entries.retain(|entry| entry.request != *request);
        }
    }

    fn insert(&self, request: Request, formats: Formats) {
        if let Ok(mut entries) = self.0.lock() {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Play,
    Prepare,
    Recover,
}

struct Preparation {
    request: Request,
    height: u16,
    started: Instant,
    title: mpsc::Receiver<String>,
    task: JoinHandle<Result<Stream, Error>>,
}

impl Preparation {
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
    fallback: Arc<AtomicBool>,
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
    ) -> Result<tokio::sync::oneshot::Receiver<Result<(), Error>>, Error> {
        let (mut sender, receiver) = tokio::sync::oneshot::channel();
        let ctx = self.ctx.clone();
        self.runtime()?.spawn(async move {
            tokio::select! {
                _ = sender.closed() => (),
                result = timeout(Duration::from_secs(30), formats::check_profile(&session)) => {
                    let _ = sender.send(result.unwrap_or(Err(Error::Timeout)));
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
        if let Some(next) = &self.next
            && next.request.watch == watch
            && next.request.proxy == proxy
            && next.height == height
            && next.started.elapsed() < LIFETIME
        {
            return Ok(next.title.try_recv().ok());
        }
        self.next = None;
        let request = Request {
            watch,
            proxy,
            session: browser::Session::current(),
        };
        let background = request.clone();
        let cache = self.cache.clone();
        let (sender, title) = mpsc::channel();
        let task = self.runtime()?.spawn(async move {
            let stream = timeout(
                Duration::from_secs(65),
                resolve(background, height, cache, Mode::Prepare, || {}),
            )
            .await
            .map_err(|_| Error::Timeout)??;
            let _ = sender.send(stream.title.clone());
            Ok(stream)
        });
        self.next = Some(Preparation {
            request,
            height,
            started: Instant::now(),
            task,
            title,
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
        recover: bool,
    ) -> Result<(), Error> {
        self.cancel();
        let request = Request {
            watch: video_url(watch).ok_or(Error::InvalidUrl)?,
            proxy: proxy.map(route).transpose()?,
            session,
        };
        let prepared = self.next.take().filter(|next| {
            !recover
                && next.request == request
                && next.height == height
                && next.started.elapsed() < LIFETIME
        });
        let (sender, receiver) = mpsc::sync_channel(1);
        let fallback = Arc::new(AtomicBool::new(false));
        let flag = fallback.clone();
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
                let mode = if recover { Mode::Recover } else { Mode::Play };
                resolve(request, height, cache, mode, || {
                    flag.store(true, Ordering::Release);
                    ctx.request_repaint();
                })
                .await
            };
            let result = timeout(Duration::from_secs(65), load)
                .await
                .unwrap_or(Err(Error::Timeout));
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.job = Some(Job {
            handle,
            receiver,
            fallback,
        });
        Ok(())
    }

    pub fn pending(&self) -> bool {
        self.job.is_some()
    }

    pub fn using_fallback(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.fallback.load(Ordering::Acquire))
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

async fn resolve(
    request: Request,
    height: u16,
    cache: Cache,
    mode: Mode,
    fallback: impl FnOnce(),
) -> Result<Stream, Error> {
    let client = request.client()?.build().map_err(|_| Error::Unavailable)?;
    let prepare = mode == Mode::Prepare;
    let mut retry_native = mode != Mode::Recover;
    if !retry_native {
        cache.remove(&request);
    } else if let Some(formats) = cache.get(&request) {
        if prepare && formats.fallback && request.session.is_some() {
            return Err(Error::Unavailable);
        }
        retry_native = !formats.fallback;
        if let Ok(stream) = formats.open(&client, height, prepare).await {
            return Ok(stream);
        }
        cache.remove(&request);
    }
    let native = async || {
        // RustyPipe 0.11.4 unwraps a failed visitor request. Keep the same route for fallback.
        let formats = std::panic::AssertUnwindSafe(formats::native(&request))
            .catch_unwind()
            .await
            .map_err(|_| Error::Unavailable)??;
        let stream = formats.open(&client, height, prepare).await?;
        Ok::<_, Error>((stream, formats))
    };
    let (stream, formats) =
        if retry_native && let Ok(Ok(pair)) = timeout(Duration::from_secs(12), native()).await {
            pair
        } else {
            // Never open a browser profile or imported session on behalf of a queued link.
            if prepare && request.session.is_some() {
                return Err(Error::Unavailable);
            }
            fallback();
            let formats = formats::external(&request).await?;
            (formats.open(&client, height, prepare).await?, formats)
        };
    if mode == Mode::Recover && stream.height != height {
        return Err(Error::Unavailable);
    }
    cache.insert(request, formats);
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(index: usize) -> Request {
        Request {
            watch: format!("https://www.youtube.com/watch?v={index:011}"),
            proxy: None,
            session: None,
        }
    }

    #[test]
    fn format_cache_is_lru_expires_and_isolates_profiles_and_routes() {
        let cache = Cache::default();
        for index in 0..MAX_CACHED {
            cache.insert(request(index), Formats::new(String::new(), false));
        }
        let first = request(0);
        let hit = cache.get(&first).unwrap();
        cache.insert(request(MAX_CACHED), Formats::new(String::new(), false));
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
        cache.0.lock().unwrap().back_mut().unwrap().created -= LIFETIME;
        assert!(cache.get(&first).is_none());
        assert!(cache.get(&request(3)).is_some());
    }

    #[tokio::test]
    async fn preparation_never_uses_saved_sessions_or_replaces_their_results() {
        let mut req = request(0);
        req.session = Some(browser::Session::Imported("missing".into()));
        let cache = Cache::default();
        cache.insert(req.clone(), Formats::new(String::new(), true));
        let result = resolve(req.clone(), 720, cache.clone(), Mode::Prepare, || {
            panic!("background login")
        })
        .await;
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
            task,
        });
        sender.send("ready".to_owned()).unwrap();
        let title = resolver.prepare_next(&req.watch, 720, None).unwrap();
        assert_eq!(title.as_deref(), Some("ready"));
        assert!(!resolver.pending());
        resolver.invalidate();
        assert!(resolver.next.is_none());
        cache.insert(req.clone(), Formats::new(String::new(), false));
        assert!(resolver.cache.get(&req).is_none());
    }

    #[tokio::test]
    async fn failed_proxy_handshake_still_reaches_the_configured_fallback() {
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = proxy.local_addr().unwrap();
        let reject = tokio::spawn(async move {
            if let Ok((socket, _)) = proxy.accept().await {
                drop(socket);
            }
        });
        // A missing mock profile stops the test before any external tool can run.
        let temp = tempfile::tempdir().unwrap();
        let request = Request {
            watch: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            proxy: Some(Url::parse(&format!("http://{addr}")).unwrap()),
            session: Some(browser::Session::Browser {
                key: "firefox",
                path: temp.path().join("missing"),
            }),
        };
        let mut fallback = false;
        let result = resolve(request, 720, Cache::default(), Mode::Play, || {
            fallback = true
        })
        .await;
        assert!(fallback);
        assert!(matches!(result, Err(Error::Cookies)));
        timeout(Duration::from_secs(2), reject)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn recovery_skips_the_failed_source_and_preserves_the_proxy() {
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let temp = tempfile::tempdir().unwrap();
        let request = Request {
            watch: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            proxy: Some(Url::parse(&format!("http://{}", proxy.local_addr().unwrap())).unwrap()),
            session: Some(browser::Session::Browser {
                key: "firefox",
                path: temp.path().join("missing"),
            }),
        };
        let mut fallback = false;
        let result = timeout(
            Duration::from_secs(2),
            resolve(request, 720, Cache::default(), Mode::Recover, || {
                fallback = true
            }),
        )
        .await
        .unwrap();
        assert!(fallback);
        assert!(matches!(result, Err(Error::Cookies)));
        assert!(
            timeout(Duration::from_millis(20), proxy.accept())
                .await
                .is_err()
        );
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
        assert_eq!(
            resolver.request(video, 720, Some(proxy.clone()), None, false),
            Err(Error::Proxy)
        );
        assert_eq!(
            resolver.request("https://example.com/", 720, None, None, false),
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
