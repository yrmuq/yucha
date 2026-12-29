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
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::{NamedTempFile, TempDir};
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

fn lookup(dir: &Path, height: u16, languages: &str, diagnostic: bool) -> Command {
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
    cmd.arg(runtime)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    cmd
}

fn command(
    dir: &Path,
    request: &Request,
    height: u16,
    languages: &str,
    jar: Option<&Path>,
    diagnostic: bool,
) -> Command {
    let mut cmd = lookup(dir, height, languages, diagnostic);
    if request.proxy.is_some() {
        // Keep proxy credentials out of the process list.
        cmd.args(["--config-locations", "-"]).stdin(Stdio::piped());
    } else {
        cmd.args(["--proxy", "", "--force-ipv4"]);
    }
    if let Some(path) = jar {
        cmd.arg("--cookies").arg(path);
    }
    cmd.arg("--").arg(&request.watch);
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

fn scratch() -> Result<TempDir, Error> {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|_| Error::Unavailable)
}

struct Waiting {
    group: ProcessGroup,
    child: tokio::process::Child,
    scratch: TempDir,
    height: u16,
    diagnostic: bool,
}

impl Waiting {
    // Bootstrap the executable without a URL, route or cookies. One extraction consumes it.
    fn launch(dir: &Path, height: u16, diagnostic: bool) -> Result<Self, Error> {
        let scratch = scratch()?;
        let child = lookup(dir, height, &languages(), diagnostic)
            .args(["--config-locations", "-"])
            .stdin(Stdio::piped())
            .current_dir(scratch.path())
            .env("TMPDIR", scratch.path())
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            group: ProcessGroup(child.id().and_then(|id| Pid::from_raw(id as i32))),
            child,
            scratch,
            height,
            diagnostic,
        })
    }

    async fn submit(
        &mut self,
        request: &Request,
        jar: Option<&NamedTempFile>,
    ) -> Result<(), Error> {
        let mut options = match &request.proxy {
            Some(proxy) => format!("--proxy \"{proxy}\"\n"),
            None => "--proxy \"\"\n--force-ipv4\n".to_owned(),
        };
        if let Some(file) = jar {
            // The temporary file lives in this child's private working directory.
            let name = file
                .path()
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or(Error::Profile)?;
            options.push_str(&format!("--cookies {name}\n"));
        }
        // Only canonical watch URLs reach this function. Do not terminate global CLI parsing.
        options.push_str(&request.watch);
        options.push('\n');
        let mut input = self.child.stdin.take().ok_or(Error::Unavailable)?;
        input
            .write_all(options.as_bytes())
            .await
            .map_err(|_| Error::Unavailable)
    }
}

#[derive(Clone, Default)]
pub(super) struct Standby(Arc<Mutex<Option<Waiting>>>);

impl Standby {
    pub fn warm(&self, rt: &tokio::runtime::Runtime, height: u16, diagnostic: bool) {
        let slot = Arc::downgrade(&self.0);
        rt.spawn(async move {
            let Some(state) = slot.upgrade() else { return };
            let pid = {
                let Ok(mut entry) = state.lock() else { return };
                if entry.is_some() {
                    return;
                }
                let Ok(waiting) = bin().and_then(|dir| Waiting::launch(&dir, height, diagnostic))
                else {
                    return;
                };
                let pid = waiting.child.id();
                *entry = Some(waiting);
                pid
            };
            drop(state);
            tokio::time::sleep(Duration::from_secs(30)).await;
            if let Some(state) = slot.upgrade()
                && let Ok(mut entry) = state.lock()
                && entry.as_ref().is_some_and(|w| w.child.id() == pid)
            {
                entry.take();
            }
        });
    }

    fn take(&self, height: u16, diagnostic: bool) -> Option<Waiting> {
        let mut waiting = self.0.lock().ok()?.take()?;
        (waiting.height == height
            && waiting.diagnostic == diagnostic
            && waiting.child.try_wait().ok()?.is_none())
        .then_some(waiting)
    }
}

