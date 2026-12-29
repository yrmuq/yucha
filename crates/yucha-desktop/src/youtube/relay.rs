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
    future::{Future, poll_fn},
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout},
};
use url::Url;

const BLOCK: u64 = 1024 * 1024;
const CACHE_BLOCKS: usize = 64;
const STALL: Duration = Duration::from_secs(5);
const MIN_RATE: u64 = 8192;
const RETRIES_MS: [u64; 4] = [0, 100, 300, 700];

fn budget(total: u64, audio: bool) -> (usize, usize) {
    if total <= 25 * BLOCK {
        (if audio { 2 } else { 3 }, 4)
    } else {
        (3, 8)
    }
}

#[derive(Clone)]
pub(super) struct Track {
    url: Url,
    headers: HeaderMap,
    length: Option<u64>,
}

impl Track {
    pub fn new(url: &str, headers: HeaderMap, length: Option<u64>) -> Option<Self> {
        let url = Url::parse(url).ok()?;
        (url.scheme() == "https"
            && url.host_str()?.ends_with(".googlevideo.com")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.path() == "/videoplayback")
            .then_some(Self {
                url,
                headers,
                length: length.filter(|&n| n > 0),
            })
    }

    async fn download(
        &self,
        client: &Client,
        size: &OnceLock<u64>,
        start: u64,
        mut end: u64,
        data: &watch::Sender<Progress>,
    ) -> Result<(), Error> {
        if let Some(total) = size.get() {
            end = end.min(total - 1);
        }
        let mut offset = start + data.borrow().bytes.len() as u64;
        for delay in RETRIES_MS {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let request = client
                .get(self.url.clone())
                .headers(self.headers.clone())
                .header(RANGE, format!("bytes={offset}-{end}"))
                .header(ACCEPT_ENCODING, "identity")
                .send();
            let Ok(Ok(mut response)) = timeout(Duration::from_secs(10), request).await else {
                continue;
            };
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
            data.send_modify(|p| p.bytes.reserve_exact((end - offset + 1) as usize));
            let mut checkpoint = (Instant::now(), offset);
            while let Ok(Ok(Some(bytes))) = timeout(STALL, response.chunk()).await {
                if bytes.len() as u64 > end - offset + 1 {
                    return Err(Error::Playback);
                }
                data.send_modify(|progress| progress.bytes.extend_from_slice(&bytes));
                offset += bytes.len() as u64;
                if offset > end {
                    return Ok(());
                }
                let elapsed = checkpoint.0.elapsed();
                if elapsed >= STALL {
                    if offset - checkpoint.1 < MIN_RATE * elapsed.as_secs() {
                        break;
                    }
                    checkpoint = (Instant::now(), offset);
                }
            }
        }
        Err(Error::Playback)
    }

