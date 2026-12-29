// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Use mpv's built-in yt-dlp hook for one canonical video when the normal lookup fails.
use super::{Error, Request, Source, Stream, auth, ytdlp};
use std::{
    io::{self, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};
use syncplay_client::Proxy;
use tempfile::{NamedTempFile, TempDir};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

pub(crate) struct Backup {
    pub(super) url: String,
    pub(crate) raw: String,
    pub(crate) options: String,
    bridge: Option<JoinHandle<()>>,
    _config: NamedTempFile,
    _jar: Option<NamedTempFile>,
    _scratch: TempDir,
}

impl Drop for Backup {
    fn drop(&mut self) {
        if let Some(task) = self.bridge.take() {
            task.abort();
        }
    }
}

pub(super) fn eligible(error: Error) -> bool {
    matches!(
        error,
        Error::Network | Error::Timeout | Error::Player | Error::Playback
    )
}

pub(crate) fn mpv_options() -> Option<String> {
    let path = ytdlp::bin().ok()?.join("yt-dlp");
    let path = path.to_str()?;
    if path.contains([':', ',', '\n', '\r', '[', ']', '%']) {
        return None;
    }
    // Only the explicit ytdl:// scheme overrides this exclusion. The hook must
    // never run for ordinary files, room input or the loopback playback relay.
    Some(format!(
        "ytdl_hook-all_formats=yes,ytdl_hook-exclude=.,ytdl_hook-ytdl_path={path}"
    ))
}

fn quote(path: &Path) -> Result<String, Error> {
    let s = path
        .to_str()
        .filter(|s| !s.contains(['\r', '\n']))
        .ok_or(Error::Unavailable)?;
    Ok(format!("'{}'", s.replace('\'', "'\\''")))
}

fn configure(dir: &Path, request: &Request, jar: Option<&Path>) -> Result<String, Error> {
    let runtime = quote(&dir.join("qjs"))?;
    let mut config = format!(
        "--ignore-config\n--no-plugin-dirs\n--no-js-runtimes\n--js-runtimes quickjs:{runtime}\n--socket-timeout 10\n--retries 2\n--extractor-retries 2\n--concurrent-fragments 4\n--write-auto-subs\n"
    );
    if let Some(proxy) = &request.proxy {
        config.push_str(&format!("--proxy \"{proxy}\"\n"));
    } else {
        config.push_str("--proxy ''\n--force-ipv4\n");
    }
    if let Some(path) = jar {
        config.push_str(&format!("--cookies {}\n", quote(path)?));
    }
    Ok(config)
}

// mpv adds --sub-langs all unless the filter is visible in the raw options.
// The byte count escapes commas, brackets and spaces in mpv's key/value syntax.
fn raw_options(path: &str) -> String {
    let languages = ytdlp::languages();
    format!(
        "ignore-config=,no-plugin-dirs=,config-locations=%{}%{path},sub-langs=%{}%{languages}",
        path.len(),
        languages.len()
    )
}

pub(super) async fn prepare(
    request: &Request,
    height: u16,
    proxy: Option<Proxy>,
) -> Result<Stream, Error> {
    if super::video_url(&request.watch).as_ref() != Some(&request.watch) {
        return Err(Error::InvalidUrl);
    }
    if request.proxy != proxy.clone().map(super::route).transpose()? {
        return Err(Error::Proxy);
    }
    mpv_options().ok_or(Error::Unavailable)?;
    let dir = ytdlp::bin()?;
    let scratch = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .map_err(|_| Error::Unavailable)?;
    let jar = match &request.session {
        Some(session) => Some(ytdlp::session_file(
            scratch.path(),
            &auth::cookies(session).await?,
        )?),
        None => None,
    };
    let mut config = NamedTempFile::new_in(scratch.path()).map_err(|_| Error::Unavailable)?;
    let text = configure(&dir, request, jar.as_ref().map(|f| f.path()))?;
    config
        .write_all(text.as_bytes())
        .map_err(|_| Error::Unavailable)?;
    let path = config.path().to_str().ok_or(Error::Unavailable)?;
    let raw = raw_options(path);
    let (endpoint, bridge) = if let Some(proxy) = proxy {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| Error::Proxy)?;
        let addr = listener.local_addr().map_err(|_| Error::Proxy)?;
        (
            format!("http://{addr}"),
            Some(tokio::spawn(serve(listener, proxy))),
        )
    } else {
        (String::new(), None)
    };
    let reconnect = "reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_on_http_error=[403,429,500,502,503,504],reconnect_delay_max=1";
    let options = format!(
        "access-references=yes,demuxer-lavf-o=[protocol_whitelist=[http,https,tcp,tls,crypto],http_proxy={endpoint}],stream-lavf-o=[http_proxy={endpoint},{reconnect}]"
    );
    let backup = Backup {
        url: format!("ytdl://{}", request.watch),
        raw,
        options,
        bridge,
        _config: config,
        _jar: jar,
        _scratch: scratch,
    };
    Ok(Stream {
        video_id: request
            .watch
            .rsplit('=')
            .next()
            .ok_or(Error::InvalidUrl)?
            .into(),
        title: String::new(),
        height,
        qualities: vec![height],
        duration: None,
        fps: 0,
        chapters: vec![],
        audio: vec![],
        captions: vec![],
        selected: 0,
        valid_until: None,
        source: Source::Mpv(Arc::new(backup)),
    })
}

