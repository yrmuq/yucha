// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Serve a new VOD playlist containing only local names for the selected media.

use super::{DOWNLOADS, Encoding, Error, Relay, bounds, response_span, write};
use crate::youtube::segments::{Resource, Timeline};
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT_ENCODING, HeaderMap, RANGE},
};
use std::{
    collections::VecDeque,
    fmt::Write,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
    sync::{Semaphore, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

const MAX_PART: usize = 32 * 1024 * 1024;
const LOOKAHEAD: usize = 3;
const SEGMENT_STALL: Duration = Duration::from_secs(5);
const SEGMENT_MIN_RATE: u64 = 8192;
type Bytes = Arc<Vec<u8>>;

fn transient_segment_error(error: Error) -> bool {
    matches!(error, Error::Network | Error::Timeout | Error::Playback)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Init,
    Fragment,
    Transport,
    ProbeAudio,
    Aac,
}

impl Kind {
    fn accepts(self, data: &[u8]) -> bool {
        match self {
            Self::ProbeAudio => Self::Transport.accepts(data) || Self::Aac.accepts(data),
            Self::Aac => packed_audio(data),
            Self::Transport => {
                let (packets, rest) = data.as_chunks::<188>();
                !packets.is_empty()
                    && rest.is_empty()
                    && packets.iter().all(|p| p[0] == 0x47 && p[3] & 0xc0 == 0)
            }
            Self::Init => {
                data.get(4..8) == Some(b"ftyp")
                    && mp4_boxes(data, b"moov")
                    && !data
                        .windows(4)
                        .any(|tag| matches!(tag, b"encv" | b"enca" | b"pssh" | b"tenc"))
            }
            Self::Fragment => {
                matches!(
                    data.get(4..8),
                    Some(b"moof" | b"styp" | b"sidx" | b"emsg" | b"prft")
                ) && mp4_boxes(data, b"moof")
                    && mp4_boxes(data, b"mdat")
            }
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Transport | Self::ProbeAudio => "video/mp2t",
            Self::Aac => "audio/aac",
            Self::Init | Self::Fragment => "video/mp4",
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Transport | Self::ProbeAudio => ".ts",
            Self::Aac => ".aac",
            Self::Init | Self::Fragment => ".m4s",
        }
    }
}

fn synchsafe(bytes: &[u8]) -> Option<usize> {
    bytes
        .iter()
        .try_fold(0, |n, &b| (b < 128).then_some((n << 7) | usize::from(b)))
}

// Packed HLS audio may start with a timestamp carried in a plain ID3v2 tag.
fn skip_id3(data: &[u8]) -> Option<&[u8]> {
    if !data.starts_with(b"ID3") {
        return Some(data);
    }
    let header = data.get(..10)?;
    if !matches!(header[3], 3 | 4) || header[4] != 0 || header[5] != 0 {
        return None;
    }
    let size = synchsafe(&header[6..10])?;
    if size > 256 * 1024 {
        return None;
    }
    let mut tag = data.get(10..10 + size)?;
    while !tag.is_empty() {
        if tag[0] == 0 && tag.iter().all(|b| *b == 0) {
            break;
        }
        let frame = tag.get(..10)?;
        if frame[9] != 0
            || !frame[..4]
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return None;
        }
        let length = if header[3] == 4 {
            synchsafe(&frame[4..8])?
        } else {
            u32::from_be_bytes(frame[4..8].try_into().ok()?) as usize
        };
        tag = tag.get(10..)?.get(length..)?;
    }
    data.get(10 + size..)
}

fn packed_audio(data: &[u8]) -> bool {
    let Some(mut frames) = skip_id3(data) else {
        return false;
    };
    if frames.is_empty() {
        return false;
    }
    while !frames.is_empty() {
        let Some(h) = frames.get(..7) else {
            return false;
        };
        if h[0] != 0xff || h[1] & 0xf6 != 0xf0 || (h[2] >> 2) & 15 >= 13 {
            return false;
        }
        let length =
            (usize::from(h[3] & 3) << 11) | (usize::from(h[4]) << 3) | usize::from(h[5] >> 5);
        let header = if h[1] & 1 == 0 { 9 } else { 7 };
        if length <= header || length > frames.len() {
            return false;
        }
        frames = &frames[length..];
    }
    true
}

fn mp4_boxes(mut data: &[u8], wanted: &[u8; 4]) -> bool {
    while data.len() >= 8 {
        let size = u32::from_be_bytes(data[..4].try_into().unwrap());
        let length = match size {
            0 => data.len(),
            1 if data.len() >= 16 => {
                let extended = u64::from_be_bytes(data[8..16].try_into().unwrap());
                if !(16..=data.len() as u64).contains(&extended) {
                    return false;
                }
                extended as usize
            }
            n if (8..=data.len()).contains(&(n as usize)) => n as usize,
            _ => return false,
        };
        if &data[4..8] == wanted {
            return true;
        }
        data = &data[length..];
    }
    false
}

fn playlist(timeline: &Timeline, kind: Kind) -> Result<Bytes, Error> {
    let longest = timeline
        .segments
        .iter()
        .map(|s| s.duration_ms)
        .max()
        .ok_or(Error::Playback)?;
    let mut list = format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{}\n#EXT-X-PLAYLIST-TYPE:VOD\n",
        longest.div_ceil(1000)
    );
    if timeline.init.is_some() {
        list.push_str("#EXT-X-MAP:URI=\"init.mp4\"\n");
    }
    let ext = kind.suffix();
    for (index, segment) in timeline.segments.iter().enumerate() {
        if segment.discontinuity {
            list.push_str("#EXT-X-DISCONTINUITY\n");
        }
        let ms = segment.duration_ms;
        if ms == 0 {
            return Err(Error::Playback);
        }
        writeln!(
            list,
            "#EXTINF:{}.{:03},\n{index}{ext}",
            ms / 1000,
            ms % 1000
        )
        .unwrap();
    }
    list.push_str("#EXT-X-ENDLIST\n");
    Ok(Arc::new(list.into_bytes()))
}

