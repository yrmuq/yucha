// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! A short-lived loopback origin for mpv. Only the two selected upstream
//! tracks are reachable. Probes and later byte ranges use the same client.

pub(super) mod segments;

use super::Error;
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, HeaderMap, RANGE},
};
use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    task::Poll,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, Semaphore, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout},
};
use url::Url;

const BLOCK: u64 = 1024 * 1024;
// Shared by the playing item and any speculative work on the next one.
static DOWNLOADS: Semaphore = Semaphore::const_new(6);
const CACHE_BLOCKS: usize = 64;
const STALL: Duration = Duration::from_secs(5);
const MIN_RATE: u64 = 8192;
const VIDEO_MIN_RATE: u64 = 24 * 1024;
const RETRIES_MS: [u64; 5] = [0, 150, 400, 900, 1500];

fn budget(total: u64) -> (usize, usize) {
    if total <= 25 * BLOCK { (2, 4) } else { (3, 8) }
}

fn min_rate(total: Option<u64>) -> u64 {
    if total.is_some_and(|size| size > 25 * BLOCK) {
        VIDEO_MIN_RATE
    } else {
        MIN_RATE
    }
}

fn transient_block_error(error: Error) -> bool {
    matches!(error, Error::Playback | Error::Network | Error::Timeout)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Encoding(u32, Option<u64>);

#[derive(Clone)]
pub(super) struct Track {
    itag: u32,
    url: Url,
    headers: HeaderMap,
    length: Option<u64>,
    available_at: Option<std::time::Instant>,
}

fn media_url(url: &Url) -> bool {
    crate::youtube::segments::is_media_url(url)
}

fn allowed_redirect(previous: &[Url], target: &Url) -> bool {
    use crate::youtube::segments::is_hls_url;

    (1..=4).contains(&previous.len())
        && ((media_url(target) && previous.iter().all(media_url))
            || (is_hls_url(target) && previous.iter().all(is_hls_url)))
}

pub(super) fn media_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|step| {
        if allowed_redirect(step.previous(), step.url()) {
            step.follow()
        } else {
            step.stop()
        }
    })
}

impl Track {
    pub fn encoding(&self) -> Encoding {
        Encoding(self.itag, self.length)
    }

    pub fn new(url: &str, headers: HeaderMap, length: Option<u64>, itag: u32) -> Option<Self> {
        let url = Url::parse(url).ok()?;
        media_url(&url).then_some(Self {
            itag,
            url,
            headers,
            length: length.filter(|&n| n > 0),
            available_at: None,
        })
    }

    pub fn with_available_at(mut self, at: Option<std::time::Instant>) -> Self {
        self.available_at = at;
        self
    }

