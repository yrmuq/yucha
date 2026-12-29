// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! One bundled yt-dlp process per extraction. Only the JSON result leaves the child.

use super::{Error, Request, formats::Formats};
use crate::diagnostics::Trace;
use rustix::process::{Pid, Signal, kill_process_group};
use std::{
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};

pub(super) const AGENT: &str = concat!("yucha/", env!("CARGO_PKG_VERSION"));
static WORKERS: Semaphore = Semaphore::const_new(2);
const MAX_JSON: u64 = 32 * 1024 * 1024;

pub(super) fn bin() -> Result<PathBuf, Error> {
    let path = std::env::current_exe().map_err(|_| Error::Unavailable)?;
    let dir = path.parent().ok_or(Error::Unavailable)?;
    if !dir.join("yt-dlp").is_file() || !dir.join("qjs").is_file() {
        return Err(Error::Unavailable);
    }
    Ok(dir.to_owned())
}

fn tool(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    for key in [
        "LD_LIBRARY_PATH",
        "PYTHONHOME",
        "PYTHONPATH",
        "NO_PROXY",
        "no_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        cmd.env_remove(key);
    }
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    cmd
}

fn cli(dir: &Path, diagnostic: bool) -> Command {
    let mut cmd = tool(&dir.join("yt-dlp"));
    cmd.args(["--ignore-config", "--no-plugin-dirs"]);
    if !diagnostic {
        cmd.args(["--quiet", "--no-warnings"]);
    }
    cmd
}

pub(crate) fn show_tool_versions() -> bool {
    let Ok(dir) = bin() else { return false };
    [cli(&dir, false), tool(&dir.join("qjs"))]
        .into_iter()
        .all(|cmd| {
            cmd.into_std()
                .arg("--version")
                .status()
                .is_ok_and(|s| s.success())
        })
}

fn locale() -> String {
    ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

fn subtitle_languages(locale: &str) -> String {
    let language = locale
        .split([':', '_', '.', '-', '@'])
        .next()
        .unwrap_or_default();
    if (2..=3).contains(&language.len()) && language.bytes().all(|b| b.is_ascii_alphabetic()) {
        format!("en.*,{}.*,-live_chat", language.to_ascii_lowercase())
    } else {
        "en.*,-live_chat".into()
    }
}

// yt-dlp writes its cookie jar on exit. Give it only a disposable copy.
pub(super) fn session_file(dir: &Path, jar: &str) -> Result<NamedTempFile, Error> {
    if !jar.starts_with("# Netscape HTTP Cookie File\n")
        || jar.len() as u64 > super::browser::MAX_FILE
    {
        return Err(Error::Cookies);
    }
    let mut file = NamedTempFile::new_in(dir).map_err(|_| Error::Profile)?;
    file.write_all(jar.as_bytes()).map_err(|_| Error::Profile)?;
    Ok(file)
}

pub(crate) fn format(height: u16) -> String {
    format!("bestvideo[height<={height}]+bestaudio/best[height<={height}]")
}

pub(super) fn languages() -> String {
    subtitle_languages(&locale())
}

fn command(
    dir: &Path,
    request: &Request,
    height: u16,
    languages: &str,
    jar: Option<&Path>,
    diagnostic: bool,
) -> Command {
    let mut cmd = cli(dir, diagnostic);
    // Keep these options in sync with v0.18.1 yucha/youtube.py::_extract.
    cmd.args([
        "--no-playlist",
        "--simulate",
        "--skip-download",
        "--dump-single-json",
        "--socket-timeout",
        "10",
        "--retries",
        "2",
        "--extractor-retries",
        "2",
        "--concurrent-fragments",
        "4",
        "--format",
        &format(height),
        "--write-subs",
        "--write-auto-subs",
        "--sub-langs",
        languages,
        "--sub-format",
        "ass/srt/best",
        "--no-js-runtimes",
        "--js-runtimes",
    ]);
    let mut runtime = std::ffi::OsString::from("quickjs:");
    runtime.push(dir.join("qjs"));
    cmd.arg(runtime);
    if request.proxy.is_some() {
        // Keep proxy credentials out of the process list.
        cmd.args(["--config-locations", "-"]).stdin(Stdio::piped());
    } else {
        cmd.args(["--proxy", "", "--force-ipv4"]);
    }
    if let Some(path) = jar {
        cmd.arg("--cookies").arg(path);
    }
    cmd.arg("--")
        .arg(&request.watch)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    cmd
}

// Cancel any QuickJS child with yt-dlp when switching videos.
struct ProcessGroup(Option<Pid>);
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

async fn read_bounded(stream: impl AsyncRead + Unpin, limit: u64) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    stream
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| Error::Player)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Player);
    }
    Ok(bytes)
}