pub(in crate::youtube) struct Pool {
    http: Client,
    headers: HeaderMap,
    slots: Semaphore,
}

impl Pool {
    // All candidate renditions of one video share the same four slots.
    pub(in crate::youtube) fn new(client: &Client, headers: &HeaderMap) -> Arc<Self> {
        Arc::new(Self {
            http: client.clone(),
            headers: headers.clone(),
            slots: Semaphore::new(4),
        })
    }

    async fn fetch(&self, file: &Resource, kind: Kind) -> Result<Bytes, Error> {
        for delay in [0, 350, 700] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let _slot = self.slots.acquire().await.map_err(|_| Error::TryLater)?;
            let _global = DOWNLOADS.acquire().await.map_err(|_| Error::Playback)?;
            if self.slots.is_closed() {
                return Err(Error::TryLater);
            }
            match self.read(file, kind).await {
                Err(Error::Network | Error::Timeout) => continue,
                Err(Error::TryLater) => {
                    self.slots.close();
                    return Err(Error::TryLater);
                }
                result => return result,
            }
        }
        Err(Error::Playback)
    }

    async fn read(&self, file: &Resource, kind: Kind) -> Result<Bytes, Error> {
        if !crate::youtube::segments::is_media_url(&file.url) {
            return Err(Error::Playback);
        }
        let mut request = self
            .http
            .get(file.url.clone())
            .headers(self.headers.clone())
            .header(ACCEPT_ENCODING, "identity");
        if let Some((lo, hi)) = file.range {
            if lo > hi || hi - lo >= MAX_PART as u64 {
                return Err(Error::Playback);
            }
            request = request.header(RANGE, format!("bytes={lo}-{hi}"));
        }
        let mut response = timeout(Duration::from_secs(10), request.send())
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::Network)?;
        let expected = match response.status() {
            StatusCode::TOO_MANY_REQUESTS => return Err(Error::TryLater),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Error::MediaDenied),
            s if s.is_server_error() || s == StatusCode::REQUEST_TIMEOUT => {
                return Err(Error::Network);
            }
            StatusCode::OK if file.range.is_none() => response.content_length(),
            StatusCode::PARTIAL_CONTENT => {
                let (lo, hi, total) = response_span(&response)?;
                let complete = lo == 0 && total.checked_sub(1) == Some(hi);
                if hi >= total || file.range.map_or(!complete, |range| range != (lo, hi)) {
                    return Err(Error::Playback);
                }
                Some(hi - lo + 1)
            }
            _ => return Err(Error::Playback),
        };
        let limit = expected.unwrap_or(MAX_PART as u64);
        if limit > MAX_PART as u64
            || limit == 0
            || response.content_length().is_some_and(|s| s != limit)
        {
            return Err(Error::Playback);
        }
        let mut bytes = Vec::with_capacity(expected.unwrap_or_default() as usize);
        let mut checkpoint = (tokio::time::Instant::now(), 0usize);
        loop {
            let next = timeout(SEGMENT_STALL, response.chunk())
                .await
                .map_err(|_| Error::Timeout)?
                .map_err(|_| Error::Network)?;
            let Some(chunk) = next else { break };
            if chunk.len() > limit as usize - bytes.len() {
                return Err(Error::Playback);
            }
            bytes.extend_from_slice(&chunk);
            let elapsed = checkpoint.0.elapsed();
            if elapsed >= SEGMENT_STALL {
                let gained = (bytes.len() - checkpoint.1) as u64;
                if gained < SEGMENT_MIN_RATE * elapsed.as_secs() {
                    return Err(Error::Timeout);
                }
                checkpoint = (tokio::time::Instant::now(), bytes.len());
            }
        }
        if expected.is_some_and(|n| n != bytes.len() as u64) || !kind.accepts(&bytes) {
            return Err(Error::Playback);
        }
        Ok(Arc::new(bytes))
    }
}

