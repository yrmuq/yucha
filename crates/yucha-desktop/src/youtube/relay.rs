// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! A short-lived loopback origin for mpv. Only the two selected upstream
//! tracks are reachable. Probes and later byte ranges use the same client.

use super::Error;
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, HeaderMap, RANGE},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use url::Url;

const BLOCK: u64 = 1024 * 1024;

#[derive(Clone)]
pub(super) struct Track {
    url: Url,
    headers: HeaderMap,
}

impl Track {
    pub fn new(url: &str, headers: HeaderMap) -> Option<Self> {
        let url = Url::parse(url).ok()?;
        (url.scheme() == "https"
            && url.host_str()?.ends_with(".googlevideo.com")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.path() == "/videoplayback")
            .then_some(Self { url, headers })
    }

    async fn download(
        &self,
        client: &Client,
        size: &OnceLock<u64>,
        start: u64,
        data: &watch::Sender<Progress>,
    ) -> Result<(), Error> {
        let mut end = start.saturating_add(BLOCK - 1);
        if let Some(total) = size.get() {
            end = end.min(total - 1);
        }
        let mut offset = start;
        for delay in [0, 100, 300, 700] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let response = client
                .get(self.url.clone())
                .headers(self.headers.clone())
                .header(RANGE, format!("bytes={offset}-{end}"))
                .header(ACCEPT_ENCODING, "identity")
                .timeout(Duration::from_secs(10))
                .send()
                .await;
            let Ok(mut response) = response else { continue };
            let status = response.status();
            if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
                continue;
            }
            if status != StatusCode::PARTIAL_CONTENT {
                return Err(Error::Playback);
            }
            let range = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .ok_or(Error::Playback)?;
            let total = range
                .rsplit_once('/')
                .and_then(|(_, n)| n.parse::<u64>().ok())
                .ok_or(Error::Playback)?;
            if total <= offset || *size.get_or_init(|| total) != total {
                return Err(Error::Playback);
            }
            end = end.min(total - 1);
            if range != format!("bytes {offset}-{end}/{total}") {
                return Err(Error::Playback);
            }
            if start == offset {
                data.send_modify(|progress| {
                    progress.bytes.reserve_exact((end - start + 1) as usize)
                });
            }
            while let Ok(Some(bytes)) = response.chunk().await {
                if bytes.len() as u64 > end - offset + 1 {
                    return Err(Error::Playback);
                }
                data.send_modify(|progress| progress.bytes.extend_from_slice(&bytes));
                offset += bytes.len() as u64;
                if offset > end {
                    return Ok(());
                }
            }
        }
        Err(Error::Playback)
    }

    async fn prepare(&self, client: &Client, audio: bool) -> Result<Media, Error> {
        let media = Media {
            origin: self.clone(),
            size: Arc::default(),
            cache: Mutex::default(),
            slots: Arc::new(Semaphore::new(if audio { 2 } else { 3 })),
            capacity: if audio { 8 } else { 64 },
            ahead: if audio { 2 } else { 8 },
        };
        let first = media.window(client, 0, 0);
        let mut progress = first.progress.clone();
        let header = available(&mut progress, 7).await?;
        if !header.bytes.starts_with(b"\x1aE\xdf\xa3") && header.bytes.get(4..8) != Some(b"ftyp") {
            return Err(Error::Playback);
        }
        Ok(media)
    }
}

#[derive(Default)]
struct Progress {
    bytes: Vec<u8>,
    failed: Option<Error>,
}

async fn available(
    progress: &mut watch::Receiver<Progress>,
    offset: usize,
) -> Result<watch::Ref<'_, Progress>, Error> {
    let state = progress
        .wait_for(|p| p.bytes.len() > offset || p.failed.is_some())
        .await
        .map_err(|_| Error::Playback)?;
    if state.bytes.len() <= offset {
        return Err(state.failed.unwrap_or(Error::Playback));
    }
    Ok(state)
}

struct Block {
    start: u64,
    progress: watch::Receiver<Progress>,
    handle: JoinHandle<()>,
}

