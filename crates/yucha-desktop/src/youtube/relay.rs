// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! A short-lived loopback origin for mpv. Only the two selected upstream
//! tracks are reachable. Probes and later byte ranges use the same client.

use super::Error;
use futures_util::{StreamExt, stream};
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, HeaderMap, RANGE},
};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use url::Url;

const PREFIX: u64 = 128 * 1024;
const VIDEO_BLOCK: u64 = 512 * 1024;
const AUDIO_BLOCK: u64 = 128 * 1024;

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

    async fn read(&self, client: &Client, start: u64, end: u64) -> Result<(u64, Vec<u8>), Error> {
        let mut response = client
            .get(self.url.clone())
            .headers(self.headers.clone())
            .header(RANGE, format!("bytes={start}-{end}"))
            .header(ACCEPT_ENCODING, "identity")
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|_| Error::Playback)?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(Error::Playback);
        }
        let range = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .ok_or(Error::Playback)?;
        let total = range
            .rsplit('/')
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or(Error::Playback)?;
        if total <= start {
            return Err(Error::Playback);
        }
        let last = end.min(total - 1);
        if range != format!("bytes {start}-{last}/{total}") {
            return Err(Error::Playback);
        }
        let length = (last - start + 1) as usize;
        let mut data = Vec::with_capacity(length);
        while let Some(bytes) = response.chunk().await.map_err(|_| Error::Playback)? {
            if data.len() + bytes.len() > length {
                return Err(Error::Playback);
            }
            data.extend_from_slice(&bytes);
        }
        (data.len() == length)
            .then_some((total, data))
            .ok_or(Error::Playback)
    }

    async fn prepare(&self, client: &Client, block: u64) -> Result<Media, Error> {
        let (size, prefix) = self.read(client, 0, PREFIX - 1).await?;
        if !prefix.starts_with(b"\x1aE\xdf\xa3") && prefix.get(4..8) != Some(b"ftyp") {
            return Err(Error::Playback);
        }
        Ok(Media {
            block,
            origin: self.clone(),
            size,
            prefix,
        })
    }
}

struct Media {
    block: u64,
    origin: Track,
    size: u64,
    prefix: Vec<u8>,
}

impl Media {
    async fn send(
        &self,
        client: &Client,
        socket: &mut TcpStream,
        mut offset: u64,
        end: u64,
    ) -> Result<(), Error> {
        let prefetched = self.prefix.len() as u64;
        if offset < prefetched {
            let stop = (end + 1).min(prefetched);
            write(socket, &self.prefix[offset as usize..stop as usize]).await?;
            offset = stop;
        }
        // Keep only a few concurrent ranges in memory. Dropping this stream
        // cancels upstream readers immediately on a seek or a disconnected mpv.
        let mut blocks = stream::iter((offset..=end).step_by(self.block as usize))
            .map(|start| async move {
                let last = end.min(start.saturating_add(self.block - 1));
                let (total, bytes) = self.origin.read(client, start, last).await?;
                if total != self.size {
                    return Err(Error::Playback);
                }
                Ok(bytes)
            })
            .buffered(3);
        while let Some(block) = blocks.next().await {
            write(socket, &block?).await?;
        }
        Ok(())
    }
}

async fn write(socket: &mut TcpStream, bytes: &[u8]) -> Result<(), Error> {
    socket.write_all(bytes).await.map_err(|_| Error::Playback)
}

pub(super) struct Relay {
    pub source: String,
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
    let (video, audio) = tokio::try_join!(video.prepare(client, VIDEO_BLOCK), async {
        match audio {
            Some(audio) => audio.prepare(client, AUDIO_BLOCK).await.map(Some),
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
    let origin = Arc::new(Origin {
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
    Ok(Arc::new(Relay { source, handle }))
}

struct Origin {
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
        let total = media.size;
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
        if method == "GET" {
            media.send(&self.client, &mut socket, start, end).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