// One transfer per resource, shared by preparation, prefetch and active requests.
struct Part {
    index: Option<usize>,
    ready: watch::Receiver<Option<Result<Bytes, Error>>>,
    task: JoinHandle<()>,
}

impl Drop for Part {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Part {
    async fn bytes(&self) -> Result<Bytes, Error> {
        let mut rx = self.ready.clone();
        let data = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| Error::Playback)?;
        data.clone().ok_or(Error::Playback)?
    }
}

struct Media {
    pool: Arc<Pool>,
    timeline: Timeline,
    list: Bytes,
    kind: Kind,
    cache: Mutex<VecDeque<Arc<Part>>>,
    failure: Arc<OnceLock<Error>>,
}

impl Media {
    fn new(pool: Arc<Pool>, timeline: Timeline) -> Result<Self, Error> {
        let kind = if timeline.init.is_some() {
            Kind::Fragment
        } else {
            Kind::Transport
        };
        Ok(Self {
            pool,
            list: playlist(&timeline, kind)?,
            kind,
            timeline,
            cache: Mutex::default(),
            failure: Arc::default(),
        })
    }

    fn kind(&self, index: Option<usize>) -> Kind {
        if index.is_none() {
            Kind::Init
        } else {
            self.kind
        }
    }

    fn part(&self, index: Option<usize>) -> Option<Arc<Part>> {
        self.part_with(index, false)
    }

