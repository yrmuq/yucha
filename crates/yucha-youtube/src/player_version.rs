// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! YouTube player JS URL validation, variant mapping, STS extraction, and script cache.
//! Adapted from yt-dlp YoutubeIE._extract_player_url, _construct_player_url,
//! and _extract_signature_timestamp.

use std::sync::{Arc, Mutex};
use url::Url;

pub(crate) const MAX_SCRIPT: usize = 10 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct PlayerAsset {
    pub(crate) sts: Option<u32>,
    pub(crate) source: Arc<String>,
}

#[derive(Clone, Default)]
pub(crate) struct PlayerCache(Arc<Mutex<Vec<(Url, PlayerAsset)>>>);

impl PlayerCache {
    pub fn get(&self, url: &Url) -> Option<PlayerAsset> {
        self.0
            .lock()
            .ok()?
            .iter()
            .find(|(key, _)| key == url)
            .map(|(_, value)| value.clone())
    }

    pub fn insert(&self, url: Url, asset: PlayerAsset) {
        if let Ok(mut cache) = self.0.lock() {
            cache.retain(|(key, _)| *key != url);
            cache.truncate(3);
            cache.insert(0, (url, asset));
        }
    }
}

/// Validate a YouTube player script URL under `https://www.youtube.com/s/player/.../*.js`.
pub(crate) fn script(raw: &str) -> Option<Url> {
    let path = raw.strip_prefix("https://www.youtube.com").unwrap_or(raw);
    let components = path.strip_prefix("/s/player/")?;
    if raw.len() > 2048
        || !components.ends_with(".js")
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

/// Extract the hexadecimal player build ID from `/s/player/<id>/...`.
pub(crate) fn player_id(raw: &str) -> Option<&str> {
    let path = raw.strip_prefix("https://www.youtube.com").unwrap_or(raw);
    let rest = path.strip_prefix("/s/player/")?;
    let id = rest.split('/').next()?;
    (id.len() >= 8 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

/// Construct a player URL matching yt-dlp's STS variant rules:
/// - Clients forcing STS suffix `"001"` (`tv`, `tv_downgraded`, `tv_simply`) use an 8-digit `tcl` player.
/// - `tv_samsung` uses the 5-digit `tv-player-ias.js` variant instead of the watch page's 8-digit `tcl` player.
pub(crate) fn variant_url(
    raw: &str,
    force_sts_suffix: Option<&str>,
    prefer_tv_v5: bool,
) -> Option<Url> {
    match force_sts_suffix {
        Some("001") => {
            if raw.contains("_tcl") || raw.contains("-tcl") {
                script(raw)
            } else if let Some(id) = player_id(raw) {
                script(&format!(
                    "/s/player/{id}/player_ias_tcl.vflset/en_US/base.js"
                ))
            } else {
                script(raw)
            }
        }
        _ if prefer_tv_v5 => {
            if raw.contains("tv-player") && !raw.contains("-tcl") && !raw.contains("_tcl") {
                script(raw)
            } else if let Some(id) = player_id(raw) {
                script(&format!(
                    "/s/player/{id}/tv-player-ias.vflset/tv-player-ias.js"
                ))
            } else {
                script(raw)
            }
        }
        _ => script(raw),
    }
}

/// Extract the numeric `signatureTimestamp` (`sts`) literal from player JS.
pub(crate) fn timestamp(source: &str) -> Option<u32> {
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
    fn validates_player_scripts_and_variants() {
        let path = "/s/player/e03ac44d/player_es6_tcl.vflset/en_US/base.js";
        let url = script(path).unwrap();
        assert_eq!(script(url.as_str()), Some(url));
        assert_eq!(player_id(path), Some("e03ac44d"));
        assert_eq!(
            variant_url(path, Some("001"), false).unwrap().as_str(),
            "https://www.youtube.com/s/player/e03ac44d/player_es6_tcl.vflset/en_US/base.js"
        );
        assert_eq!(
            variant_url(
                "/s/player/e03ac44d/player_ias.vflset/en_US/base.js",
                Some("001"),
                false
            )
            .unwrap()
            .as_str(),
            "https://www.youtube.com/s/player/e03ac44d/player_ias_tcl.vflset/en_US/base.js"
        );
        assert_eq!(
            variant_url(path, None, true).unwrap().as_str(),
            "https://www.youtube.com/s/player/e03ac44d/tv-player-ias.vflset/tv-player-ias.js"
        );
        assert!(script("/s/player/e03ac44d/tv-player-ias.vflset/tv-player-ias.js").is_some());
        for other in [
            "https://example.com/s/player/1/base.js",
            "//example.com/s/player/1/base.js",
            "/s/player/a/../base.js",
            "/s/player/a/base.js?x=1",
            "/s/player/a/other.txt",
        ] {
            assert!(script(other).is_none());
        }
        assert_eq!(
            timestamp("x={requests:12345, signatureTimestamp : 20987 };"),
            Some(20987)
        );
        assert_eq!(timestamp(r#"{"sts": 20000001,"x":1}"#), Some(20000001));
    }
}