impl Drop for Block {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct Media {
    origin: Track,
    size: Arc<OnceLock<u64>>,
    cache: Mutex<VecDeque<Arc<Block>>>,
    slots: Arc<Semaphore>,
    capacity: usize,
    ahead: usize,
}

impl Media {
    fn fetch(&self, client: Client, start: u64) -> Arc<Block> {
        let (sender, progress) = watch::channel(Progress::default());
        let track = self.origin.clone();
        let size = self.size.clone();
        let slots = self.slots.clone();
        let ready = slots.clone().try_acquire_owned().ok();
        let handle = tokio::spawn(async move {
            let _slot = match ready {
                Some(permit) => permit,
                None => slots
                    .acquire_owned()
                    .await
                    .expect("media semaphore stays open"),
            };
            let result = timeout(
                Duration::from_secs(30),
                track.download(&client, &size, start, &sender),
            )
            .await
            .unwrap_or(Err(Error::Timeout));
            if let Err(e) = result {
                sender.send_modify(|p| p.failed = Some(e));
            }
        });
        Arc::new(Block {
            start,
            progress,
            handle,
        })
    }

    fn window(&self, client: &Client, offset: u64, end: u64) -> Arc<Block> {
        let start = offset / BLOCK * BLOCK;
        let mut cache = self.cache.lock().unwrap();
        let last = end.min(start.saturating_add(self.ahead as u64 * BLOCK - 1));
        // A short probe at the tail must not cancel the sequential reader.
        if end - offset >= BLOCK {
            cache.retain(|b| {
                b.handle.is_finished()
                    || Arc::strong_count(b) > 1
                    || (start..=last).contains(&b.start)
            });
        }
        let idx = cache.iter().position(|b| b.start == start);
        if idx.is_none()
            && offset > start
            && end - offset < BLOCK / 4
            && self.size.get().is_some_and(|&n| end == n - 1)
        {
            return self.fetch(client.clone(), offset);
        }
        let current = idx
            .and_then(|i| cache.remove(i))
            .unwrap_or_else(|| self.fetch(client.clone(), start));
        cache.push_back(current.clone());
        for pos in (start..=last).step_by(BLOCK as usize).skip(1) {
            if !cache.iter().any(|b| b.start == pos) {
                cache.push_back(self.fetch(client.clone(), pos));
            }
        }
        while cache.len() > self.capacity {
            cache.pop_front();
        }
        current
    }

    async fn send(
        &self,
        client: &Client,
        socket: &mut TcpStream,
        mut offset: u64,
        end: u64,
        failed: &AtomicBool,
    ) -> Result<(), Error> {
        while offset <= end {
            let block = self.window(client, offset, end);
            let mut progress = block.progress.clone();
            let last = end.min(block.start.saturating_add(BLOCK - 1));
            while offset <= last {
                let from = (offset - block.start) as usize;
                let bytes = {
                    let state = available(&mut progress, from).await.inspect_err(|_| {
                        failed.store(true, Ordering::Release);
                    })?;
                    let stop = state
                        .bytes
                        .len()
                        .min(from + 64 * 1024)
                        .min((last - block.start + 1) as usize);
                    state.bytes[from..stop].to_vec()
                };
                write(socket, &bytes).await?;
                offset += bytes.len() as u64;
            }
        }
        Ok(())
    }
}

async fn write(socket: &mut TcpStream, bytes: &[u8]) -> Result<(), Error> {
    socket.write_all(bytes).await.map_err(|_| Error::Playback)
}

pub(super) struct Relay {
    pub source: String,
    pub failed: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

pub(super) async fn start(
    client: &Client,
    video: &Track,
    audio: Option<&Track>,
) -> Result<Arc<Relay>, Error> {
    let (video, audio) = tokio::try_join!(video.prepare(client, false), async {
        match audio {
            Some(audio) => audio.prepare(client, true).await.map(Some),
            None => Ok(None),
        }
    })?;
    let socket = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| Error::Playback)?;
    let address = socket.local_addr().map_err(|_| Error::Playback)?;
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Playback)?;
    let token = u128::from_le_bytes(bytes);
    let path = format!("/{token:032x}/");
    let base = format!("http://{address}{path}");
    let source = if audio.is_some() {
        format!("edl://!new_stream;!no_clip;{base}video;!new_stream;!no_clip;{base}audio")
    } else {
        format!("{base}video")
    };
    let failed = Arc::new(AtomicBool::new(false));
    let origin = Arc::new(Origin {
        failed: failed.clone(),
        client: client.clone(),
        path,
        video,
        audio,
    });
    let handle = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                incoming = socket.accept() => {
                    let Ok((socket, _)) = incoming else { break };
                    if connections.len() < 12 {
                        let origin = origin.clone();
                        connections.spawn(async move { let _ = origin.respond(socket).await; });
                    }
                }
                _ = connections.join_next(), if !connections.is_empty() => (),
            }
        }
    });
    Ok(Arc::new(Relay {
        source,
        handle,
        failed,
    }))
}

