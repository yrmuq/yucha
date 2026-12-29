// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Local, opt-in YouTube login. No account headers on the media client.

use super::{
    Error,
    browser::{self, Session},
};
use cookie_scoop::{BrowserName, ChromiumBrowser, GetCookiesOptions};
use std::{
    fs::File,
    io::Read,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;
mod signin;

// Import is the only explicit sign-in check. yt-dlp handles playback itself.
pub(super) async fn verify(proxy: Option<&Url>, session: &Session) -> Result<String, Error> {
    use reqwest::{
        StatusCode,
        header::{COOKIE, HeaderValue},
    };
    let header = cookies(session).await?;
    let mut value = HeaderValue::from_str(&header).map_err(|_| Error::Cookies)?;
    value.set_sensitive(true);
    let client = super::client(proxy)?
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| Error::Unavailable)?;
    let mut response = client
        .get("https://www.youtube.com/")
        .header(COOKIE, value)
        .send()
        .await
        .map_err(|_| Error::Network)?;
    match response.status() {
        StatusCode::OK => (),
        StatusCode::TOO_MANY_REQUESTS => return Err(Error::TryLater),
        s if s.is_server_error() => return Err(Error::Network),
        _ => return Err(Error::Cookies),
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
        if chunk.len() > signin::MAX_PAGE - body.len() {
            return Err(Error::Cookies);
        }
        body.extend_from_slice(&chunk);
    }
    let signed = tokio::task::spawn_blocking(move || {
        std::str::from_utf8(&body).ok().and_then(signin::signed_in)
    })
    .await
    .map_err(|_| Error::Unavailable)?;
    if signed != Some(true) {
        return Err(Error::Cookies);
    }
    Ok(header)
}

pub(super) async fn cookies(session: &Session) -> Result<String, Error> {
    let header = match session {
        Session::Imported(path) => {
            let path = path.clone();
            tokio::task::spawn_blocking(move || export(&path))
                .await
                .map_err(|_| Error::Profile)??
        }
        Session::Browser { key, path } => {
            let options = profile(key, path)?;
            let mut result = cookie_scoop::get_cookies(options).await;
            result.cookies.retain(|c| {
                allowed(
                    c.domain.as_deref().unwrap_or_default(),
                    c.path.as_deref().unwrap_or_default(),
                    &c.name,
                    &c.value,
                )
            });
            if result.cookies.is_empty() && !result.warnings.is_empty() {
                return Err(Error::Profile);
            }
            cookie_scoop::to_cookie_header(&result.cookies, &Default::default())
        }
    };
    if header.is_empty() || header.len() > 32768 {
        return Err(Error::Cookies);
    }
    Ok(header)
}

fn profile(key: &str, path: &Path) -> Result<GetCookiesOptions, Error> {
    if !browser::valid_path(path) || !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(Error::Profile);
    }
    let path = path.to_str().ok_or(Error::Profile)?;
    let options = GetCookiesOptions::new("https://www.youtube.com/")
        .debug(false)
        .include_expired(false)
        .timeout_ms(5000);
    Ok(match key {
        "firefox" => options
            .browsers(vec![BrowserName::Firefox])
            .firefox_profile(path),
        "edge" => options.browsers(vec![BrowserName::Edge]).edge_profile(path),
        "chrome" | "chromium" | "brave" => options
            .browsers(vec![BrowserName::Chrome])
            .chrome_profile(path)
            .chromium_browser(match key {
                "chrome" => ChromiumBrowser::Chrome,
                "chromium" => ChromiumBrowser::Chromium,
                _ => ChromiumBrowser::Brave,
            }),
        _ => return Err(Error::Profile),
    })
}

fn allowed(domain: &str, path: &str, name: &str, value: &str) -> bool {
    matches!(
        domain,
        ".youtube.com" | "youtube.com" | "www.youtube.com" | ".www.youtube.com"
    ) && path == "/"
        && !name.is_empty()
        && !name.contains('=')
        && name
            .bytes()
            .chain(value.bytes())
            .all(|b| b.is_ascii_graphic() && b != b';')
}

