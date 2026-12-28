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

type Cache = Arc<Mutex<Option<Cached>>>;

struct Job {
    handle: JoinHandle<()>,
    receiver: mpsc::Receiver<Result<Stream, Error>>,
    fallback: Arc<AtomicBool>,
}

pub struct Resolver {
    ctx: egui::Context,
    runtime: Option<Runtime>,
    job: Option<Job>,
    cache: Cache,
}

impl Resolver {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            ctx: ctx.clone(),
            runtime: None,
            job: None,
            cache: Arc::default(),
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
        let (sender, receiver) = mpsc::sync_channel(1);
        let fallback = Arc::new(AtomicBool::new(false));
        let flag = fallback.clone();
        let ctx = self.ctx.clone();
        let cache = self.cache.clone();
        let handle = self.runtime()?.spawn(async move {
            let resolve = resolve(request, height, cache, recover, || {
                flag.store(true, Ordering::Release);
                ctx.request_repaint();
            });
            let result = timeout(Duration::from_secs(65), resolve)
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
        self.cache = Arc::default();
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
    recover: bool,
    fallback: impl FnOnce(),
) -> Result<Stream, Error> {
    let client = request.client()?.build().map_err(|_| Error::Unavailable)?;
    let cached = cache.lock().ok().and_then(|mut slot| {
        if recover {
            *slot = None;
            return None;
        }
        let hit = slot.as_ref()?;
        (hit.request == request && hit.created.elapsed() < Duration::from_secs(300))
            .then(|| hit.formats.clone())
    });
    let mut retry_native = !recover;
    if let Some(formats) = cached {
        retry_native = !formats.fallback;
        if let Ok(stream) = formats.open(&client, height).await {
            return Ok(stream);
        }
    }
    let native = async || {
        // RustyPipe 0.11.4 unwraps a failed visitor request. Keep the same route for fallback.
        let formats = std::panic::AssertUnwindSafe(formats::native(&request))
            .catch_unwind()
            .await
            .map_err(|_| Error::Unavailable)??;
        let stream = formats.open(&client, height).await?;
        Ok::<_, Error>((stream, formats))
    };
    let (stream, formats) =
        if retry_native && let Ok(Ok(pair)) = timeout(Duration::from_secs(12), native()).await {
            pair
        } else {
            fallback();
            let formats = formats::external(&request).await?;
            (formats.open(&client, height).await?, formats)
        };
    if recover && stream.height != height {
        return Err(Error::Unavailable);
    }
    if let Ok(mut slot) = cache.lock() {
        *slot = Some(Cached {
            request,
            formats: Arc::new(formats),
            created: Instant::now(),
        });
    }
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let result = resolve(request, 720, Cache::default(), false, || fallback = true).await;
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
            resolve(request, 720, Cache::default(), true, || fallback = true),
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