async fn extract(
    dir: &Path,
    request: &Request,
    height: u16,
    cookies: Option<&str>,
    trace: &Trace,
    standby: Option<&Standby>,
) -> Result<Vec<u8>, Error> {
    trace.record("yt-dlp requested");
    let _slot = WORKERS.acquire().await.map_err(|_| Error::Unavailable)?;
    let diagnostic = trace.enabled();
    let warm = standby.and_then(|s| s.take(height, diagnostic));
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
    if let Some(mut waiting) = warm {
        let jar = cookies
            .map(|s| session_file(waiting.scratch.path(), s))
            .transpose()?;
        if waiting.submit(request, jar.as_ref()).await.is_ok() {
            trace.record("yt-dlp ready process");
            return output(waiting, trace, cookies.is_some(), true).await;
        }
        trace.record("yt-dlp startup retry");
    }
    let mut job = cold(dir, request, height, cookies, diagnostic)?;
    if let Some(proxy) = &request.proxy {
        let mut input = job.child.stdin.take().ok_or(Error::Proxy)?;
        input
            .write_all(format!("--proxy \"{proxy}\"\n").as_bytes())
            .await
            .map_err(|_| Error::Proxy)?;
    }
    output(job, trace, cookies.is_some(), standby.is_some()).await
}

fn cold(
    dir: &Path,
    request: &Request,
    height: u16,
    cookies: Option<&str>,
    diagnostic: bool,
) -> Result<Waiting, Error> {
    let scratch = scratch()?;
    let jar = cookies
        .map(|header| session_file(scratch.path(), header))
        .transpose()?;
    let mut cmd = command(
        dir,
        request,
        height,
        &languages(),
        jar.as_ref().map(|f| f.path()),
        diagnostic,
    );
    cmd.env("TMPDIR", scratch.path());
    let child = cmd.spawn().map_err(|_| Error::Unavailable)?;
    if let Some(jar) = jar {
        // TempDir removes the file when the process finishes or is cancelled.
        jar.keep().map_err(|_| Error::Profile)?;
    }
    Ok(Waiting {
        group: ProcessGroup(child.id().and_then(|id| Pid::from_raw(id as i32))),
        child,
        scratch,
        height,
        diagnostic,
    })
}