fn export(path: &Path) -> Result<String, Error> {
    if !browser::valid_file(path) {
        return Err(Error::Profile);
    }
    let file = File::open(path).map_err(|_| Error::Profile)?;
    let mut text = String::new();
    file.take(browser::MAX_FILE + 1)
        .read_to_string(&mut text)
        .map_err(|_| Error::Profile)?;
    if text.len() as u64 > browser::MAX_FILE
        || !matches!(
            text.lines().next(),
            Some("# Netscape HTTP Cookie File" | "# HTTP Cookie File")
        )
    {
        return Err(Error::Cookies);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Cookies)?
        .as_secs();
    let mut header = String::new();
    for line in text.lines().skip(1) {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        let fields: Vec<_> = line.splitn(8, '\t').collect();
        let [
            domain,
            "TRUE" | "FALSE",
            path,
            "TRUE" | "FALSE",
            expiry,
            name,
            value,
        ] = fields.as_slice()
        else {
            continue;
        };
        if !allowed(domain, path, name, value)
            || !(expiry.is_empty() || expiry.parse::<u64>().is_ok_and(|t| t == 0 || t > now))
        {
            continue;
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(name);
        header.push('=');
        header.push_str(value);
    }
    if header.is_empty() {
        return Err(Error::Cookies);
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, time::Duration};
    use tempfile::tempdir;

    const SAMPLE: &str =
        "# Netscape HTTP Cookie File\n#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tdemo\tfixture\n";

    #[test]
    fn only_selected_profile_and_youtube_origin_are_enabled() {
        let dir = tempdir().unwrap();
        let path = dir.path();
        for (key, kind) in [
            ("firefox", BrowserName::Firefox),
            ("chrome", BrowserName::Chrome),
            ("brave", BrowserName::Chrome),
            ("chromium", BrowserName::Chrome),
            ("edge", BrowserName::Edge),
        ] {
            let options = profile(key, path).unwrap();
            assert_eq!(options.browsers, Some(vec![kind]));
            assert_eq!(options.url, "https://www.youtube.com/");
            assert_eq!(options.include_expired, Some(false));
            assert_eq!(
                options
                    .firefox_profile
                    .or(options.edge_profile)
                    .or(options.chrome_profile)
                    .as_deref(),
                path.to_str()
            );
        }
        assert!(profile("unknown", path).is_err());
        assert!(profile("firefox", &path.join("missing")).is_err());
    }

    #[test]
    fn exported_session_is_read_only_scoped_and_unexpired() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("export.txt");
        let text = format!(
            "{SAMPLE}www.youtube.com\tFALSE\t/\tTRUE\t4102444800\tother\tone=two\n\
            .youtube.com.evil.example\tTRUE\t/\tTRUE\t0\tbad\tother\n\
            .notyoutube.com\tTRUE\t/\tTRUE\t0\tbad\tother\n\
            .youtube.com\tTRUE\t/\tTRUE\t1\tbad\told\n\
            .youtube.com\tTRUE\t/test\tTRUE\t0\tbad\tpath\n\
            .youtube.com\tTRUE\t/\tTRUE\t0\tdemo\tbad;second\n"
        );
        fs::write(&path, &text).unwrap();
        assert_eq!(export(&path).unwrap(), "demo=fixture; other=one=two");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert_eq!(export(&link), Err(Error::Profile));
        fs::write(&path, "unrelated").unwrap();
        assert_eq!(export(&path), Err(Error::Cookies));
        fs::write(&path, "# HTTP Cookie File\n").unwrap();
        assert_eq!(export(&path), Err(Error::Cookies));
        File::create(&path)
            .unwrap()
            .set_len(browser::MAX_FILE + 1)
            .unwrap();
        assert_eq!(export(&path), Err(Error::Profile));
    }

    #[tokio::test]
    async fn validation_uses_the_configured_route_and_rejects_an_unverified_session() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("export.txt");
        fs::write(&path, SAMPLE).unwrap();
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let route = Url::parse(&format!("http://{}", proxy.local_addr().unwrap())).unwrap();
        let reject = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let (mut socket, _) = proxy.accept().await.unwrap();
            let mut buf = [0; 1024];
            let n = socket.read(&mut buf).await.unwrap();
            let connect = String::from_utf8_lossy(&buf[..n]);
            assert!(connect.starts_with("CONNECT www.youtube.com:443 "));
            assert!(!connect.contains("fixture"));
        });
        let result = verify(Some(&route), &Session::Imported(path)).await;
        assert!(matches!(result, Err(Error::Network)));
        tokio::time::timeout(Duration::from_secs(2), reject)
            .await
            .unwrap()
            .unwrap();
    }
}