    async fn prepare(
        &self,
        client: &Client,
        audio: bool,
        check_next: bool,
    ) -> Result<Media, Error> {
        let shared = Arc::new(Scheduler::default());
        let mut progress = shared.prime(0);
        let last_block = |total: u64| {
            let count = if check_next {
                2
            } else {
                budget(total, audio).0
            };
            (count as u64 - 1).min((total - 1) / BLOCK) * BLOCK
        };
        // Exact track sizes allow parallel startup. Every response must confirm the same size.
        if let Some(total) = self.length {
            shared.size.set(total).unwrap();
            shared.prime(last_block(total));
        }
        let media = Media {
            worker: tokio::spawn(shared.clone().run(self.clone(), client.clone(), audio)),
            shared,
        };
        {
            let header = available(&mut progress, 7).await?;
            if !header.bytes.starts_with(b"\x1aE\xdf\xa3")
                && header.bytes.get(4..8) != Some(b"ftyp")
            {
                return Err(Error::Playback);
            }
        }
        let total = *media.shared.size.get().ok_or(Error::Playback)?;
        let last = last_block(total);
        let mut next = media.shared.prime(last);
        if check_next {
            // Do not publish a prepared source before both ranges finish.
            let complete = async |progress: &mut watch::Receiver<Progress>, pos: u64| {
                let end = (total - pos).min(BLOCK) as usize;
                drop(available(progress, end - 1).await?);
                Ok::<_, Error>(())
            };
            tokio::try_join!(complete(&mut progress, 0), complete(&mut next, last))?;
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

#[derive(Clone)]
struct Block {
    start: u64,
    data: watch::Sender<Progress>,
}

#[derive(Default)]
struct Cache {
    blocks: VecDeque<Block>,
    readers: Vec<(u64, u64)>,
    warm: u64,
}

impl Cache {
    fn block(&mut self, start: u64) -> Block {
        let block = self
            .blocks
            .iter()
            .position(|b| b.start == start)
            .and_then(|i| self.blocks.remove(i))
            .unwrap_or_else(|| Block {
                start,
                data: watch::channel(Progress::default()).0,
            });
        if self.blocks.len() == CACHE_BLOCKS {
            // At most twelve clients can have a block pinned.
            if let Some(i) = self
                .blocks
                .iter()
                .position(|b| !self.readers.iter().any(|&(s, _)| s == b.start))
            {
                self.blocks.remove(i);
            }
        }
        self.blocks.push_back(block.clone());
        block
    }

    fn plan(&mut self, total: u64, audio: bool) -> Vec<(Block, u64)> {
        let (parallel, ahead) = budget(total, audio);
        let mut candidates: Vec<_> = self.readers.iter().rev().copied().collect();
        candidates.extend(
            (0..self.warm)
                .step_by(BLOCK as usize)
                .map(|pos| (pos, total - 1)),
        );
        for &(start, end) in self.readers.iter().rev() {
            candidates.extend(
                (start..=end)
                    .step_by(BLOCK as usize)
                    .skip(1)
                    .take(ahead)
                    .map(|pos| (pos, end)),
            );
        }
        let mut jobs: Vec<(Block, u64)> = Vec::with_capacity(parallel);
        for (start, end) in candidates {
            if jobs.iter().any(|(b, _)| b.start == start) {
                continue;
            }
            let block = self.block(start);
            let last = end.min(start.saturating_add(BLOCK - 1));
            let pending = {
                let progress = block.data.borrow();
                progress.failed.is_none() && progress.bytes.len() < (last - start + 1) as usize
            };
            if pending {
                jobs.push((block, last));
                if jobs.len() == parallel {
                    break;
                }
            }
        }
        jobs
    }
}

#[derive(Default)]
struct Scheduler {
    size: OnceLock<u64>,
    cache: Mutex<Cache>,
    changed: Notify,
}

type Download<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

impl Scheduler {
    async fn run(self: Arc<Self>, track: Track, client: Client, audio: bool) {
        let mut active: Vec<(watch::Sender<Progress>, Download<'_>)> = Vec::new();
        loop {
            let total = self.size.get().copied().unwrap_or(BLOCK);
            let plan = self.cache.lock().unwrap().plan(total, audio);
            // Dropping a speculative request frees its slot while the cache retains its bytes.
            active.retain(|(data, _)| plan.iter().any(|(b, _)| b.data.same_channel(data)));
            for (block, end) in plan {
                if active
                    .iter()
                    .any(|(data, _)| data.same_channel(&block.data))
                {
                    continue;
                }
                let (track, client, size) = (&track, &client, &self.size);
                active.push((
                    block.data.clone(),
                    Box::pin(async move {
                        if let Err(e) = track
                            .download(client, size, block.start, end, &block.data)
                            .await
                        {
                            block.data.send_modify(|p| p.failed = Some(e));
                        }
                    }),
                ));
            }
            let finished = poll_fn(|cx| {
                for (i, (_, task)) in active.iter_mut().enumerate() {
                    if task.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(i);
                    }
                }
                Poll::Pending
            });
            tokio::select! {
                _ = self.changed.notified() => (),
                i = finished => drop(active.swap_remove(i)),
            }
        }
    }

    fn prime(&self, start: u64) -> watch::Receiver<Progress> {
        let mut cache = self.cache.lock().unwrap();
        cache.warm = start + BLOCK;
        let progress = cache.block(start).data.subscribe();
        self.changed.notify_one();
        progress
    }

    fn window(&self, offset: u64, end: u64) -> Reader<'_> {
        let mut cache = self.cache.lock().unwrap();
        let mut start = offset / BLOCK * BLOCK;
        // A short probe should not wait for the preceding bytes of a cold block.
        if offset > start
            && end - offset < BLOCK / 4
            && !cache.blocks.iter().filter(|b| b.start == start).any(|b| {
                let state = b.data.borrow();
                state.failed.is_some() || state.bytes.len() as u64 > offset - start
            })
        {
            start = offset;
        }
        let progress = cache.block(start).data.subscribe();
        cache.warm = 0;
        cache.readers.push((start, end));
        self.changed.notify_one();
        Reader {
            start,
            end,
            progress,
            scheduler: self,
        }
    }
}

struct Reader<'a> {
    start: u64,
    end: u64,
    progress: watch::Receiver<Progress>,
    scheduler: &'a Scheduler,
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        let mut cache = self.scheduler.cache.lock().unwrap();
        if let Some(i) = cache
            .readers
            .iter()
            .position(|&entry| entry == (self.start, self.end))
        {
            cache.readers.remove(i);
        }
        self.scheduler.changed.notify_one();
    }
}