    fn part_with(&self, index: Option<usize>, retry_transient: bool) -> Option<Arc<Part>> {
        let file = match index {
            None => self.timeline.init.as_ref()?,
            Some(i) => &self.timeline.segments.get(i)?.file,
        };
        let mut cache = self.cache.lock().ok()?;
        if let Some(pos) = cache.iter().position(|p| p.index == index) {
            let replace = retry_transient
                && matches!(
                    cache[pos].ready.borrow().as_ref(),
                    Some(Err(err)) if transient_segment_error(*err)
                );
            if !replace {
                return Some(cache[pos].clone());
            }
            cache.remove(pos);
        }
        let (sender, ready) = watch::channel(None);
        let (pool, failure, file, kind) = (
            self.pool.clone(),
            self.failure.clone(),
            file.clone(),
            self.kind(index),
        );
        let task = tokio::spawn(async move {
            let result = pool.fetch(&file, kind).await;
            if matches!(&result, Err(Error::TryLater)) {
                let _ = failure.set(Error::TryLater);
            }
            let _ = sender.send_replace(Some(result));
        });
        let part = Arc::new(Part { index, ready, task });
        cache.push_back(part.clone());
        Some(part)
    }

    fn prune_around(&self, anchor: usize) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.retain(|p| {
                p.index
                    .is_none_or(|i| i + 1 >= anchor && i <= anchor.saturating_add(LOOKAHEAD))
            });
        }
    }

    async fn prime(&mut self, audio: bool) -> Result<(), Error> {
        if audio && self.timeline.init.is_none() {
            self.kind = Kind::ProbeAudio;
        }
        let init = self.part(None);
        let first = self.part(Some(0)).ok_or(Error::Playback)?;
        let bytes = first.bytes().await?;
        if let Some(part) = init {
            part.bytes().await?;
        }
        if self.kind == Kind::ProbeAudio {
            self.kind = if Kind::Transport.accepts(&bytes) {
                Kind::Transport
            } else {
                Kind::Aac
            };
            if self.kind == Kind::Aac {
                self.list = playlist(&self.timeline, self.kind)?;
            }
        }
        Ok(())
    }

    async fn prefetch(&self, check_next: bool) -> Result<(), Error> {
        let second = self.part(Some(1));
        if !check_next {
            for ahead in 2..=LOOKAHEAD {
                let _ = self.part(Some(ahead));
            }
        }
        if let Some(second) = second
            && check_next
        {
            second.bytes().await?;
        }
        Ok(())
    }

    async fn resource(&self, name: &str) -> Result<(Bytes, &'static str), Error> {
        if name == "index.m3u8" {
            return Ok((self.list.clone(), "application/vnd.apple.mpegurl"));
        }
        let index = if name == "init.mp4" {
            None
        } else {
            let n = name
                .strip_suffix(self.kind.suffix())
                .and_then(|n| n.parse::<usize>().ok())
                .ok_or(Error::InvalidUrl)?;
            Some(n)
        };
        let part = self.part_with(index, true).ok_or(Error::InvalidUrl)?;
        if let Some(n) = index {
            self.prune_around(n);
            for ahead in 1..=LOOKAHEAD {
                let _ = self.part(Some(n + ahead));
            }
        }
        let data = part.bytes().await.inspect_err(|error| {
            let _ = self.failure.set(*error);
        })?;
        Ok((data, self.kind(index).mime()))
    }
}

struct Origin {
    path: String,
    video: Media,
    audio: Option<Media>,
}

