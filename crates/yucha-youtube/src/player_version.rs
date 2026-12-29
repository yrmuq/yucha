// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! YoutubeIE._extract_player_url and _extract_signature_timestamp.
//! Read only the published player build number. The script is never evaluated.
use std::sync::{Arc, Mutex};
use url::Url;

pub(super) const MAX_SCRIPT: usize = 8 * 1024 * 1024;

#[derive(Clone, Default)]
pub(super) struct Versions(Arc<Mutex<Vec<(Url, u32)>>>);

impl Versions {
    pub fn get(&self, url: &Url) -> Option<u32> {
        self.0
            .lock()
            .ok()?
            .iter()
            .find(|(key, _)| key == url)
            .map(|(_, value)| *value)
    }

    pub fn insert(&self, url: Url, version: u32) {
        if let Ok(mut cache) = self.0.lock() {
            cache.retain(|(key, _)| *key != url);
            cache.truncate(3);
            cache.insert(0, (url, version));
        }
    }
}

pub(super) fn script(raw: &str) -> Option<Url> {
    let path = raw.strip_prefix("https://www.youtube.com").unwrap_or(raw);
    let components = path.strip_prefix("/s/player/")?;
    if raw.len() > 2048
        || !components.ends_with("/base.js")
        || components.split('/').any(|s| {
            s.is_empty()
                || matches!(s, "." | "..")
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
    {
        return None;
    }
    Url::parse(&format!("https://www.youtube.com{path}")).ok()
}

pub(super) fn timestamp(source: &str) -> Option<u32> {
    for name in ["signatureTimestamp", "sts"] {
        for (start, _) in source.match_indices(name) {
            let before = &source[..start];
            if before.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$')) {
                continue;
            }
            let rest = &source[start + name.len()..];
            let rest = match before.as_bytes().last() {
                Some(quote @ (b'"' | b'\'')) => match rest.strip_prefix(*quote as char) {
                    Some(rest) => rest,
                    None => continue,
                },
                _ => rest,
            };
            let Some(number) = rest.trim_start().strip_prefix(':').map(str::trim_start) else {
                continue;
            };
            let len = number.bytes().take_while(u8::is_ascii_digit).count();
            if (5..=8).contains(&len)
                && number[len..].trim_start().starts_with([',', '}'])
                && let Ok(n) = number[..len].parse()
                && n > 0
            {
                return Some(n);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_player_version_is_a_literal_number_on_a_fixed_origin() {
        let path = "/s/player/abc123/player_ias.vflset/en_US/base.js";
        let url = script(path).unwrap();
        assert_eq!(script(url.as_str()), Some(url));
        for other in [
            "https://example.com/s/player/1/base.js",
            "//example.com/s/player/1/base.js",
            "/s/player/a/../base.js",
            "/s/player/a/%2e/base.js",
            "/s/player/a/base.js?x=1",
            "/s/player/a/other.js",
        ] {
            assert!(script(other).is_none());
        }
        assert_eq!(
            timestamp("x={requests:12345, signatureTimestamp : 20987 };"),
            Some(20987)
        );
        assert_eq!(timestamp(r#"{"sts": 20000001,"x":1}"#), Some(20000001));
        for text in [
            "requests:12345}",
            "sts:123456789}",
            "sts:12345+1}",
            "signatureTimestamp:getValue()}",
        ] {
            assert!(timestamp(text).is_none());
        }
    }
}