    pub fn available_at(&self) -> Option<std::time::Instant> {
        self.available_at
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
        let mut failures = 0;
        // A successful short range is progress. Limit fragmentation separately from retries.
        for _ in 0..32 {
            let Some(&delay) = RETRIES_MS.get(failures) else {
                break;
            };
            failures += 1;
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let _slot = DOWNLOADS.acquire().await.map_err(|_| Error::Playback)?;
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
            if status == StatusCode::TOO_MANY_REQUESTS {
                return Err(Error::TryLater);
            }
            if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
                return Err(Error::MediaDenied);
            }
            let (first, last, total) = response_span(&response)?;
            if first != offset
                || last < first
                || last > end
                || last >= total
                || response
                    .content_length()
                    .is_some_and(|n| n != last - first + 1)
                || *size.get_or_init(|| total) != total
            {
                return Err(Error::Playback);
            }
            end = end.min(total - 1);
            data.send_modify(|p| p.bytes.reserve_exact((end - offset + 1) as usize));
            let mut checkpoint = (Instant::now(), offset);
            while let Ok(Ok(Some(bytes))) = timeout(STALL, response.chunk()).await {
                if bytes.len() as u64 > last - offset + 1 {
                    return Err(Error::Playback);
                }
                data.send_modify(|progress| progress.bytes.extend_from_slice(&bytes));
                offset += bytes.len() as u64;
                if offset > end {
                    return Ok(());
                }
                if offset > last {
                    failures -= 1;
                    break;
                }
                let elapsed = checkpoint.0.elapsed();
                if elapsed >= STALL {
                    let floor = min_rate(size.get().copied().or(self.length));
                    if offset - checkpoint.1 < floor * elapsed.as_secs() {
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
        check_next: bool,
        eager: bool,
    ) -> Result<Media, Error> {
        let shared = Arc::new(Scheduler::default());
        let mut progress = shared.prime(0);
        let last_block = |total: u64| {
            let count = if check_next { 2 } else { budget(total).0 };
            (count as u64 - 1).min((total - 1) / BLOCK) * BLOCK
        };
        // Exact track sizes allow parallel startup. Every response must confirm the same size.
        if let Some(total) = self.length {
            shared.size.set(total).unwrap();
            // While several encodings compete, reserve slots for their first bytes.
            if eager {
                shared.prime(last_block(total));
            }
        }
        let media = Media {
            failure: shared.failure.clone(),
            encoding: self.encoding(),
            worker: tokio::spawn(shared.clone().run(self.clone(), client.clone())),
            shared,
        };
        {
            // A parallel range can be rejected while the first bytes are still in flight.
            let header = tokio::select! {
                biased;
                error = media.shared.rejected() => return Err(error),
                result = available(&mut progress, 7) => result?,
            };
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

fn response_span(response: &reqwest::Response) -> Result<(u64, u64, u64), Error> {
    if response.status() == StatusCode::OK && !response.headers().contains_key(CONTENT_RANGE) {
        let total = response
            .content_length()
            .filter(|&n| n > 0)
            .ok_or(Error::Playback)?;
        return Ok((0, total - 1, total));
    }
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return Err(Error::Playback);
    }
    let range = response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .ok_or(Error::Playback)?;
    let (span, total) = range
        .strip_prefix("bytes ")
        .and_then(|r| r.split_once('/'))
        .ok_or(Error::Playback)?;
    let (first, last) = span.split_once('-').ok_or(Error::Playback)?;
    let number = |s: &str| s.parse::<u64>().map_err(|_| Error::Playback);
    Ok((number(first)?, number(last)?, number(total)?))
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

    fn plan(&mut self, total: u64) -> Vec<(Block, u64)> {
        let (parallel, ahead) = budget(total);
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
    failure: Arc<OnceLock<Error>>,
    failed: Notify,
}

type Download<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

impl Scheduler {
    async fn rejected(&self) -> Error {
        if let Some(&error) = self.failure.get() {
            return error;
        }
        self.failed.notified().await;
        *self.failure.get().unwrap()
    }

    fn reject_startup(&self, start: u64, error: Error) {
        if start > BLOCK {
            return;
        }
        // Only report failures on the startup path. A seek may abandon a speculative range.
        let cache = self.cache.lock().unwrap();
        if (start < cache.warm
            || cache
                .readers
                .iter()
                .any(|&(first, last)| first <= start && start <= last))
            && self.failure.set(error).is_ok()
        {
            self.failed.notify_one();
        }
    }

    async fn run(self: Arc<Self>, track: Track, client: Client) {
        let mut active: Vec<(watch::Sender<Progress>, Download<'_>)> = Vec::new();
        loop {
            let total = self.size.get().copied().unwrap_or(BLOCK);
            let plan = self.cache.lock().unwrap().plan(total);
            // Dropping a speculative request frees its slot while the cache retains its bytes.
            active.retain(|(data, _)| plan.iter().any(|(b, _)| b.data.same_channel(data)));
            for (block, end) in plan {
                if active
                    .iter()
                    .any(|(data, _)| data.same_channel(&block.data))
                {
                    continue;
                }
                let (track, client, shared) = (&track, &client, self.as_ref());
                active.push((
                    block.data.clone(),
                    Box::pin(async move {
                        if let Err(e) = track
                            .download(client, &shared.size, block.start, end, &block.data)
                            .await
                        {
                            shared.reject_startup(block.start, e);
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
        let block = cache.block(start);
        // Retry transient speculative failures when active playback reaches the block,
        // preserving any prefix bytes already received.
        if block
            .data
            .borrow()
            .failed
            .is_some_and(transient_block_error)
        {
            block.data.send_modify(|p| p.failed = None);
        }
        let progress = block.data.subscribe();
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
    failure: Arc<OnceLock<Error>>,
    encoding: Encoding,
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
    ) -> Result<(), Error> {
        let mut block = self.shared.window(offset, end);
        loop {
            let last = end.min(block.start.saturating_add(BLOCK - 1));
            while offset <= last {
                let from = (offset - block.start) as usize;
                let bytes = {
                    let state = available(&mut block.progress, from)
                        .await
                        .inspect_err(|&err| {
                            let _ = self.failure.set(err);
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

#[derive(Clone, Default)]
pub struct Recovery {
    video: Option<Encoding>,
    audio: Option<Encoding>,
    limited: bool,
}

impl Recovery {
    pub(super) fn segmented(&self) -> bool {
        [self.video, self.audio]
            .into_iter()
            .flatten()
            .any(|id| id.0 == 0)
    }

    pub(super) fn limited(&self) -> bool {
        self.limited
    }

    pub(super) fn avoid(&self, track: &Track, audio: bool) -> bool {
        let failed = if audio { self.audio } else { self.video };
        failed == Some(track.encoding())
    }
}

pub(super) struct Relay {
    pub source: String,
    video: (Encoding, Arc<OnceLock<Error>>),
    audio: Option<(Encoding, Arc<OnceLock<Error>>)>,
    handle: JoinHandle<()>,
}

impl Relay {
    pub fn failure(&self) -> Option<Error> {
        let errors = [
            self.video.1.get(),
            self.audio.as_ref().and_then(|a| a.1.get()),
        ];
        if errors.contains(&Some(&Error::TryLater)) {
            return Some(Error::TryLater);
        }
        errors.into_iter().flatten().copied().next()
    }

    pub fn recovery(&self) -> Recovery {
        let video = self.video.1.get();
        let audio = self.audio.as_ref().and_then(|a| a.1.get());
        // When mpv stalls without an upstream error, either track may be responsible.
        let stalled = video.is_none() && audio.is_none();
        Recovery {
            video: (stalled || video.is_some()).then_some(self.video.0),
            audio: self
                .audio
                .as_ref()
                .filter(|_| stalled || audio.is_some())
                .map(|a| a.0),
            limited: self.failure() == Some(Error::TryLater),
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[cfg(test)]
async fn start(client: &Client, video: &Track, audio: &[Track]) -> Result<Arc<Relay>, Error> {
    start_candidates(
        client,
        &[video],
        &audio.iter().collect::<Vec<_>>(),
        false,
        None,
    )
    .await
    .map(|p| p.0)
}

#[cfg(test)]
async fn start_checked(
    client: &Client,
    video: &Track,
    audio: &[Track],
) -> Result<Arc<Relay>, Error> {
    start_candidates(
        client,
        &[video],
        &audio.iter().collect::<Vec<_>>(),
        true,
        None,
    )
    .await
    .map(|p| p.0)
}

type Selected = (usize, Media);

#[derive(Clone, Copy)]
struct Startup {
    check_next: bool,
    deadline: Option<Instant>,
}

impl Startup {
    fn remaining(self, more: bool) -> Option<Duration> {
        let left = self
            .deadline
            .map(|until| until.saturating_duration_since(Instant::now()));
        if more {
            let per_track = Duration::from_secs(4);
            Some(left.map_or(per_track, |d| d.min(per_track)))
        } else {
            left
        }
    }
}

// Start the preferred encoding alone. If it stalls, try an alternative without
// abandoning the first. Dropping the other futures cancels their outstanding I/O.
pub(super) async fn first_ready<T, F: Future<Output = Result<T, Error>>>(
    count: usize,
    parallel: usize,
    delay: Duration,
    attempt: impl Fn(usize) -> F,
    retry: impl Fn(Error) -> bool,
    mut failure: Error,
) -> Result<T, Error> {
    let mut pending: Vec<Pin<Box<F>>> = Vec::new();
    let mut next = 0;
    let mut due = Instant::now();
    loop {
        if pending.is_empty() && next == count {
            return Err(failure);
        }
        let may_start = next < count && pending.len() < parallel;
        if may_start && (pending.is_empty() || due <= Instant::now()) {
            pending.push(Box::pin(attempt(next)));
            next += 1;
            due = Instant::now() + delay;
        }
        let may_start = next < count && pending.len() < parallel;
        let done = poll_fn(|cx| {
            let mut ready = None;
            let mut failed = false;
            for i in (0..pending.len()).rev() {
                if let Poll::Ready(result) = pending[i].as_mut().poll(cx) {
                    drop(pending.remove(i));
                    match result {
                        // Prefer the earlier track on a tie. Never ignore a rate limit.
                        Ok(value) => ready = Some(value),
                        Err(error) if retry(error) => {
                            failed = true;
                            if failure != Error::MediaDenied {
                                failure = error;
                            }
                        }
                        Err(error) => return Poll::Ready(Err(error)),
                    }
                }
            }
            if ready.is_some() || failed {
                Poll::Ready(Ok(ready))
            } else {
                Poll::Pending
            }
        });
        tokio::select! {
            biased;
            result = done => {
                if let Some(value) = result? {
                    return Ok(value);
                }
                due = Instant::now();
            }
            _ = tokio::time::sleep_until(due), if may_start => {}
        }
    }
}

async fn first_available(
    client: &Client,
    tracks: &[&Track],
    startup: Startup,
    start: usize,
    failure: Error,
) -> Result<Selected, Error> {
    if failure == Error::TryLater {
        return Err(failure);
    }
    let count = tracks.len().saturating_sub(start);
    let eager = startup.check_next || count <= 1;
    let attempt = |offset: usize| async move {
        let index = start + offset;
        let prepare = tracks[index].prepare(client, startup.check_next, eager);
        let result = if let Some(left) = startup.remaining(index + 1 < tracks.len()) {
            if left.is_zero() {
                return Err(Error::Playback);
            }
            timeout(left, prepare).await.unwrap_or(Err(Error::Playback))
        } else {
            prepare.await
        };
        result.map(|media| (index, media))
    };
    first_ready(
        count,
        if eager { 1 } else { count },
        Duration::from_millis(550),
        attempt,
        |error| matches!(error, Error::Playback | Error::MediaDenied | Error::Timeout),
        failure,
    )
    .await
}

// Keep a ready track warm while its counterpart opens. A rejection during that time
// advances only the affected track. Once both headers are valid, hand off immediately.
async fn choose(
    client: &Client,
    videos: &[&Track],
    audio: &[&Track],
    startup: Startup,
) -> Result<(Selected, Option<Media>), Error> {
    async fn rejected(selected: &Option<Selected>) -> (usize, Error) {
        let Some((index, media)) = selected else {
            return std::future::pending().await;
        };
        (index + 1, media.shared.rejected().await)
    }
    let mut video = None;
    let mut sound = None;
    let mut open_video =
        std::pin::pin!(first_available(client, videos, startup, 0, Error::Playback));
    let mut open_audio =
        std::pin::pin!(first_available(client, audio, startup, 0, Error::Playback));
    loop {
        tokio::select! {
            biased;
            (next, error) = rejected(&video) => {
                video = None;
                open_video.set(first_available(client, videos, startup, next, error));
            }
            (next, error) = rejected(&sound) => {
                sound = None;
                open_audio.set(first_available(client, audio, startup, next, error));
            }
            result = &mut open_video, if video.is_none() => video = Some(result?),
            result = &mut open_audio, if !audio.is_empty() && sound.is_none() => sound = Some(result?),
            _ = std::future::ready(()), if video.is_some() && (audio.is_empty() || sound.is_some()) => {
                return Ok((video.unwrap(),sound.map(|(_, media)| media)));
            }
        }
    }
}

pub(super) async fn start_candidates(
    client: &Client,
    videos: &[&Track],
    audio: &[&Track],
    check_next: bool,
    limit: Option<Duration>,
) -> Result<(Arc<Relay>, usize), Error> {
    let socket = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| Error::Playback)?;
    // Both tracks and every replacement share this deadline, including the final encoding.
    let startup = Startup {
        check_next,
        deadline: limit.map(|d| Instant::now() + d),
    };
    let ((selected, video), audio) = choose(client, videos, audio, startup).await?;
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
    let state = |media: &Media| (media.encoding, media.failure.clone());
    let video_state = state(&video);
    let audio_state = audio.as_ref().map(state);
    let origin = Arc::new(Origin { path, video, audio });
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
    Ok((
        Arc::new(Relay {
            source,
            handle,
            video: video_state,
            audio: audio_state,
        }),
        selected,
    ))
}

struct Origin {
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
            result = media.send(&mut writer, start, end) => result,
        };
        if let Err(err) = result {
            if media.failure.get().is_some() {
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
            itag: 1,
            url: format!("http://{}/videoplayback", server.local_addr().unwrap())
                .parse()
                .unwrap(),
            headers: HeaderMap::new(),
            length: None,
            available_at: None,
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
    async fn stalled_encodings_do_not_delay_a_healthy_soundtrack() {
        let (video, screen, client) = origin().await;
        let (first, _one, _) = origin().await;
        let (second, _two, _) = origin().await;
        let (good, ready, _) = origin().await;
        let video = [&video];
        let audio = [&first, &second, &good];
        let reply_track = async |server: &TcpListener| {
            reply(&mut request(server, "0-1048575").await, "0-7/8", 8, HEADER).await;
        };
        let (result, _, _) = timeout(Duration::from_secs(4), async {
            tokio::join!(
                start_candidates(&client, &video, &audio, false, None),
                reply_track(&screen),
                reply_track(&ready)
            )
        })
        .await
        .unwrap();
        let (relay, _) = result.unwrap();
        assert!(relay.source.contains("audio"));
        assert!(relay.failure().is_none());
    }

    #[tokio::test]
    async fn alternatives_leave_a_responsive_primary_alone() {
        let (track, server, client) = origin().await;
        let (other, unused, _) = origin().await;
        let videos = [&track, &other];
        let serve = async {
            reply(&mut request(&server, "0-1048575").await, "0-7/8", 8, HEADER).await;
        };
        let (result, _) = tokio::join!(start_candidates(&client, &videos, &[], false, None), serve);
        let (_relay, selection) = result.unwrap();
        assert_eq!(selection, 0);
        assert!(
            timeout(Duration::from_millis(30), unused.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_delayed_preferred_track_can_still_win_and_cancel_the_probe() {
        let (mut track, server, client) = origin().await;
        let (mut other, alternate, _) = origin().await;
        track.length = Some(8);
        other.length = Some(8);
        let videos = [&track, &other];
        let serve = async {
            let mut first = request(&server, "0-7").await;
            let spare = request(&alternate, "0-7").await;
            reply(&mut first, "0-7/8", 8, HEADER).await;
            spare
        };
        let (result, mut spare) =
            tokio::join!(start_candidates(&client, &videos, &[], false, None), serve);
        let (_relay, selection) = result.unwrap();
        assert_eq!(selection, 0);
        timeout(Duration::from_secs(2), spare.read_u8())
            .await
            .unwrap()
            .unwrap_err();
    }

    #[tokio::test]
    async fn background_work_has_one_attempt_and_an_immediate_error_skips_the_delay() {
        let result = timeout(
            Duration::from_secs(2),
            first_ready(
                2,
                1,
                Duration::from_secs(10),
                |i| async move {
                    tokio::task::yield_now().await;
                    if i == 0 { Err(Error::Network) } else { Ok(i) }
                },
                |e| e == Error::Network,
                Error::Unavailable,
            ),
        )
        .await
        .unwrap();
        assert_eq!(result, Ok(1));
    }

    #[tokio::test]
    async fn a_rate_limit_during_an_overlapping_probe_stops_every_attempt() {
        let result = first_ready(
            3,
            2,
            Duration::ZERO,
            |i| async move {
                match i {
                    0 => std::future::pending().await,
                    1 => Err::<(), _>(Error::TryLater),
                    _ => panic!("started another track after a rate limit"),
                }
            },
            |e| e == Error::Playback,
            Error::Playback,
        )
        .await;
        assert_eq!(result, Err(Error::TryLater));
    }

    #[test]
    fn only_a_final_encoding_without_fallback_uses_the_outer_deadline() {
        let last = Startup {
            check_next: false,
            deadline: None,
        };
        assert_eq!(last.remaining(true), Some(Duration::from_secs(4)));
        assert_eq!(last.remaining(false), None);
        let expired = Startup {
            deadline: Some(Instant::now()),
            ..last
        };
        assert_eq!(expired.remaining(true), Some(Duration::ZERO));
        assert_eq!(expired.remaining(false), Some(Duration::ZERO));
    }

    #[tokio::test]
    async fn stalled_last_track_yields_to_the_next_group() {
        let (track, server, client) = origin().await;
        let tracks = [&track];
        let pending = start_candidates(&client, &tracks, &[], false, Some(Duration::from_secs(1)));
        let (result, mut stalled) = timeout(Duration::from_secs(3), async {
            tokio::join!(pending, request(&server, "0-1048575"))
        })
        .await
        .unwrap();
        assert!(matches!(result, Err(Error::Playback)));
        timeout(Duration::from_secs(2), stalled.read_u8())
            .await
            .unwrap()
            .unwrap_err();
    }

    #[tokio::test]
    async fn video_fallback_keeps_the_ready_audio_when_the_first_range_is_rejected() {
        let (first, failed, client) = origin().await;
        let (second, video, _) = origin().await;
        let (sound, audio, _) = origin().await;
        let answer = async |server: &TcpListener| {
            reply(&mut request(server, "0-1048575").await, "0-7/8", 8, HEADER).await;
        };
        let reject = async {
            request(&failed, "0-1048575")
                .await
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        };
        let videos = [&first, &second];
        let tracks = [&sound];
        let (result, _, _, _) = tokio::join!(
            start_candidates(&client, &videos, &tracks, false, None),
            reject,
            answer(&video),
            answer(&audio)
        );
        let (relay, selected) = result.unwrap();
        assert_eq!(selected, 1);
        assert!(relay.source.contains("audio"));
        assert!(relay.failure().is_none());
    }

    #[tokio::test]
    async fn delayed_second_audio_range_does_not_gate_playback_and_can_signal_recovery() {
        let (video, video_server, client) = origin().await;
        let (audio, audio_server, _) = origin().await;
        let (mut alternative, alternate_server, _) = origin().await;
        alternative.itag = 2;
        let formats =
            crate::youtube::Formats::split_fixture(video.clone(), [audio.clone(), alternative]);
        let serving = client.clone();
        let tracks = [audio.clone()];
        let task = tokio::spawn(async move { start(&serving, &video, &tracks).await });
        reply(
            &mut request(&video_server, "0-1048575").await,
            "0-7/8",
            8,
            HEADER,
        )
        .await;
        let mut first = request(&audio_server, "0-1048575").await;
        reply(&mut first, "0-1048575/2097152", 1048576, HEADER).await;
        let mut second = request(&audio_server, "1048576-2097151").await;
        let relay = timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(relay.failure().is_none());
        second
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        timeout(Duration::from_secs(2), async {
            while relay.failure().is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(relay.failure(), Some(Error::MediaDenied));
        assert!(relay.recovery().avoid(&audio, true));
        assert!(!relay.recovery().avoid(&audio, false));

        let mode = crate::youtube::Mode::Recover(relay.recovery());
        let serve = async |server: &TcpListener| {
            reply(&mut request(server, "0-1048575").await, "0-7/8", 8, HEADER).await;
        };
        let (result, _, _) = tokio::join!(
            formats.replace_direct(&client, 720, Some("en"), &mode, None),
            serve(&video_server),
            serve(&alternate_server)
        );
        let stream = result.unwrap();
        assert_eq!(stream.height, 720);
        assert_eq!(stream.audio[stream.selected].key, "en");
        assert_eq!(stream.failure(), None);
        assert!(
            timeout(Duration::from_millis(50), audio_server.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_rejected_audio_range_while_waiting_for_video_selects_the_next_encoding() {
        let (video, video_server, client) = origin().await;
        let (bad, rejected, _) = origin().await;
        let (mut good, ready, _) = origin().await;
        good.itag = 2;
        let task = tokio::spawn(async move { start(&client, &video, &[bad, good]).await });
        let mut v = request(&video_server, "0-1048575").await;
        let mut first = request(&rejected, "0-1048575").await;
        reply(&mut first, "0-1048575/2097152", 1048576, HEADER).await;
        let mut second = request(&rejected, "1048576-2097151").await;
        second
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        reply(&mut request(&ready, "0-1048575").await, "0-7/8", 8, HEADER).await;
        reply(&mut v, "0-7/8", 8, HEADER).await;
        let relay = task.await.unwrap().unwrap();
        assert_eq!(relay.audio.as_ref().unwrap().0.0, 2);
        assert!(relay.failure().is_none());
    }

    #[tokio::test]
    async fn rate_limit_on_the_parallel_block_stops_a_pending_header() {
        let (mut track, server, client) = origin().await;
        track.length = Some(2 * BLOCK);
        let task = tokio::spawn(async move { start(&client, &track, &[]).await });
        let a = incoming(&server).await;
        let b = incoming(&server).await;
        let (_first, mut second) = if a.1 == "0-1048575" {
            (a.0, b.0)
        } else {
            (b.0, a.0)
        };
        second
            .write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        assert!(matches!(
            timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Err(Error::TryLater)
        ));
    }

    #[test]
    fn unrelated_speculative_errors_do_not_invalidate_a_seek() {
        let scheduler = Scheduler::default();
        scheduler.prime(BLOCK);
        let _seek = scheduler.window(12 * BLOCK, 13 * BLOCK - 1);
        scheduler.reject_startup(BLOCK, Error::MediaDenied);
        scheduler.reject_startup(15 * BLOCK, Error::Playback);
        assert!(scheduler.failure.get().is_none());
    }

    #[test]
    fn transient_speculative_block_failure_resets_when_playback_reaches_it() {
        let scheduler = Scheduler::default();
        {
            let mut cache = scheduler.cache.lock().unwrap();
            let block = cache.block(5 * BLOCK);
            block.data.send_modify(|p| {
                p.bytes.extend_from_slice(b"prefix");
                p.failed = Some(Error::Playback);
            });
            let denied = cache.block(6 * BLOCK);
            denied
                .data
                .send_modify(|p| p.failed = Some(Error::MediaDenied));
        }
        let reader = scheduler.window(5 * BLOCK, 6 * BLOCK - 1);
        assert_eq!(reader.progress.borrow().failed, None);
        assert_eq!(reader.progress.borrow().bytes, b"prefix");
        drop(reader);

        let denied_reader = scheduler.window(6 * BLOCK, 7 * BLOCK - 1);
        assert_eq!(
            denied_reader.progress.borrow().failed,
            Some(Error::MediaDenied)
        );
    }

    #[tokio::test]
    async fn rate_limit_stops_fallback() {
        let (track, server, client) = origin().await;
        let (other, unused, _) = origin().await;
        let tracks = [&track, &other];
        let reject = async {
            request(&server, "0-1048575")
                .await
                .write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        };
        let (result, _) = tokio::join!(
            start_candidates(&client, &tracks, &[], false, Some(Duration::from_secs(8))),
            reject
        );
        assert!(matches!(result, Err(Error::TryLater)));
        assert!(
            timeout(Duration::from_millis(20), unused.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn short_ranges_are_contiguous_and_do_not_spend_the_retry_budget() {
        let (track, server, client) = origin().await;
        let answer = async {
            for i in 0..8 {
                let mut socket = request(&server, &format!("{i}-7")).await;
                reply(&mut socket, &format!("{i}-{i}/8"), 1, &HEADER[i..=i]).await;
            }
        };
        let (tx, rx) = watch::channel(Progress::default());
        let size = OnceLock::new();
        let (result, _) = tokio::join!(track.download(&client, &size, 0, 7, &tx), answer);
        result.unwrap();
        assert_eq!(rx.borrow().bytes, HEADER);
    }

    #[tokio::test]
    async fn a_complete_response_only_fits_a_request_for_the_whole_track() {
        for (start, end, ok) in [(0, 7, true), (1, 7, false), (0, 6, false)] {
            let (track, server, client) = origin().await;
            let (tx, rx) = watch::channel(Progress::default());
            let size = OnceLock::new();
            let answer = async {
                let mut socket = request(&server, &format!("{start}-{end}")).await;
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n12345678")
                    .await
                    .unwrap();
            };
            let (result, _) = tokio::join!(track.download(&client, &size, start, end, &tx), answer);
            assert_eq!(result.is_ok(), ok);
            assert_eq!(rx.borrow().bytes.len(), if ok { 8 } else { 0 });
        }
    }

    #[tokio::test]
    async fn invalid_subranges_are_not_forwarded() {
        for range in ["1-7/8", "0-8/9", "0-7/7", "0-6/8"] {
            let (track, server, client) = origin().await;
            let (tx, rx) = watch::channel(Progress::default());
            let size = OnceLock::new();
            let answer = async {
                reply(&mut request(&server, "0-7").await, range, 8, HEADER).await;
            };
            let (result, _) = tokio::join!(track.download(&client, &size, 0, 7, &tx), answer);
            assert_eq!(result, Err(Error::Playback));
            assert!(rx.borrow().bytes.is_empty());
        }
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
        assert!(relay.failure().is_none());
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
        assert!(relay.failure().is_none());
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
        let serving = client.clone();
        let copy = track.clone();
        let task = tokio::spawn(async move { start(&serving, &copy, &[]).await });
        let mut first = request(&server, "0-1048575").await;
        reply(&mut first, "0-1048575/2097152", 1048576, HEADER).await;
        let mut second = request(&server, "1048576-2097151").await;
        let relay = task.await.unwrap().unwrap();
        assert!(relay.failure().is_none());
        let mut response = client
            .get(&relay.source)
            .header(RANGE, "bytes=1048576-")
            .send()
            .await
            .unwrap();
        second
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        timeout(Duration::from_secs(2), async {
            while relay.failure().is_none() {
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
        assert_eq!(relay.failure(), Some(Error::MediaDenied));
        let recovery = relay.recovery();
        assert!(recovery.avoid(&track, false));
        assert!(!recovery.avoid(&track, true));
        let mut alternative = track.clone();
        alternative.itag += 1;
        assert!(!recovery.avoid(&alternative, false));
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
        for (total, slots, ahead) in [(25 * BLOCK, 2, 4), (25 * BLOCK + 1, 3, 8)] {
            let mut cache = Cache::default();
            cache.readers.push((0, total - 1));
            let first = cache.block(0);
            assert_eq!(cache.plan(total).len(), slots);
            for _ in 0..=ahead {
                for (block, _) in cache.plan(total) {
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
        assert!(relay.failure().is_none());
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
        assert!(relay.failure().is_none());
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
            Err(Error::MediaDenied)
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
        assert!(matches!(relay.await.unwrap(), Err(Error::MediaDenied)));
    }

    #[tokio::test]
    async fn known_size_parallelizes_startup_and_rejects_a_changed_length() {
        let (mut track, server, client) = origin().await;
        track.length = Some(3 * BLOCK);
        let task = tokio::spawn(async move { start(&client, &track, &[]).await });
        let mut requests = Vec::new();
        for _ in 0..2 {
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
    fn redirects_stay_within_the_original_media_kind() {
        let media = Url::parse("https://cdn.googlevideo.com/videoplayback").unwrap();
        let other_media = Url::parse("https://other.googlevideo.com/videoplayback").unwrap();
        let hls =
            Url::parse("https://manifest.googlevideo.com/api/manifest/hls_variant/index.m3u8")
                .unwrap();
        let other_hls = Url::parse(
            "https://manifest.googlevideo.com/api/manifest/hls_variant/moved/index.m3u8",
        )
        .unwrap();
        let external =
            Url::parse("https://example.org/api/manifest/hls_variant/index.m3u8").unwrap();
        let video = std::slice::from_ref(&media);
        let playlist = std::slice::from_ref(&hls);
        assert!(allowed_redirect(video, &other_media));
        assert!(allowed_redirect(playlist, &other_hls));
        assert!(!allowed_redirect(video, &hls));
        assert!(!allowed_redirect(playlist, &media));
        assert!(!allowed_redirect(playlist, &external));
        assert!(!allowed_redirect(std::slice::from_ref(&external), &hls));
        let redirects = vec![hls; 5];
        assert!(allowed_redirect(&redirects[..4], &other_hls));
        assert!(!allowed_redirect(&redirects, &other_hls));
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
            assert!(Track::new(url, HeaderMap::new(), None, 1).is_none());
        }
    }
}
