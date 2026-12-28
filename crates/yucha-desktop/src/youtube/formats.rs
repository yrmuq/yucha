// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{
    Error, Request, Stream,
    relay::{self, Track},
};
use reqwest::{
    Client,
    header::{HeaderMap, HeaderValue},
};
use serde_json::Value;
use std::{
    io::{Read, Write},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

struct Video {
    track: Track,
    height: u16,
    fps: u16,
    codec: u8,
    muxed: bool,
}

pub(super) struct Formats {
    pub fallback: bool,
    title: String,
    video: Vec<Video>,
    audio: Vec<Track>,
}

impl Formats {
    pub(super) fn new(title: String, fallback: bool) -> Self {
        Self {
            title: title
                .chars()
                .take(400)
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            fallback,
            video: Vec::new(),
            audio: Vec::new(),
        }
    }

    fn video(&mut self, track: Track, height: u16, fps: u16, codec: &str, muxed: bool, hdr: bool) {
        if height == 0 {
            return;
        }
        let codec = if codec.contains("avc") {
            2
        } else if codec.contains("vp9") || codec.contains("vp09") {
            1
        } else {
            0
        };
        self.video.push(Video {
            track,
            height,
            fps,
            codec: codec + 4 * u8::from(!hdr),
            muxed,
        });
    }

    fn pick(&self, height: u16) -> Result<&Video, Error> {
        self.video
            .iter()
            .filter(|v| v.muxed || !self.audio.is_empty())
            .max_by_key(|v| {
                let below = v.height <= height;
                (
                    below,
                    if below { v.height } else { u16::MAX - v.height },
                    v.fps,
                    v.codec,
                )
            })
            .ok_or(Error::Unavailable)
    }

    pub async fn open(&self, client: &Client, height: u16, prepare: bool) -> Result<Stream, Error> {
        let video = self.pick(height)?;
        let mut qualities: Vec<_> = self
            .video
            .iter()
            .filter(|v| v.muxed || !self.audio.is_empty())
            .map(|v| v.height)
            .collect();
        qualities.sort_unstable_by(|a, b| b.cmp(a));
        qualities.dedup();
        let audio = if video.muxed {
            None
        } else {
            self.audio.first()
        };
        let relay = if prepare {
            relay::start_checked(client, &video.track, audio).await?
        } else {
            relay::start(client, &video.track, audio).await?
        };
        Ok(Stream {
            title: self.title.clone(),
            height: video.height,
            fps: video.fps,
            qualities,
            fallback: self.fallback,
            relay,
        })
    }
}

pub(super) async fn native(request: &Request) -> Result<Formats, Error> {
    let pipe = rustypipe::client::RustyPipe::builder()
        .no_storage()
        .no_reporter()
        .no_botguard()
        .n_http_retries(1)
        .timeout(Duration::from_secs(8))
        .build_with_client(request.client()?)
        .map_err(|_| Error::Unavailable)?;
    let id = request.watch.rsplit('=').next().ok_or(Error::InvalidUrl)?;
    let query = pipe.query();
    let mut player = query.player(id).await.map_err(|_| Error::Unavailable)?;
    let mut headers = HeaderMap::new();
    let agent = query.user_agent(player.client_type);
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_str(&agent).map_err(|_| Error::Unavailable)?,
    );
    let mut formats = Formats::new(player.details.name.unwrap_or_default(), false);
    for (videos, muxed) in [
        (player.video_only_streams, false),
        (player.video_streams, true),
    ] {
        for video in videos {
            if video.drm_track_type.is_some() || !video.drm_systems.is_empty() {
                continue;
            }
            if let Some(track) = Track::new(&video.url, headers.clone(), video.size) {
                formats.video(
                    track,
                    video.height as u16,
                    video.fps as u16,
                    &video.mime,
                    muxed,
                    video.hdr,
                );
            }
        }
    }
    player.audio_streams.sort_unstable_by_key(|a| {
        std::cmp::Reverse((a.track.as_ref().is_none_or(|t| t.is_default), a.bitrate))
    });
    for audio in player.audio_streams {
        if audio.drm_track_type.is_some() || !audio.drm_systems.is_empty() {
            continue;
        }
        if let Some(track) = Track::new(&audio.url, headers.clone(), Some(audio.size)) {
            formats.audio.push(track);
        }
    }
    Ok(formats)
}