struct Origin {
    failed: Arc<AtomicBool>,
    client: Client,
    path: String,
    video: Media,
    audio: Option<Media>,
}

fn bounds(range: &str, total: u64) -> Option<(u64, u64)> {
    let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
    let start = start.parse().ok()?;
    let end = if end.is_empty() {
        total.checked_sub(1)?
    } else {
        end.parse::<u64>().ok()?.min(total.checked_sub(1)?)
    };
    (start <= end).then_some((start, end))
}

impl Origin {
    async fn respond(&self, mut socket: TcpStream) -> Result<(), Error> {
        let mut buf = [0; 8192];
        let length = timeout(Duration::from_secs(3), async {
            let mut used = 0;
            while !buf[..used].windows(4).any(|s| s == b"\r\n\r\n") {
                let read = socket
                    .read(&mut buf[used..])
                    .await
                    .map_err(|_| Error::Playback)?;
                if read == 0 {
                    return Err(Error::Playback);
                }
                used += read;
            }
            Ok(used)
        })
        .await
        .map_err(|_| Error::Timeout)??;
        let request = std::str::from_utf8(&buf[..length]).map_err(|_| Error::Playback)?;
        let mut lines = request.lines();
        let mut first = lines
            .next()
            .ok_or(Error::Playback)?
            .split_ascii_whitespace();
        let method = first.next().ok_or(Error::Playback)?;
        if !matches!(method, "GET" | "HEAD") {
            return Err(Error::Playback);
        }
        let media = match first.next().and_then(|u| u.strip_prefix(&self.path)) {
            Some("video") => &self.video,
            Some("audio") => self.audio.as_ref().ok_or(Error::Playback)?,
            _ => return Err(Error::Playback),
        };
        let range = lines
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("range"))
            .map(|(_, v)| v.trim());
        let total = *media.size.get().ok_or(Error::Playback)?;
        let (start, end, status) = match range {
            None => (0, total - 1, "200 OK".to_owned()),
            Some(range) => {
                let Some((a, b)) = bounds(range, total) else {
                    return write(&mut socket, format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\n\r\n").as_bytes()).await;
                };
                (
                    a,
                    b,
                    format!("206 Partial Content\r\nContent-Range: bytes {a}-{b}/{total}"),
                )
            }
        };
        let header = format!(
            "HTTP/1.1 {status}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            end - start + 1
        );
        write(&mut socket, header.as_bytes()).await?;
        if method == "GET"
            && let Err(err) = media
                .send(&self.client, &mut socket, start, end, &self.failed)
                .await
        {
            if self.failed.load(Ordering::Acquire) {
                // Hold the connection until the player replaces the source, to avoid a false EOF.
                let _ = timeout(Duration::from_secs(75), socket.read_u8()).await;
            }
            return Err(err);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &[u8] = b"\x1aE\xdf\xa3head";

    async fn origin() -> (Track, TcpListener, Client) {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let track = Track {
            url: format!("http://{}/videoplayback", server.local_addr().unwrap())
                .parse()
                .unwrap(),
            headers: HeaderMap::new(),
        };
        (track, server, Client::builder().no_proxy().build().unwrap())
    }

    async fn request(server: &TcpListener, expected: &str) -> TcpStream {
        let (mut socket, _) = timeout(Duration::from_secs(3), server.accept())
            .await
            .unwrap()
            .unwrap();
        let mut buf = Vec::new();
        while !buf.ends_with(b"\r\n\r\n") {
            buf.push(socket.read_u8().await.unwrap());
        }
        let message = String::from_utf8(buf).unwrap().to_ascii_lowercase();
        assert!(message.contains(&format!("range: bytes={expected}\r\n")));
        socket
    }

    async fn reply(socket: &mut TcpStream, range: &str, length: usize, bytes: &[u8]) {
        let h = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {range}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(h.as_bytes()).await.unwrap();
        socket.write_all(bytes).await.unwrap();
    }

    #[tokio::test]
    async fn playback_starts_before_block_finishes_and_seek_reuses_data() {
        let (track, server, client) = origin().await;
        let (resume, wait) = tokio::sync::oneshot::channel();
        let upstream = tokio::spawn(async move {
            let mut socket = request(&server, "0-1048575").await;
            reply(&mut socket, "0-11/12", 12, HEADER).await;
            wait.await.unwrap();
            socket.write_all(b"tail").await.unwrap();
        });
        let relay = timeout(Duration::from_secs(3), start(&client, &track, None))
            .await
            .unwrap()
            .unwrap();
        let mut result = client
            .get(&relay.source)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .unwrap();
        let mut first = Vec::new();
        while first.len() < HEADER.len() {
            first.extend_from_slice(&result.chunk().await.unwrap().unwrap());
        }
        assert_eq!(first, HEADER);
        resume.send(()).unwrap();
        assert_eq!(result.bytes().await.unwrap().as_ref(), b"tail");
        upstream.await.unwrap();
        let repeat = client
            .get(&relay.source)
            .header(RANGE, "bytes=5-9")
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .unwrap();
        assert_eq!(repeat.bytes().await.unwrap().as_ref(), b"eadta");
        assert!(!relay.failed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn interrupted_range_resumes_at_first_missing_byte() {
        let (track, server, client) = origin().await;
        let upstream = tokio::spawn(async move {
            reply(
                &mut request(&server, "0-1048575").await,
                "0-11/12",
                12,
                HEADER,
            )
            .await;
            request(&server, "8-11")
                .await
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            reply(&mut request(&server, "8-11").await, "8-11/12", 4, b"tail").await;
        });
        let relay = start(&client, &track, None).await.unwrap();
        let response = client
            .get(&relay.source)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.bytes().await.unwrap().as_ref(),
            b"\x1aE\xdf\xa3headtail"
        );
        upstream.await.unwrap();
    }

    #[tokio::test]
    async fn never_splice_ranges_from_different_versions() {
        let (track, server, client) = origin().await;
        let upstream = tokio::spawn(async move {
            reply(
                &mut request(&server, "0-1048575").await,
                "0-11/12",
                12,
                HEADER,
            )
            .await;
            reply(&mut request(&server, "8-11").await, "8-11/13", 4, b"tail").await;
        });
        let (tx, rx) = watch::channel(Progress::default());
        let result = track.download(&client, &OnceLock::new(), 0, &tx).await;
        assert_eq!(result, Err(Error::Playback));
        assert_eq!(rx.borrow().bytes, HEADER);
        upstream.await.unwrap();
    }

    #[tokio::test]
    async fn denial_after_start_signals_recovery_without_finishing_playback() {
        let (track, server, client) = origin().await;
        let upstream = tokio::spawn(async move {
            let mut first = request(&server, "0-1048575").await;
            reply(&mut first, "0-1048575/2097152", 1048576, HEADER).await;
            request(&server, "2097148-2097151")
                .await
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let relay = start(&client, &track, None).await.unwrap();
        assert!(!relay.failed.load(Ordering::Acquire));
        let mut response = client
            .get(&relay.source)
            .header(RANGE, "bytes=2097148-")
            .send()
            .await
            .unwrap();
        upstream.await.unwrap();
        timeout(Duration::from_secs(2), async {
            while !relay.failed.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            timeout(Duration::from_millis(30), response.chunk())
                .await
                .is_err()
        );
        drop(relay);
        assert!(
            timeout(Duration::from_secs(2), response.chunk())
                .await
                .unwrap()
                .is_err()
        );
    }
    #[test]
    fn bounds_only_accept_single_inclusive_ranges() {
        assert_eq!(bounds("bytes=42-", 50), Some((42, 49)));
        assert_eq!(bounds("bytes=0-5", 1), Some((0, 0)));
        assert_eq!(bounds("bytes=3-5", 7), Some((3, 5)));
        for bad in [
            "bytes=6-5",
            "bytes=-1",
            "bytes=7-",
            "bytes=1-3,5-6",
            "items=0-2",
        ] {
            assert_eq!(bounds(bad, 7), None);
        }
    }

    #[test]
    fn remote_tracks_are_never_arbitrary_urls() {
        for url in [
            "https://127.0.0.1/videoplayback",
            "https://media.googlevideo.com.evil.example/videoplayback",
            "https://media.googlevideo.com:8443/videoplayback",
            "https://user@media.googlevideo.com/videoplayback",
            "http://media.googlevideo.com/videoplayback",
            "file:///local",
        ] {
            assert!(Track::new(url, HeaderMap::new()).is_none());
        }
    }
}