struct Media {
    shared: Arc<Scheduler>,
    worker: JoinHandle<()>,
}

impl Drop for Media {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

impl Media {
    async fn send(
        &self,
        socket: &mut tokio::net::tcp::WriteHalf<'_>,
        mut offset: u64,
        end: u64,
        failed: &AtomicBool,
    ) -> Result<(), Error> {
        let mut block = self.shared.window(offset, end);
        loop {
            let last = end.min(block.start.saturating_add(BLOCK - 1));
            while offset <= last {
                let from = (offset - block.start) as usize;
                let bytes = {
                    let state = available(&mut block.progress, from)
                        .await
                        .inspect_err(|_| {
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
            if offset > end {
                return Ok(());
            }
            block = self.shared.window(offset, end);
        }
    }
}

async fn write(socket: &mut (impl AsyncWriteExt + Unpin), bytes: &[u8]) -> Result<(), Error> {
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
    audio: &[Track],
) -> Result<Arc<Relay>, Error> {
    serve(client, video, audio, false).await
}

pub(super) async fn start_checked(
    client: &Client,
    video: &Track,
    audio: &[Track],
) -> Result<Arc<Relay>, Error> {
    serve(client, video, audio, true).await
}

async fn serve(
    client: &Client,
    video: &Track,
    audio: &[Track],
    check_next: bool,
) -> Result<Arc<Relay>, Error> {
    let (video, audio) = tokio::try_join!(video.prepare(client, false, check_next), async {
        if audio.is_empty() {
            return Ok(None);
        }
        // Keep the video download alive if one encoding of the selected audio is unavailable.
        for track in audio.iter().take(3) {
            if let Ok(media) = track.prepare(client, true, check_next).await {
                return Ok(Some(media));
            }
        }
        Err(Error::Playback)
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
        let total = *media.shared.size.get().ok_or(Error::Playback)?;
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
        if method == "HEAD" {
            return Ok(());
        }
        let (mut reader, mut writer) = socket.split();
        let result = tokio::select! {
            biased;
            _ = reader.read_u8() => return Ok(()),
            result = media.send(&mut writer, start, end, &self.failed) => result,
        };
        if let Err(err) = result {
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
            length: None,
        };
        (track, server, Client::builder().no_proxy().build().unwrap())
    }

    async fn incoming(server: &TcpListener) -> (TcpStream, String) {
        let (mut socket, _) = timeout(Duration::from_secs(3), server.accept())
            .await
            .unwrap()
            .unwrap();
        let mut buf = Vec::new();
        while !buf.ends_with(b"\r\n\r\n") {
            buf.push(socket.read_u8().await.unwrap());
        }
        let message = String::from_utf8(buf).unwrap().to_ascii_lowercase();
        let range = message
            .lines()
            .find_map(|s| s.strip_prefix("range: bytes="))
            .unwrap()
            .to_string();
        (socket, range)
    }

    async fn request(server: &TcpListener, expected: &str) -> TcpStream {
        let (socket, range) = incoming(server).await;
        assert_eq!(range, expected);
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
    async fn unavailable_audio_encoding_does_not_restart_the_video() {
        let (video, video_server, client) = origin().await;
        let (first, failed_server, _) = origin().await;
        let (second, audio_server, _) = origin().await;
        let answer = async |server: &TcpListener| {
            let mut socket = request(server, "0-1048575").await;
            reply(&mut socket, "0-7/8", 8, HEADER).await;
        };
        let reject = async {
            let mut socket = request(&failed_server, "0-1048575").await;
            socket
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        };
        let tracks = [first, second];
        let (relay, _, _, _) = tokio::join!(
            start_checked(&client, &video, &tracks),
            answer(&video_server),
            reject,
            answer(&audio_server),
        );
        let relay = relay.unwrap();
        assert!(relay.source.contains("audio"));
        assert!(!relay.failed.load(Ordering::Acquire));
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
        let relay = timeout(Duration::from_secs(3), start(&client, &track, &[]))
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
        let relay = start(&client, &track, &[]).await.unwrap();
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
        let result = track
            .download(&client, &OnceLock::new(), 0, BLOCK - 1, &tx)
            .await;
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
            request(&server, "1048576-2097151")
                .await
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let relay = start(&client, &track, &[]).await.unwrap();
        upstream.await.unwrap();
        assert!(!relay.failed.load(Ordering::Acquire));
        let mut response = client
            .get(&relay.source)
            .header(RANGE, "bytes=1048576-")
            .send()
            .await
            .unwrap();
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
    fn prefetch_respects_track_size_and_preserves_active_cache_entries() {
        for (total, audio, slots, ahead) in [
            (25 * BLOCK, true, 2, 4),
            (25 * BLOCK, false, 3, 4),
            (25 * BLOCK + 1, true, 3, 8),
        ] {
            let mut cache = Cache::default();
            cache.readers.push((0, total - 1));
            let first = cache.block(0);
            assert_eq!(cache.plan(total, audio).len(), slots);
            for _ in 0..=ahead {
                for (block, _) in cache.plan(total, audio) {
                    block
                        .data
                        .send_modify(|p| p.bytes.resize(BLOCK as usize, 0));
                }
            }
            assert_eq!(cache.blocks.len(), ahead + 1);
            for i in 1..=CACHE_BLOCKS as u64 {
                cache.block(i * BLOCK);
            }
            assert_eq!(cache.blocks.len(), CACHE_BLOCKS);
            assert!(cache.block(0).data.same_channel(&first.data));
        }
    }

    #[tokio::test]
    async fn short_seek_preempts_prefetch_and_disconnect_releases_the_origin() {
        let (track, server, client) = origin().await;
        let serving = client.clone();
        let relay = tokio::spawn(async move { start(&serving, &track, &[]).await.unwrap() });
        let mut first = request(&server, "0-1048575").await;
        reply(&mut first, "0-1048575/41943040", 1048576, HEADER).await;
        let relay = relay.await.unwrap();
        let (a, _) = incoming(&server).await;
        let (b, _) = incoming(&server).await;
        let mut playing = client.get(&relay.source).send().await.unwrap();
        assert_eq!(playing.chunk().await.unwrap().unwrap().as_ref(), HEADER);
        let seek = client
            .get(&relay.source)
            .header(RANGE, "bytes=33554432-33554435")
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .unwrap();
        let mut urgent = request(&server, "33554432-33554435").await;
        reply(&mut urgent, "33554432-33554435/41943040", 4, b"seek").await;
        assert_eq!(seek.bytes().await.unwrap().as_ref(), b"seek");
        drop(playing);
        timeout(Duration::from_secs(2), first.read_u8())
            .await
            .unwrap()
            .unwrap_err();
        drop((a, b));
        assert!(!relay.failed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn reopening_after_disconnect_preserves_the_partial_block() {
        let (track, server, client) = origin().await;
        let serving = client.clone();
        let relay = tokio::spawn(async move { start(&serving, &track, &[]).await.unwrap() });
        let mut first = request(&server, "0-1048575").await;
        reply(&mut first, "0-11/12", 12, HEADER).await;
        let relay = relay.await.unwrap();
        let mut playing = client.get(&relay.source).send().await.unwrap();
        assert_eq!(playing.chunk().await.unwrap().unwrap().as_ref(), HEADER);
        drop(playing);
        timeout(Duration::from_secs(2), first.read_u8())
            .await
            .unwrap()
            .unwrap_err();
        let resumed = client
            .get(&relay.source)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .unwrap();
        reply(&mut request(&server, "8-11").await, "8-11/12", 4, b"tail").await;
        assert_eq!(
            resumed.bytes().await.unwrap().as_ref(),
            b"\x1aE\xdf\xa3headtail"
        );
        assert!(!relay.failed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn a_stalled_response_retries_from_the_first_missing_byte() {
        let (track, server, client) = origin().await;
        let upstream = tokio::spawn(async move {
            let mut stalled = request(&server, "0-1048575").await;
            reply(&mut stalled, "0-11/12", 12, HEADER).await;
            timeout(STALL + Duration::from_secs(2), stalled.read_u8())
                .await
                .unwrap()
                .unwrap_err();
            reply(&mut request(&server, "8-11").await, "8-11/12", 4, b"tail").await;
        });
        let relay = start(&client, &track, &[]).await.unwrap();
        let data = client
            .get(&relay.source)
            .timeout(STALL + Duration::from_secs(3))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(data.as_ref(), b"\x1aE\xdf\xa3headtail");
        upstream.await.unwrap();
    }

    #[tokio::test]
    async fn background_check_rejects_a_denied_second_range() {
        let (track, server, client) = origin().await;
        let upstream = tokio::spawn(async move {
            let mut first = request(&server, "0-1048575").await;
            reply(&mut first, "0-1048575/2097152", 1048576, HEADER).await;
            request(&server, "1048576-2097151")
                .await
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        assert!(matches!(
            start_checked(&client, &track, &[]).await,
            Err(Error::Playback)
        ));
        upstream.await.unwrap();
    }

    #[tokio::test]
    async fn background_check_does_not_publish_an_incomplete_second_range() {
        let (track, server, client) = origin().await;
        let serving = client.clone();
        let relay = tokio::spawn(async move { start_checked(&serving, &track, &[]).await });
        let mut first = request(&server, "0-1048575").await;
        reply(&mut first, "0-1048575/1048580", 1048576, HEADER).await;
        let mut second = request(&server, "1048576-1048579").await;
        reply(&mut second, "1048576-1048579/1048580", 4, b"t").await;
        first
            .write_all(&vec![0; BLOCK as usize - HEADER.len()])
            .await
            .unwrap();
        drop(second);
        request(&server, "1048577-1048579")
            .await
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        assert!(matches!(relay.await.unwrap(), Err(Error::Playback)));
    }

    #[tokio::test]
    async fn known_size_parallelizes_startup_and_rejects_a_changed_length() {
        let (mut track, server, client) = origin().await;
        track.length = Some(3 * BLOCK);
        let task = tokio::spawn(async move { start(&client, &track, &[]).await });
        let mut requests = Vec::new();
        for _ in 0..3 {
            requests.push(incoming(&server).await);
        }
        let (mut first, _) = requests
            .into_iter()
            .find(|(_, range)| range == "0-1048575")
            .unwrap();
        reply(&mut first, "0-1048575/4194304", 1048576, HEADER).await;
        assert!(matches!(task.await.unwrap(), Err(Error::Playback)));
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
            assert!(Track::new(url, HeaderMap::new(), None).is_none());
        }
    }
}