fn failure(stderr: &[u8], signed: bool) -> Error {
    // Never log upstream errors. They may contain private URLs or account data.
    let msg = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if msg.contains("http error 429")
        || msg.contains("rate-limit")
        || msg.contains("too many requests")
    {
        Error::TryLater
    } else if msg.contains("sign in")
        || msg.contains("login required")
        || msg.contains("http error 401")
        || msg.contains("private video")
        || msg.contains("members-only")
    {
        if signed {
            Error::Verification
        } else {
            Error::LoginRequired
        }
    } else if msg.contains("http error 403") || msg.contains("http error 451") {
        Error::Blocked
    } else if msg.contains("timed out") {
        Error::Timeout
    } else if [
        "connection refused",
        "unable to download",
        "network is unreachable",
        "unable to connect",
        "temporary failure",
        "proxyerror",
    ]
    .iter()
    .any(|message| msg.contains(message))
    {
        Error::Network
    } else if msg.contains("unavailable") || msg.contains("has been removed") {
        Error::Unavailable
    } else {
        Error::Player
    }
}

async fn extract(
    dir: &Path,
    request: &Request,
    height: u16,
    cookies: Option<&str>,
    trace: &Trace,
) -> Result<Vec<u8>, Error> {
    let _slot = WORKERS.acquire().await.map_err(|_| Error::Unavailable)?;
    // yt-dlp passes scripts to QuickJS in temporary files. Isolate each lookup.
    let scratch = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|_| Error::Unavailable)?;
    let jar = cookies
        .map(|header| session_file(scratch.path(), header))
        .transpose()?;
    let mut cmd = command(
        dir,
        request,
        height,
        &languages(),
        jar.as_ref().map(|f| f.path()),
        trace.enabled(),
    );
    cmd.env("TMPDIR", scratch.path());
    trace.record(if request.proxy.is_some() {
        "yt-dlp via proxy"
    } else {
        "yt-dlp direct"
    });
    trace.record(if cookies.is_some() {
        "yt-dlp session"
    } else {
        "yt-dlp guest"
    });
    let mut child = cmd.spawn().map_err(|_| Error::Unavailable)?;
    let mut group = ProcessGroup(child.id().and_then(|id| Pid::from_raw(id as i32)));
    if let Some(proxy) = &request.proxy {
        let mut input = child.stdin.take().ok_or(Error::Proxy)?;
        input
            .write_all(format!("--proxy \"{proxy}\"\n").as_bytes())
            .await
            .map_err(|_| Error::Proxy)?;
    }
    let (json, errors) = tokio::try_join!(
        read_bounded(child.stdout.take().ok_or(Error::Player)?, MAX_JSON),
        read_bounded(child.stderr.take().ok_or(Error::Player)?, 256 * 1024),
    )?;
    let status = child.wait().await.map_err(|_| Error::Player)?;
    group.0 = None;
    if errors.windows(8).any(|s| s == b"WARNING:") {
        trace.record("yt-dlp warning");
    }
    if !status.success() {
        trace.record("yt-dlp failed");
        return Err(failure(&errors, cookies.is_some()));
    }
    trace.record("yt-dlp metadata received");
    Ok(json)
}