impl Origin {
    async fn respond(&self, mut socket: TcpStream) -> Result<(), Error> {
        let mut buf = [0; 8192];
        let mut used = 0;
        timeout(Duration::from_secs(3), async {
            while !buf[..used].windows(4).any(|s| s == b"\r\n\r\n") {
                let n = socket
                    .read(&mut buf[used..])
                    .await
                    .map_err(|_| Error::Playback)?;
                if n == 0 {
                    return Err(Error::Playback);
                }
                used += n;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::Timeout)??;
        let mut lines = std::str::from_utf8(&buf[..used])
            .map_err(|_| Error::Playback)?
            .lines();
        let mut first = lines
            .next()
            .ok_or(Error::Playback)?
            .split_ascii_whitespace();
        let method = first.next().ok_or(Error::Playback)?;
        if !matches!(method, "HEAD" | "GET") {
            return Err(Error::Playback);
        }
        let (stream, name) = first
            .next()
            .and_then(|s| s.strip_prefix(&self.path))
            .and_then(|s| s.split_once('/'))
            .ok_or(Error::InvalidUrl)?;
        let media = match stream {
            "video" => &self.video,
            "audio" => self.audio.as_ref().ok_or(Error::InvalidUrl)?,
            _ => return Err(Error::InvalidUrl),
        };
        let range = lines
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("range"))
            .map(|(_, v)| v.trim());
        let result = tokio::select! {
            _ = socket.read_u8() => return Ok(()),
            result = media.resource(name) => result,
        };
        let (data, mime) = match result {
            Ok(data) => data,
            Err(error) => {
                if media.failure.get().is_some() {
                    let _ = timeout(Duration::from_secs(75), socket.read_u8()).await;
                }
                return Err(error);
            }
        };
        let total = data.len() as u64;
        let (lo, hi, status) = match range {
            None => (0, total - 1, "200 OK".to_owned()),
            Some(range) => {
                let Some((lo, hi)) = bounds(range, total) else {
                    return write(&mut socket,format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\n\r\n").as_bytes()).await;
                };
                (
                    lo,
                    hi,
                    format!("206 Partial Content\r\nContent-Range: bytes {lo}-{hi}/{total}"),
                )
            }
        };
        let header = format!(
            "HTTP/1.1 {status}\r\nAccept-Ranges: bytes\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            hi - lo + 1
        );
        write(&mut socket, header.as_bytes()).await?;
        if method == "GET" {
            write(&mut socket, &data[lo as usize..=hi as usize]).await?;
        }
        Ok(())
    }
}

pub(in crate::youtube) async fn start(
    pool: Arc<Pool>,
    video: Timeline,
    audio: Option<Timeline>,
    check_next: bool,
) -> Result<Arc<Relay>, Error> {
    let mut video = Media::new(pool.clone(), video)?;
    let mut audio = audio.map(|t| Media::new(pool, t)).transpose()?;
    // Reserve all four slots for the first parts and initialization before looking ahead.
    if let Some(sound) = &mut audio {
        tokio::try_join!(video.prime(false), sound.prime(true))?;
        tokio::try_join!(video.prefetch(check_next), sound.prefetch(check_next))?;
    } else {
        video.prime(false).await?;
        video.prefetch(check_next).await?;
    }
    let socket = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| Error::Playback)?;
    let address = socket.local_addr().map_err(|_| Error::Playback)?;
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Playback)?;
    let path = format!("/{:032x}/", u128::from_le_bytes(bytes));
    let base = format!("http://{address}{path}");
    let source = if audio.is_some() {
        format!(
            "edl://!new_stream;!no_clip;{base}video/index.m3u8;!new_stream;!no_clip;{base}audio/index.m3u8"
        )
    } else {
        format!("{base}video/index.m3u8")
    };
    let state = |media: &Media| (Encoding(0, None), media.failure.clone());
    let video_state = state(&video);
    let audio_state = audio.as_ref().map(state);
    let origin = Arc::new(Origin { path, video, audio });
    let handle = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                incoming=socket.accept() => {
                    let Ok((socket,_)) = incoming else {break};
                    if connections.len()<12 {
                        let origin=origin.clone();
                        connections.spawn(async move {let _ = origin.respond(socket).await;});
                    }
                }
                _ = connections.join_next(),if !connections.is_empty()=>(),
            }
        }
    });
    Ok(Arc::new(Relay {
        source,
        video: video_state,
        audio: audio_state,
        handle,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::segments::Segment;

    fn example() -> Timeline {
        let file = Resource {
            url: "https://cdn.googlevideo.com/videoplayback?id=example"
                .parse()
                .unwrap(),
            range: Some((0, 187)),
        };
        Timeline {
            init: None,
            is_live: false,
            media_sequence: 0,
            target_duration_sec: None,
            segments: vec![
                Segment {
                    duration_ms: 3_001,
                    file: file.clone(),
                    discontinuity: false,
                    sequence: None,
                },
                Segment {
                    duration_ms: 1_020,
                    file,
                    discontinuity: true,
                    sequence: None,
                },
            ],
        }
    }

    #[test]
    fn player_receives_only_local_parts_and_no_upstream_parameters() {
        let mut timeline = example();
        let data = playlist(&timeline, Kind::Transport).unwrap();
        let list = std::str::from_utf8(&data).unwrap();
        assert_eq!(
            list,
            concat!(
                "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:4\n",
                "#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:3.001,\n0.ts\n",
                "#EXT-X-DISCONTINUITY\n#EXTINF:1.020,\n1.ts\n#EXT-X-ENDLIST\n"
            )
        );
        timeline.init = Some(timeline.segments[0].file.clone());
        let data = playlist(&timeline, Kind::Fragment).unwrap();
        let list = std::str::from_utf8(&data).unwrap();
        assert!(list.contains("#EXT-X-MAP:URI=\"init.mp4\"\n"));
        assert!(list.contains("0.m4s\n"));
        assert!(!list.contains("googlevideo") && !list.contains("BYTERANGE"));
        timeline.segments[0].duration_ms = 0;
        assert!(playlist(&timeline, Kind::Fragment).is_err());
        timeline.segments.clear();
        assert!(playlist(&timeline, Kind::Fragment).is_err());
    }

    #[test]
    fn validate_media_before_publishing_it() {
        let mut ts = [0; 376];
        ts[0] = 0x47;
        ts[188] = 0x47;
        assert!(Kind::Transport.accepts(&ts));
        assert!(!Kind::Transport.accepts(&ts[..375]));
        ts[3] = 0x80;
        assert!(!Kind::Transport.accepts(&ts));
        assert!(Kind::Init.accepts(b"\0\0\0\x08ftyp\0\0\0\x08moov"));
        assert!(!Kind::Init.accepts(b"\0\0\0\x08ftyp\0\0\0\x0cmoovenca"));
        assert!(Kind::Fragment.accepts(b"\0\0\0\x08styp\0\0\0\x08moof\0\0\0\x08mdat"));
        for invalid in [
            b"<html>login required</html>".as_slice(),
            b"\0\0\0\xffstyp\0\0\0\x08moof\0\0\0\x08mdat",
            b"\0\0\0\x08moof\0\0\0\x10mdat",
        ] {
            assert!(!Kind::Fragment.accepts(invalid));
        }
    }

    #[test]
    fn packed_audio_requires_whole_adts_frames_after_an_optional_plain_tag() {
        let frame = b"\xff\xf1\x50\x80\x01\x1f\xfc\x00";
        let tag = b"ID3\x04\0\0\0\0\0\x0bPRIV\0\0\0\x01\0\0a";
        let mut bytes = tag.to_vec();
        bytes.extend_from_slice(frame);
        bytes.extend_from_slice(frame);
        assert!(Kind::Aac.accepts(frame));
        assert!(Kind::ProbeAudio.accepts(&bytes));
        assert!(!Kind::Transport.accepts(&bytes));
        assert!(!Kind::Aac.accepts(tag));
        assert!(!Kind::Aac.accepts(&bytes[..bytes.len() - 1]));
        bytes[19] = 4;
        assert!(!Kind::Aac.accepts(&bytes));
        assert!(!Kind::Aac.accepts(b"ID3\x04\0\0\0\0\0\x80"));
        assert!(!Kind::Aac.accepts(b"\xff\xf1\x7c\x80\x01\x1f\xfc\x00"));
        let list = playlist(&example(), Kind::Aac).unwrap();
        assert!(std::str::from_utf8(&list).unwrap().contains("\n0.aac\n"));
        assert_eq!(Kind::Aac.mime(), "audio/aac");
    }

    #[tokio::test]
    async fn prime_selects_packed_or_transport_audio_before_prefetch() {
        let pool = Arc::new(Pool {
            headers: HeaderMap::new(),
            http: Client::builder().no_proxy().build().unwrap(),
            slots: Semaphore::new(0),
        });
        let mut ts = vec![0; 188];
        ts[0] = 0x47;
        let aac = b"\xff\xf1\x50\x80\x01\x1f\xfc\x00".to_vec();
        for (data, suffix) in [(ts, ".ts"), (aac, ".aac")] {
            let mut media = Media::new(pool.clone(), example()).unwrap();
            let (_, ready) = watch::channel(Some(Ok(Arc::new(data))));
            let first = Arc::new(Part {
                index: Some(0),
                ready,
                task: tokio::spawn(async {}),
            });
            media.cache.lock().unwrap().push_back(first);
            media.prime(true).await.unwrap();
            assert_eq!(media.cache.lock().unwrap().len(), 1);
            assert_eq!(media.kind.suffix(), suffix);
            assert!(
                std::str::from_utf8(&media.list)
                    .unwrap()
                    .contains(&format!("0{suffix}\n"))
            );
            media.prefetch(false).await.unwrap();
            assert_eq!(media.cache.lock().unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn a_throttled_pool_never_starts_another_download() {
        let pool = Arc::new(Pool {
            headers: HeaderMap::new(),
            http: Client::builder().no_proxy().build().unwrap(),
            slots: Semaphore::new(0),
        });
        pool.slots.close();
        let mut media = Media::new(pool, example()).unwrap();
        for path in ["init.mp4", "1.m4s", "0.ts?other", "../0.ts", "2.ts"] {
            assert_eq!(media.resource(path).await.err(), Some(Error::InvalidUrl));
        }
        assert!(media.cache.lock().unwrap().is_empty());
        assert_eq!(media.prime(false).await.err(), Some(Error::TryLater));
        assert_eq!(media.failure.get(), Some(&Error::TryLater));
        assert!(Arc::ptr_eq(
            &media.part(Some(0)).unwrap(),
            &media.part(Some(0)).unwrap()
        ));
    }

    #[tokio::test]
    async fn lookahead_keeps_sliding_window_and_retries_transient_speculative_errors() {
        let mut timeline = example();
        let template = timeline.segments[0].clone();
        while timeline.segments.len() < 6 {
            timeline.segments.push(template.clone());
        }
        let pool = Arc::new(Pool {
            headers: HeaderMap::new(),
            http: Client::builder().no_proxy().build().unwrap(),
            slots: Semaphore::new(0),
        });
        let media = Media::new(pool, timeline).unwrap();
        let mut ts = vec![0; 188];
        ts[0] = 0x47;
        let ready_bytes = Arc::new(ts);
        let (_, ready) = watch::channel(Some(Ok(ready_bytes.clone())));
        media.cache.lock().unwrap().push_back(Arc::new(Part {
            index: Some(1),
            ready,
            task: tokio::spawn(async {}),
        }));
        let (data, _) = media.resource("1.ts").await.unwrap();
        assert_eq!(data, ready_bytes);
        let cached: Vec<_> = media
            .cache
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| p.index)
            .collect();
        assert_eq!(cached, vec![1, 2, 3, 4]);

        // A transient error on a speculative part is replaced when playback requests it,
        // while a rate limit stays sticky.
        let (_, failed_tx) = watch::channel(Some(Err(Error::Timeout)));
        let stale = Arc::new(Part {
            index: Some(5),
            ready: failed_tx,
            task: tokio::spawn(async {}),
        });
        media.cache.lock().unwrap().push_back(stale.clone());
        let refreshed = media.part_with(Some(5), true).unwrap();
        assert!(!Arc::ptr_eq(&stale, &refreshed));

        let (_, limited_tx) = watch::channel(Some(Err(Error::TryLater)));
        let limited = Arc::new(Part {
            index: Some(0),
            ready: limited_tx,
            task: tokio::spawn(async {}),
        });
        media.cache.lock().unwrap().push_back(limited.clone());
        let kept = media.part_with(Some(0), true).unwrap();
        assert!(Arc::ptr_eq(&limited, &kept));
    }
}
