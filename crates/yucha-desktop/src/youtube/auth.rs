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
const HEADER: &str = "# Netscape HTTP Cookie File\n";
const MAX_COOKIE_HEADER: usize = 32_768;

// Match the release import check locally, without contacting YouTube on import.
pub(super) fn account(jar: &str) -> bool {
    let (mut login, mut session) = (false, false);
    for line in jar.lines().skip(1) {
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() != 7 || fields[6].is_empty() {
            continue;
        }
        login |= fields[5] == "LOGIN_INFO";
        session |= matches!(
            fields[5],
            "SAPISID" | "__Secure-1PAPISID" | "__Secure-3PAPISID"
        );
    }
    login && session
}

/// Convert a validated Netscape cookie jar into a `Cookie` header scoped strictly to YouTube.
pub(super) fn header(jar: &str) -> Result<String, Error> {
    if !jar.starts_with(HEADER) || jar.len() as u64 > browser::MAX_FILE {
        return Err(Error::Cookies);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Cookies)?
        .as_secs();
    let mut header = String::new();
    for line in jar.lines().skip(1) {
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
        if header.len() > MAX_COOKIE_HEADER {
            return Err(Error::Cookies);
        }
    }
    if header.is_empty() {
        return Err(Error::Cookies);
    }
    Ok(header)
}

pub(super) async fn cookies(session: &Session) -> Result<String, Error> {
    let jar = match session {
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
            use std::fmt::Write as _;
            let mut jar = String::from(HEADER);
            for c in result.cookies {
                let domain = c.domain.as_deref().ok_or(Error::Cookies)?;
                let subdomains = if domain.starts_with('.') {
                    "TRUE"
                } else {
                    "FALSE"
                };
                let secure = if c.secure.unwrap_or(true) {
                    "TRUE"
                } else {
                    "FALSE"
                };
                let expires = c.expires.unwrap_or(0).max(0);
                writeln!(
                    jar,
                    "{domain}\t{subdomains}\t/\t{secure}\t{expires}\t{}\t{}",
                    c.name, c.value
                )
                .map_err(|_| Error::Cookies)?;
            }
            jar
        }
    };
    if jar == HEADER || jar.len() as u64 > browser::MAX_FILE {
        return Err(Error::Cookies);
    }
    Ok(jar)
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
    let mut jar = String::from(HEADER);
    for line in text.lines().skip(1) {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        let fields: Vec<_> = line.splitn(8, '\t').collect();
        let [
            domain,
            "TRUE" | "FALSE",
            path,
            secure @ ("TRUE" | "FALSE"),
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
        let subdomains = if domain.starts_with('.') {
            "TRUE"
        } else {
            "FALSE"
        };
        let expiry = if expiry.is_empty() { "0" } else { expiry };
        jar.push_str(&format!(
            "{domain}\t{subdomains}\t/\t{secure}\t{expiry}\t{name}\t{value}\n"
        ));
    }
    if jar == HEADER {
        return Err(Error::Cookies);
    }
    Ok(jar)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};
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
        let cookies = export(&path).unwrap();
        assert_eq!(cookies.lines().count(), 3);
        assert!(cookies.contains(".youtube.com\tTRUE\t/\tTRUE\t0\tdemo\tfixture\n"));
        assert!(cookies.contains("www.youtube.com\tFALSE\t/\tTRUE\t4102444800\tother\tone=two\n"));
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

    #[test]
    fn release_account_check_needs_both_nonempty_cookies() {
        let login = format!("{HEADER}.youtube.com\tTRUE\t/\tTRUE\t0\tLOGIN_INFO\tfixture\n");
        assert!(!account(&login));
        for key in ["SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"] {
            let item = format!(".youtube.com\tTRUE\t/\tTRUE\t0\t{key}\t");
            assert!(!account(&format!("{login}{item}\n")));
            assert!(!account(&format!("{HEADER}{item}fixture\n")));
            assert!(account(&format!("{login}{item}fixture\n")));
        }
    }
}
