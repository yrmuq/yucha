// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Local, opt-in YouTube login. No account headers on the media client.

use super::{
    Error,
    browser::{self, Session},
    keyring,
};
use cookie_scoop::{
    BrowserName, GetCookiesOptions, GetCookiesResult,
    providers::chromium::{
        crypto::{DecryptError, decrypt_chromium_aes128_cbc, derive_aes128_cbc_key},
        shared::{DecryptFn, get_cookies_from_chrome_sqlite_db},
    },
};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
const HEADER: &str = "# Netscape HTTP Cookie File\n";
const MAX_COOKIE_HEADER: usize = 32_768;
const YOUTUBE_ORIGIN: &str = "https://www.youtube.com/";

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
            let mut result = read_browser_cookies(key, path).await?;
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

async fn read_browser_cookies(key: &str, path: &Path) -> Result<GetCookiesResult, Error> {
    if key == "firefox" {
        return Ok(cookie_scoop::get_cookies(firefox_profile(path)?).await);
    }
    read_chromium_cookies(key, path).await
}

fn firefox_profile(path: &Path) -> Result<GetCookiesOptions, Error> {
    if !browser::valid_path(path) || !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(Error::Profile);
    }
    let path = path.to_str().ok_or(Error::Profile)?;
    Ok(GetCookiesOptions::new(YOUTUBE_ORIGIN)
        .debug(false)
        .include_expired(false)
        .timeout_ms(5000)
        .browsers(vec![BrowserName::Firefox])
        .firefox_profile(path))
}

fn chromium_browser_name(key: &str) -> Result<BrowserName, Error> {
    match key {
        "edge" => Ok(BrowserName::Edge),
        "chrome" | "chromium" | "brave" | "vivaldi" | "opera" => Ok(BrowserName::Chrome),
        _ => Err(Error::Profile),
    }
}

fn chromium_cookies_db(profile: &Path) -> Result<PathBuf, Error> {
    if !browser::valid_path(profile) || !profile.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(Error::Profile);
    }
    let mut best: Option<(PathBuf, Option<SystemTime>)> = None;
    for rel in ["Cookies", "Network/Cookies"] {
        let candidate = profile.join(rel);
        let Ok(meta) = candidate.symlink_metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().ok();
        let replace = match &best {
            None => true,
            Some((_, prev)) => matches!((prev, modified), (Some(a), Some(b)) if b > *a),
        };
        if replace {
            best = Some((candidate, modified));
        }
    }
    best.map(|(path, _)| path).ok_or(Error::Profile)
}

fn chromium_decrypter(passwords: &[String], needs_keyring: Option<Arc<AtomicBool>>) -> DecryptFn {
    let empty_key = derive_aes128_cbc_key("", 1);
    let v10_keys = vec![derive_aes128_cbc_key("peanuts", 1), empty_key.clone()];
    let mut v11_keys: Vec<Vec<u8>> = passwords
        .iter()
        .map(|password| derive_aes128_cbc_key(password, 1))
        .collect();
    v11_keys.push(empty_key);
    Box::new(move |encrypted, host| match encrypted.get(..3) {
        Some(b"v10") => decrypt_chromium_aes128_cbc(encrypted, &v10_keys, host, false),
        Some(b"v11") => match decrypt_chromium_aes128_cbc(encrypted, &v11_keys, host, false) {
            Ok(value) => Ok(value),
            Err(err) => {
                if let Some(flag) = &needs_keyring {
                    flag.store(true, Ordering::Relaxed);
                }
                Err(err)
            }
        },
        _ => Err(DecryptError::InvalidCiphertext),
    })
}

