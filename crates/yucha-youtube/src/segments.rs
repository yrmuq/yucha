// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Unencrypted, finite media supplied by the verified player response.

use std::sync::Arc;
use url::Url;

#[derive(Clone)]
pub struct Resource {
    pub url: Url,
    /// Inclusive byte offsets in a shared file, when specified.
    pub range: Option<(u64, u64)>,
}

#[derive(Clone)]
pub struct Segment {
    pub duration_ms: u64,
    pub file: Resource,
    pub discontinuity: bool,
}

#[derive(Clone)]
pub struct Timeline {
    pub init: Option<Resource>,
    pub segments: Vec<Segment>,
}

#[derive(Clone)]
pub struct Variant {
    pub height: u16,
    pub fps: u16,
    pub bitrate: u64,
    pub video: Timeline,
    pub audio: Vec<Rendition>,
}

#[derive(Clone)]
pub struct Rendition {
    pub language: String,
    pub name: String,
    pub default: bool,
    pub audio: Arc<Timeline>,
}

fn valid_origin(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= 32768
        && url.host_str().is_some_and(|host| {
            host.len() <= 253
                && host.ends_with(".googlevideo.com")
                && host.split('.').all(|label| {
                    (1..=63).contains(&label.len())
                        && label
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                })
        })
}

fn resolve(base: &Url, raw: &str) -> Option<Url> {
    if raw.len() > 32768
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
    {
        return None;
    }
    let url = base.join(raw).ok()?;
    valid_origin(&url).then_some(url)
}

pub fn is_media_url(url: &Url) -> bool {
    valid_origin(url)
        && (url.path() == "/videoplayback" || url.path().starts_with("/videoplayback/"))
}

pub(crate) fn media_url(base: &Url, raw: &str) -> Option<Url> {
    resolve(base, raw).filter(is_media_url)
}

pub(crate) fn playlist_url(base: &Url, raw: &str) -> Option<Url> {
    if raw.is_empty() {
        return None;
    }
    let url = resolve(base, raw)?;
    is_hls_url(&url).then_some(url)
}

pub fn is_hls_url(url: &Url) -> bool {
    valid_origin(url)
        && matches!(
            url.path()
                .strip_prefix("/api/manifest/")
                .and_then(|path| path.split('/').next()),
            Some("hls_playlist" | "hls_variant" | "hls")
        )
}

pub(crate) fn manifest_url(raw: &str, dash: bool) -> Option<Url> {
    let url = crate::tracks::https(raw)?;
    if dash {
        (valid_origin(&url)
            && (url.path() == "/api/manifest/dash"
                || url.path().starts_with("/api/manifest/dash/")))
        .then_some(url)
    } else {
        playlist_url(&url, raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_listed_media_paths_can_leave_the_player() {
        let base = Url::parse("https://cdn.googlevideo.com/videoplayback/id/source").unwrap();
        assert_eq!(
            media_url(&base, "part/1").unwrap().path(),
            "/videoplayback/id/part/1"
        );
        assert_eq!(media_url(&base, "").unwrap(), base);
        for bad in [
            "file:///etc/hosts",
            "//127.0.0.1/videoplayback",
            "//cdn.googlevideo.com.fake/videoplayback",
            "https://x@cdn.googlevideo.com/videoplayback",
            "https://cdn.googlevideo.com:450/videoplayback",
            "/other/file",
            "/videoplayback-other",
            "/videoplayback#spoof",
            "foo\nbar",
            "http://cdn.googlevideo.com/videoplayback",
        ] {
            assert!(media_url(&base, bad).is_none());
        }
        assert!(playlist_url(&base, "/api/manifest/hls_playlist/id/test").is_some());
        assert!(playlist_url(&base, "/api/manifest/hls_variant/id/test").is_some());
        assert!(playlist_url(&base, "/api/manifest/hls_playlist_fake").is_none());
    }
}