// Read only this extractor's direct children. A worker thread can launch QuickJS.
fn running_js(pid: u32) -> std::io::Result<bool> {
    use std::{fs, io::ErrorKind};
    let mut supported = false;
    for thread in fs::read_dir(format!("/proc/{pid}/task"))? {
        let path = thread?.path().join("children");
        let children = match fs::read_to_string(path) {
            Ok(children) => children,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        supported = true;
        for child in children
            .split_ascii_whitespace()
            .filter_map(|s| s.parse::<u32>().ok())
        {
            match fs::read_to_string(format!("/proc/{child}/comm")) {
                Ok(name) if name.trim_end() == "qjs" => return Ok(true),
                Ok(_) => (),
                Err(error) if error.kind() == ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
    }
    if supported {
        Ok(false)
    } else {
        Err(ErrorKind::Unsupported.into())
    }
}

// Count wall time once even when several JS invocations overlap. No detached tasks.
async fn timed<T>(read: impl Future<Output = T>, pid: u32, trace: &Trace, opening: bool) -> T {
    let start = std::time::Instant::now();
    let mut last = start;
    let mut active = false;
    let mut elapsed = Duration::ZERO;
    let mut tick = tokio::time::interval(Duration::from_millis(25));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(read);
    loop {
        tokio::select! {
            biased;
            result = &mut read => {
                if active { elapsed += last.elapsed(); }
                trace.lookup(opening, start.elapsed(), Some(elapsed));
                return result;
            }
            _ = tick.tick() => {
                if !trace.enabled() {
                    return read.await;
                }
                let Ok(current) = running_js(pid) else {
                    let result = read.await;
                    trace.lookup(opening, start.elapsed(), None);
                    return result;
                };
                let now = std::time::Instant::now();
                if active { elapsed += now.duration_since(last); }
                last = now;
                active = current;
            }
        }
    }
}

async fn output(
    mut job: Waiting,
    trace: &Trace,
    signed: bool,
    opening: bool,
) -> Result<Vec<u8>, Error> {
    let child = &mut job.child;
    let stdout = child.stdout.take().ok_or(Error::Player)?;
    let stderr = child.stderr.take().ok_or(Error::Player)?;
    let read = async {
        tokio::try_join!(
            read_bounded(stdout, MAX_JSON),
            read_bounded(stderr, 256 * 1024),
        )
    };
    let (json, errors) = if job.diagnostic
        && let Some(pid) = child.id()
    {
        timed(read, pid, trace, opening).await
    } else {
        read.await
    }?;
    let status = child.wait().await.map_err(|_| Error::Player)?;
    job.group.0 = None;
    if errors.windows(8).any(|s| s == b"WARNING:") {
        trace.record("yt-dlp warning");
    }
    if !status.success() {
        trace.record("yt-dlp failed");
        return Err(failure(&errors, signed));
    }
    trace.record("yt-dlp metadata received");
    Ok(json)
}

pub(super) async fn resolve(
    request: &Request,
    height: u16,
    cookies: Option<&str>,
    trace: &Trace,
    standby: Option<&Standby>,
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
    let data = extract(&bin()?, request, height, cookies, trace, standby).await?;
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

    const JAR: &str =
        "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tfixture_cookie\n";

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
        let out = extract(tmp.path(), &req, 720, Some(JAR), &Trace::default(), None)
            .await
            .unwrap();
        let jar = PathBuf::from(String::from_utf8(out).unwrap());
        assert!(!jar.as_os_str().is_empty() && !jar.exists());
        assert!(!jar.parent().unwrap().exists());
        assert!(session_file(tmp.path(), "SID=x\nbad").is_err());
    }

    #[tokio::test]
    async fn warm_lookup_uses_the_confirmed_route_and_private_copy_once() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("yt-dlp");
        fs::write(
            &script,
            r#"#!/bin/sh
set -eu
case "$*" in *fixture*|*youtube.com*|*--cookies*|*--force-ipv4*) exit 1 ;; esac
IFS= read -r proxy
IFS= read -r cookie
IFS= read -r watch
test "$proxy" = '--proxy "http://fixture:password@127.0.0.1:8123/"'
test "$watch" = "https://www.youtube.com/watch?v=abcdefghijk"
test "$PWD" = "$TMPDIR"
grep -q 'fixture_cookie' "${cookie#--cookies }"
printf 'ready'
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut req = request();
        req.proxy = Some("http://fixture:password@127.0.0.1:8123/".parse().unwrap());
        let standby = Standby::default();
        let waiting = Waiting::launch(tmp.path(), 720, false).unwrap();
        let scratch = waiting.scratch.path().to_owned();
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        *standby.0.lock().unwrap() = Some(waiting);
        let result = extract(
            tmp.path(),
            &req,
            720,
            Some(JAR),
            &Trace::default(),
            Some(&standby),
        )
        .await
        .unwrap();
        assert_eq!(result, b"ready");
        assert!(!scratch.exists());
        assert!(standby.take(720, false).is_none());
    }

    #[tokio::test]
    async fn debug_report_measures_only_the_extractors_own_quickjs_process() {
        use crate::diagnostics::Diagnostics;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("yt-dlp");
        let js = dir.path().join("qjs");
        fs::write(&js, "#!/bin/sh\nsleep 0.4\nexit 0\n").unwrap();
        fs::set_permissions(&js, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            &script,
            r#"#!/bin/sh
set -eu
sleep 0.3
"$(dirname "$0")/qjs"
printf 'fixture'
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let trace = Trace::default();
        let mut log = Diagnostics::default();
        log.enable(true);
        log.youtube(&trace);
        let standby = Standby::default();
        let bytes = extract(dir.path(), &request(), 720, None, &trace, Some(&standby))
            .await
            .unwrap();
        assert_eq!(bytes, b"fixture");
        log.youtube(&trace);
        let report = fs::read_to_string(log.export(dir.path()).unwrap()).unwrap();
        assert!(report.contains("yt-dlp opening  total "));
        assert!(!report.contains("fixture") && !report.contains("abcdefghijk"));
        if running_js(std::process::id()).is_err() {
            assert!(report.contains("timing unavailable"));
            return;
        }
        let value = report.split_once("QuickJS-NG ~").unwrap().1;
        let ms = value
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert!((200..600).contains(&ms), "{ms}");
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