async fn read_chromium_cookies(key: &str, path: &Path) -> Result<GetCookiesResult, Error> {
    let browser = chromium_browser_name(key)?;
    let db_path = chromium_cookies_db(path)?;
    let db_str = db_path.to_str().ok_or(Error::Profile)?;
    let profile_name = path.file_name().and_then(|n| n.to_str());
    let origins = [YOUTUBE_ORIGIN.to_owned()];

    // Probe without touching the system keyring so plaintext / v10 stores never prompt.
    let needs_keyring = Arc::new(AtomicBool::new(false));
    let initial = get_cookies_from_chrome_sqlite_db(
        db_str,
        profile_name,
        false,
        &origins,
        None,
        chromium_decrypter(&[], Some(Arc::clone(&needs_keyring))),
        browser,
    )
    .await;
    if !needs_keyring.load(Ordering::Relaxed) {
        return Ok(initial);
    }
    let passwords = keyring::chromium_passwords(key).await;
    if passwords.is_empty() {
        return Ok(initial);
    }
    Ok(get_cookies_from_chrome_sqlite_db(
        db_str,
        profile_name,
        false,
        &origins,
        None,
        chromium_decrypter(&passwords, None),
        browser,
    )
    .await)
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
        let options = firefox_profile(path).unwrap();
        assert_eq!(options.browsers, Some(vec![BrowserName::Firefox]));
        assert_eq!(options.url, YOUTUBE_ORIGIN);
        assert_eq!(options.include_expired, Some(false));
        assert_eq!(options.firefox_profile.as_deref(), path.to_str());
        assert!(firefox_profile(&path.join("missing")).is_err());

        for (key, kind) in [
            ("chrome", BrowserName::Chrome),
            ("chromium", BrowserName::Chrome),
            ("brave", BrowserName::Chrome),
            ("vivaldi", BrowserName::Chrome),
            ("opera", BrowserName::Chrome),
            ("edge", BrowserName::Edge),
        ] {
            assert_eq!(chromium_browser_name(key), Ok(kind));
        }
        assert_eq!(chromium_browser_name("unknown"), Err(Error::Profile));
    }

    #[test]
    fn chromium_cookies_db_handles_legacy_network_and_rejects_symlinks() {
        let dir = tempdir().unwrap();
        let path = dir.path();
        assert_eq!(chromium_cookies_db(path), Err(Error::Profile));

        let network = path.join("Network");
        fs::create_dir_all(&network).unwrap();
        let net_db = network.join("Cookies");
        fs::write(&net_db, b"sqlite").unwrap();
        assert_eq!(chromium_cookies_db(path).unwrap(), net_db);

        let root_db = path.join("Cookies");
        fs::write(&root_db, b"sqlite").unwrap();
        assert!(matches!(chromium_cookies_db(path), Ok(p) if p == root_db || p == net_db));

        let link_dir = tempdir().unwrap();
        symlink(&root_db, link_dir.path().join("Cookies")).unwrap();
        assert_eq!(chromium_cookies_db(link_dir.path()), Err(Error::Profile));
    }

    #[test]
    fn chromium_decrypter_defers_keyring_until_v11_needs_stored_key() {
        // AES-128-CBC vectors derived with PBKDF2-HMAC-SHA1(pw, "saltysalt", 1) and 16-space IV.
        let v10 = [
            118u8, 49, 48, 82, 31, 254, 180, 215, 25, 136, 42, 107, 153, 16, 177, 24, 97, 237, 150,
        ];
        let v11 = [
            118u8, 49, 49, 127, 200, 138, 98, 107, 39, 58, 214, 151, 152, 74, 225, 96, 135, 128,
            144,
        ];

        let needs_keyring = Arc::new(AtomicBool::new(false));
        let probe = chromium_decrypter(&[], Some(Arc::clone(&needs_keyring)));
        assert_eq!(probe(&v10, None).unwrap(), "yt-v10-cookie");
        assert!(!needs_keyring.load(Ordering::Relaxed));

        assert!(probe(&v11, None).is_err());
        assert!(needs_keyring.load(Ordering::Relaxed));

        let unlocked = chromium_decrypter(&["test-keyring-secret".to_owned()], None);
        assert_eq!(unlocked(&v11, None).unwrap(), "yt-v11-cookie");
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