fn parse(data: &[u8]) -> Result<Formats, Error> {
    let info: Value = serde_json::from_slice(data).map_err(|_| Error::Unavailable)?;
    let mut formats = Formats::new(info["title"].as_str().unwrap_or("").to_owned(), true);
    let mut audio = Vec::new();
    for row in info["formats"].as_array().ok_or(Error::Unavailable)? {
        if row["protocol"] != "https" || row["has_drm"].as_bool() == Some(true) {
            continue;
        }
        let mut headers = HeaderMap::new();
        for key in ["user-agent", "accept", "accept-language"] {
            if let Some(value) = row["http_headers"]
                .as_object()
                .and_then(|h| h.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
                .and_then(|(_, v)| v.as_str())
                .and_then(|s| HeaderValue::from_str(s).ok())
            {
                headers.insert(key, value);
            }
        }
        let Some(track) = Track::new(
            row["url"].as_str().unwrap_or(""),
            headers,
            row["filesize"].as_u64(),
        ) else {
            continue;
        };
        let vcodec = row["vcodec"].as_str().unwrap_or("none");
        let acodec = row["acodec"].as_str().unwrap_or("none");
        if vcodec != "none" {
            let number = |name: &str| row[name].as_f64().unwrap_or(0.).round() as u16;
            formats.video(
                track,
                number("height"),
                number("fps"),
                vcodec,
                acodec != "none",
                row["dynamic_range"].as_str().is_some_and(|s| s != "SDR"),
            );
        } else if acodec.starts_with("mp4a") || acodec == "opus" {
            let priority = row["language_preference"].as_i64().unwrap_or_default();
            let bitrate = row["abr"].as_f64().unwrap_or(0.) as u32;
            audio.push(((priority, bitrate), track));
        }
    }
    audio.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    formats.audio = audio.into_iter().map(|(_, item)| item).collect();
    Ok(formats)
}

// yt-dlp may write to its cookie jar. Give it only a disposable private copy.
fn cookie_copy(path: &Path) -> Result<NamedTempFile, Error> {
    let mut file = std::fs::File::open(path).map_err(|_| Error::Cookies)?;
    let meta = file.metadata().map_err(|_| Error::Cookies)?;
    if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
        return Err(Error::Cookies);
    }
    let mut data = Vec::new();
    Read::take(&mut file, 8 * 1024 * 1024)
        .read_to_end(&mut data)
        .map_err(|_| Error::Cookies)?;
    if !data.starts_with(b"# Netscape HTTP Cookie File") && !data.starts_with(b"# HTTP Cookie File")
    {
        return Err(Error::Cookies);
    }
    let mut copy = NamedTempFile::new().map_err(|_| Error::Cookies)?;
    copy.write_all(&data).map_err(|_| Error::Cookies)?;
    Ok(copy)
}

fn yt_dlp() -> Result<Command, Error> {
    let mut cmd = Command::new("yt-dlp");
    // Run host tools with the original library search path, outside AppRun's bundled libraries.
    if let Some(paths) = std::env::var_os("LD_LIBRARY_PATH") {
        let mut dirs = std::env::split_paths(&paths);
        if dirs.next().is_some_and(|p| p.ends_with("usr/lib/yucha")) {
            let rest = std::env::join_paths(dirs).map_err(|_| Error::Unavailable)?;
            if rest.is_empty() {
                cmd.env_remove("LD_LIBRARY_PATH");
            } else {
                cmd.env("LD_LIBRARY_PATH", rest);
            }
        }
    }
    cmd.env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-cache-dir",
            "--quiet",
        ]);
    Ok(cmd)
}

fn browser_profile(cmd: &mut Command, key: &str, path: &Path) -> Result<(), Error> {
    if !path.is_dir() {
        return Err(Error::Cookies);
    }
    cmd.arg("--cookies-from-browser")
        .arg(format!("{key}:{}", path.display()));
    Ok(())
}