pub(super) async fn resolve(
    request: &Request,
    height: u16,
    cookies: Option<&str>,
    trace: &Trace,
) -> Result<Formats, Error> {
    if request.session.is_some() != cookies.is_some() {
        return Err(Error::Cookies);
    }
    let id = request
        .watch
        .strip_prefix("https://www.youtube.com/watch?v=")
        .filter(|id| {
            id.len() == 11
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        .ok_or(Error::InvalidUrl)?
        .to_owned();
    let data = extract(&bin()?, request, height, cookies, trace).await?;
    let mut formats = tokio::task::spawn_blocking(move || Formats::from_info(&data, &id))
        .await
        .map_err(|_| Error::Player)??;
    formats.requested_height = height;
    Ok(formats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn request() -> Request {
        Request {
            watch: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            proxy: None,
            session: None,
        }
    }

    #[test]
    fn stable_desktop_options_and_only_bundled_tools() {
        let dir = Path::new("/test dir/bin");
        let langs = subtitle_languages("ru_RU.UTF-8");
        assert_eq!(langs, "en.*,ru.*,-live_chat");
        assert_eq!(subtitle_languages("C"), "en.*,-live_chat");
        let debug = command(dir, &request(), 1080, &langs, None, true);
        assert!(
            !debug
                .as_std()
                .get_args()
                .any(|s| s == "--quiet" || s == "--no-warnings")
        );
        let cmd = command(dir, &request(), 1080, &langs, None, false);
        assert_eq!(cmd.as_std().get_program(), dir.join("yt-dlp"));
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect();
        for flag in [
            "--ignore-config",
            "--no-plugin-dirs",
            "--quiet",
            "--no-warnings",
            "--no-playlist",
            "--simulate",
            "--skip-download",
            "--dump-single-json",
            "--write-subs",
            "--write-auto-subs",
            "--no-js-runtimes",
            "--force-ipv4",
        ] {
            assert!(args.contains(&flag), "{flag}");
        }
        for pair in [
            ["--socket-timeout", "10"],
            ["--retries", "2"],
            ["--extractor-retries", "2"],
            ["--concurrent-fragments", "4"],
            [
                "--format",
                "bestvideo[height<=1080]+bestaudio/best[height<=1080]",
            ],
            ["--sub-langs", "en.*,ru.*,-live_chat"],
            ["--sub-format", "ass/srt/best"],
            ["--js-runtimes", "quickjs:/test dir/bin/qjs"],
            ["--proxy", ""],
            ["--", "https://www.youtube.com/watch?v=abcdefghijk"],
        ] {
            assert!(args.windows(2).any(|p| p == pair), "{pair:?}");
        }
        assert!(!args.contains(&"--cookies"));
    }

    #[tokio::test]
    async fn pass_private_options_without_disclosing_them_in_process_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("yt-dlp");
        fs::write(
            &script,
            r#"#!/bin/sh
set -eu
case "$*" in *fixture*|*--force-ipv4*) exit 1 ;; esac
IFS= read -r line
test "$line" = '--proxy "http://fixture:password@127.0.0.1:8123/"'
while test "$1" != "--cookies"; do shift; done
test "$(dirname "$2")" = "$TMPDIR"
test "$(stat -c %a "$TMPDIR")" = 700
printf 'test' > "$TMPDIR/test.js"
grep -q 'fixture_cookie' "$2"
printf '%s' "$2"
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut req = request();
        req.proxy = Some("http://fixture:password@127.0.0.1:8123/".parse().unwrap());
        let out = extract(tmp.path(), &req, 720, Some("# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tfixture_cookie\n"),&Trace::default())
            .await
            .unwrap();
        let jar = PathBuf::from(String::from_utf8(out).unwrap());
        assert!(!jar.as_os_str().is_empty() && !jar.exists());
        assert!(!jar.parent().unwrap().exists());
        assert!(session_file(tmp.path(), "SID=x\nbad").is_err());
    }

    #[test]
    fn failures_are_classified_without_returning_account_details() {
        assert_eq!(
            failure(b"Sign in to confirm your age", false),
            Error::LoginRequired
        );
        assert_eq!(
            failure(b"Sign in to confirm your age", true),
            Error::Verification
        );
        assert_eq!(failure(b"HTTP Error 429", false), Error::TryLater);
        assert_eq!(
            failure(b"Unable to download: HTTP Error 403", false),
            Error::Blocked
        );
        assert_eq!(failure(b"connection refused", false), Error::Network);
    }
}
