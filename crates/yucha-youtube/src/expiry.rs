// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read the lifetimes supplied with the media, leaving every URL intact.
use crate::segments::Timeline;
use serde_json::Value;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

pub(super) fn lifetime(data: &Value) -> Option<u64> {
    let v = data.get("expiresInSeconds")?;
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

fn expires(url: &Url) -> Option<u64> {
    let query = url
        .query_pairs()
        .filter_map(|(k, v)| (k == "expire").then(|| v.parse::<u64>().ok()).flatten());
    let mut path = url.path().split('/').peekable();
    let mut earliest = query.min();
    while let Some(part) = path.next() {
        if part == "expire"
            && let Some(n) = path.peek().and_then(|v| v.parse::<u64>().ok())
        {
            earliest = Some(earliest.map_or(n, |t| t.min(n)));
        }
    }
    earliest
}

pub(super) struct Clock {
    epoch: u64,
    start: Instant,
}

impl Clock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            epoch: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        }
    }

    pub fn fresh(&self, url: &Url) -> bool {
        expires(url).is_none_or(|t| t > self.epoch)
    }

    pub fn timeline_expiry(&self, timeline: &Timeline) -> Option<u64> {
        timeline
            .init
            .iter()
            .chain(timeline.segments.iter().map(|s| &s.file))
            .filter_map(|resource| expires(&resource.url))
            .min()
            .map(|ts| ts.saturating_sub(self.epoch))
    }

    pub fn reuse_until<'a>(
        &self,
        seconds: Option<u64>,
        urls: impl Iterator<Item = &'a Url>,
    ) -> Option<Instant> {
        let absolute = urls
            .filter_map(expires)
            .min()
            .map(|ts| ts.saturating_sub(self.epoch));
        let remaining = absolute.into_iter().chain(seconds).min()?;
        // Reserve time for starting playback. A short-lived result still works for immediate use.
        self.start
            .checked_add(Duration::from_secs(remaining.saturating_sub(15)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uses_the_earliest_deadline_without_rewriting_urls() {
        let clock = Clock {
            epoch: 100,
            start: Instant::now(),
        };
        let raw =
            "https://cdn.googlevideo.com/videoplayback/expire/201/itag/140?expire=220&name=a%2Bb";
        let url = Url::parse(raw).unwrap();
        assert_eq!(
            clock.reuse_until(None, [&url].into_iter()),
            Some(clock.start + Duration::from_secs(86))
        );
        assert_eq!(
            clock.reuse_until(Some(50), [&url].into_iter()),
            Some(clock.start + Duration::from_secs(35))
        );
        assert_eq!(url.as_str(), raw);
        assert!(clock.fresh(&url));
        let url = Url::parse("https://cdn.googlevideo.com/api/manifest/dash/expire/100").unwrap();
        assert!(!clock.fresh(&url));
        assert_eq!(clock.reuse_until(Some(u64::MAX), std::iter::empty()), None);
    }
}