// Simulate a local metadata record so yt-dlp imports the profile without contacting a site or writing a cookie jar.
pub(super) async fn check_profile(session: &super::browser::Session) -> Result<(), Error> {
    let super::browser::Session::Browser { key, path } = session else {
        return Err(Error::Cookies);
    };
    let mut cmd = yt_dlp()?;
    browser_profile(&mut cmd, key, path)?;
    let mut child = cmd
        .stdout(Stdio::null())
        .args(["--simulate", "--no-check-formats", "--load-info-json", "-"])
        .spawn()
        .map_err(|_| Error::MissingTool)?;
    let mut stdin = child.stdin.take().ok_or(Error::Unavailable)?;
    stdin
        .write_all(br#"{"id":"local","title":"Yucha","url":"https://example.invalid/check.mp4"}"#)
        .await
        .map_err(|_| Error::Unavailable)?;
    drop(stdin);
    if child.wait().await.is_ok_and(|s| s.success()) {
        Ok(())
    } else {
        Err(Error::Cookies)
    }
}

fn player_command(request: &Request) -> Result<(Command, Option<NamedTempFile>), Error> {
    let mut cmd = yt_dlp()?;
    cmd.stdout(Stdio::piped()).args([
        "--no-playlist",
        // Only direct HTTPS tracks are accepted by parse().
        "--extractor-args",
        "youtube:skip=hls,dash",
        "--js-runtimes",
        "node",
        "--socket-timeout",
        "10",
        "--extractor-retries",
        "1",
        "--retries",
        "1",
        "--dump-single-json",
    ]);
    use super::browser::Session;
    // The player receives stream metadata only. Browser sessions stay in their profiles.
    let copy = match &request.session {
        Some(Session::Imported(path)) => Some(cookie_copy(path)?),
        Some(Session::Browser { key, path }) => {
            browser_profile(&mut cmd, key, path)?;
            None
        }
        None => None,
    };
    if let Some(copy) = &copy {
        cmd.arg("--cookies").arg(copy.path());
    }
    if request.proxy.is_some() {
        cmd.args(["--config-locations", "-"]);
    } else {
        cmd.args(["--proxy", ""]);
    }
    cmd.arg("--").arg(&request.watch);
    Ok((cmd, copy))
}

pub(super) async fn external(request: &Request) -> Result<Formats, Error> {
    let (mut cmd, _copy) = player_command(request)?;
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::MissingTool
        } else {
            Error::Unavailable
        }
    })?;
    if let Some(mut input) = child.stdin.take()
        && let Some(proxy) = &request.proxy
    {
        // Keep proxy credentials out of argv and do not inherit bypass rules.
        input
            .write_all(format!("--proxy \"{proxy}\"\n").as_bytes())
            .await
            .map_err(|_| Error::Proxy)?;
    }
    let mut output = Vec::new();
    let mut stdout = child
        .stdout
        .take()
        .ok_or(Error::Unavailable)?
        .take(24 * 1024 * 1024);
    stdout
        .read_to_end(&mut output)
        .await
        .map_err(|_| Error::Unavailable)?;
    if stdout.limit() == 0 {
        return Err(Error::Unavailable);
    }
    if !child.wait().await.is_ok_and(|status| status.success()) {
        return Err(if request.proxy.is_some() {
            Error::Proxy
        } else if request.session.is_some() {
            Error::Cookies
        } else {
            Error::Unavailable
        });
    }
    parse(&output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quality_prefers_frame_rate_at_requested_height_and_rejects_protected_media() {
        let video = |height, fps, codec, drm| {
            json!({
                "protocol": "https", "url": "https://cdn.googlevideo.com/videoplayback",
                "vcodec": codec, "acodec": "none", "height":height, "fps":fps, "has_drm":drm
            })
        };
        let mut data = json!({"formats": [
            video(1080, 30, "avc1", false),
            video(720, 30, "avc1", false),
            video(1080, 60, "vp9", false),
            video(2160,60,"vp9",true)
        ]});
        let parse_rows = |rows: &Value| parse(&serde_json::to_vec(rows).unwrap()).unwrap();
        assert_eq!(parse_rows(&data).pick(1080).err(), Some(Error::Unavailable));
        data["formats"].as_array_mut().unwrap().push(json!({
            "protocol":"https", "url":"https://cdn.googlevideo.com/videoplayback",
            "vcodec":"none","acodec":"opus","abr":130
        }));
        let formats = parse_rows(&data);
        assert_eq!(formats.pick(1080).unwrap().fps, 60);
        assert_eq!(formats.pick(2160).unwrap().height, 1080);
        assert_eq!(formats.pick(900).unwrap().height, 720);
        assert_eq!(formats.pick(360).unwrap().height, 720);
    }

    #[test]
    fn browser_playback_is_opt_in_and_does_not_create_a_cookie_jar() {
        use super::super::browser::Session;
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("Sample Profile");
        std::fs::create_dir(&path).unwrap();
        let mut request = Request {
            watch: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            session: None,
            proxy: None,
        };
        let (cmd, copy) = player_command(&request).unwrap();
        assert!(copy.is_none());
        assert!(
            !cmd.as_std()
                .get_args()
                .any(|a| a.to_string_lossy().contains("cookies"))
        );
        request.session = Some(Session::Browser {
            key: "firefox",
            path: path.clone(),
        });
        let (cmd, copy) = player_command(&request).unwrap();
        assert!(copy.is_none());
        let args = cmd
            .as_std()
            .get_args()
            .filter_map(|s| s.to_str())
            .collect::<Vec<_>>();
        assert!(args.windows(2).any(|p| p
            == [
                "--cookies-from-browser",
                &format!("firefox:{}", path.display())
            ]));
        assert!(!args.contains(&"--cookies"));
        std::fs::remove_dir(path).unwrap();
        assert!(matches!(player_command(&request), Err(Error::Cookies)));
    }

    #[test]
    fn cookies_must_be_an_export_and_writes_never_touch_the_source() {
        let mut input = NamedTempFile::new().unwrap();
        assert!(matches!(cookie_copy(input.path()), Err(Error::Cookies)));
        let header = b"# Netscape HTTP Cookie File\n";
        input.write_all(header).unwrap();
        let mut copy = cookie_copy(input.path()).unwrap();
        copy.write_all(b"# temporary changes\n").unwrap();
        assert_eq!(std::fs::read(input.path()).unwrap(), header);
    }
}