// FFmpeg speaks HTTP CONNECT. Keep credentials and SOCKS/HTTPS handling in the
// existing proxy transport, never forward a connection directly on failure.
async fn serve(listener: TcpListener, proxy: Proxy) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _=connections.join_next(), if !connections.is_empty()=>(),
            client=listener.accept(), if connections.len()<16=>{
                let Ok((socket,_))=client else {break};
                connections.spawn(connect(socket,proxy.clone()));
            }
        }
    }
}

fn target(header: &[u8]) -> Option<&str> {
    let line = std::str::from_utf8(header).ok()?.lines().next()?;
    let (host, version) = line.strip_prefix("CONNECT ")?.split_once(":443 ")?;
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1")
        || host.len() > 253
        || !host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    (host.ends_with(".googlevideo.com") || host == "www.youtube.com" || host == "youtube.com")
        .then_some(host)
}

async fn connect(mut socket: TcpStream, proxy: Proxy) -> io::Result<()> {
    let mut remote = timeout(Duration::from_secs(15), async {
        let mut header = Vec::new();
        loop {
            let byte = socket.read_u8().await?;
            header.push(byte);
            if header.ends_with(b"\r\n\r\n") {
                break;
            }
            if header.len() >= 4096 {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        let host = target(&header).ok_or(io::ErrorKind::PermissionDenied)?;
        syncplay_client::proxy_tunnel(proxy, host).await
    })
    .await??;
    socket
        .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .await?;
    copy_bidirectional(&mut socket, &mut remote).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backup_preserves_route_and_release_settings() {
        let mut request = Request {
            watch: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            session: None,
            proxy: None,
        };
        let dir = Path::new("/test dir");
        let text = configure(dir, &request, Some(Path::new("/tmp/a'b"))).unwrap();
        for flag in [
            "--force-ipv4",
            "--socket-timeout 10",
            "--write-auto-subs",
            "--js-runtimes quickjs:'/test dir/qjs'",
            "--cookies '/tmp/a'\\''b'",
        ] {
            assert!(text.contains(flag));
        }
        let raw = raw_options("/test/dir,one");
        assert!(raw.contains("config-locations=%13%/test/dir,one,sub-langs=%"));
        assert!(raw.ends_with(&ytdlp::languages()));
        request.proxy = Some("socks5h://localhost:9000".parse().unwrap());
        let text = configure(dir, &request, None).unwrap();
        assert!(text.contains("--proxy \"socks5h://localhost:9000\""));
        assert!(!text.contains("--force-ipv4") && !text.contains("--cookies"));
        for err in [
            Error::Unavailable,
            Error::Blocked,
            Error::Verification,
            Error::LoginRequired,
            Error::MediaDenied,
            Error::TryLater,
            Error::Proxy,
            Error::Cookies,
        ] {
            assert!(!eligible(err));
        }
        assert!(eligible(Error::Timeout));
    }

    #[tokio::test]
    async fn fallback_routes_media_through_the_selected_proxy() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bridge = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let settings = Proxy {
            kind: syncplay_client::ProxyKind::Http,
            host: "127.0.0.1".into(),
            port: proxy.local_addr().unwrap().port(),
            username: String::new(),
            password: String::new(),
        };
        let mut player = TcpStream::connect(bridge.local_addr().unwrap())
            .await
            .unwrap();
        let job = tokio::spawn(connect(bridge.accept().await.unwrap().0, settings));
        player
            .write_all(b"CONNECT r1.googlevideo.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut server = timeout(Duration::from_secs(2), proxy.accept())
            .await
            .unwrap()
            .unwrap()
            .0;
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(server.read_u8().await.unwrap());
        }
        assert!(request.starts_with(b"CONNECT r1.googlevideo.com:443 HTTP/"));
        server.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        let mut answer = [0; 39];
        player.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"HTTP/1.1 200 Connection established\r\n\r\n");
        server.write_all(b"fixture").await.unwrap();
        let mut data = [0; 7];
        player.read_exact(&mut data).await.unwrap();
        assert_eq!(&data, b"fixture");
        drop(server);
        drop(player);
        job.await.unwrap().unwrap();
    }

    #[test]
    fn fallback_proxy_only_tunnels_youtube_tls() {
        assert_eq!(
            target(b"CONNECT r1.googlevideo.com:443 HTTP/1.1\r\n\r\n"),
            Some("r1.googlevideo.com")
        );
        for line in [
            "CONNECT 127.0.0.1:443 HTTP/1.1",
            "GET https://youtube.com/ HTTP/1.1",
            "CONNECT www.youtube.com:80 HTTP/1.0",
            "CONNECT abc.googlevideo.com.evil:443 HTTP/1.1",
            "CONNECT localhost#.googlevideo.com:443 HTTP/1.0",
        ] {
            assert!(target(line.as_bytes()).is_none());
        }
    }
}
