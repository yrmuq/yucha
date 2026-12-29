// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Download only the selected caption and rebuild plain cues in a private local file.

use super::{Error, Resolver, client};
use reqwest::{Client, StatusCode};
use std::{fmt::Write as _, io::Write as _, time::Duration};
use syncplay_client::Proxy;
use tempfile::NamedTempFile;
use tokio::sync::oneshot;
use url::Url;

const LIMIT: usize = 4 * 1024 * 1024;
const MAX_CUES: usize = 40_000;
const MAX_TEXT: usize = 32 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Format {
    Json3,
    Vtt,
    Srt,
    Ass,
}

#[derive(Clone)]
pub struct Caption {
    pub key: String,
    pub label: String,
    pub automatic: bool,
    url: Url,
    format: Format,
    pub(super) headers: reqwest::header::HeaderMap,
}

impl Caption {
    pub(crate) fn kind(&self, original: Option<&str>) -> Option<crate::tracks::Kind> {
        use crate::tracks::{self, Kind};
        if self.url.query_pairs().any(|(key, _)| key == "tlang") {
            return Some(Kind::Translated);
        }
        if self.automatic {
            return Some(Kind::Automatic);
        }
        tracks::kind(&self.label, true).or_else(|| {
            original.map(|audio| {
                if tracks::base(&self.key) == tracks::base(audio) {
                    Kind::Original
                } else {
                    Kind::Translated
                }
            })
        })
    }

    pub(super) fn new(key: &str, name: &str, automatic: bool, url: &str) -> Option<Self> {
        let key = key.strip_suffix("-orig").unwrap_or(key);
        if key.is_empty()
            || key.len() > 35
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || url.len() > 32768
            || url.bytes().any(|b| b.is_ascii_control() || b == b'\\')
        {
            return None;
        }
        let mut url = Url::parse(url).ok()?;
        if url.scheme() != "https"
            || !matches!(url.host_str()?, "youtube.com" | "www.youtube.com")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || url.fragment().is_some()
            || url.path() != "/api/timedtext"
        {
            return None;
        }
        let mut format = None;
        let mut signed_format = false;
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "tlang" if !automatic || !(key == v || key.starts_with(&format!("{v}-"))) => {
                    return None;
                }
                "fmt" if format.is_some() => return None,
                "fmt" => {
                    format = Some(match v.as_ref() {
                        "ass" | "ssa" => Format::Ass,
                        "srt" => Format::Srt,
                        "vtt" => Format::Vtt,
                        "json3" => Format::Json3,
                        _ => return None,
                    })
                }
                "sparams" | "lsparams" => signed_format |= v.split(',').any(|p| p == "fmt"),
                _ => (),
            }
        }
        // Never replace a supplied format or a parameter named in the signed fields.
        if format.is_none() {
            if signed_format {
                return None;
            }
            url.query_pairs_mut().append_pair("fmt", "vtt");
        }
        Some(Self {
            key: key.to_owned(),
            label: if name.is_empty() { key } else { name }.to_owned(),
            automatic,
            url,
            format: format.unwrap_or(Format::Vtt),
            headers: Default::default(),
        })
    }

    pub(super) fn preferred_to(&self, old: &Self) -> bool {
        (!self.automatic, self.format) > (!old.automatic, old.format)
    }

    async fn fetch(&self, http: &Client) -> Result<Vec<u8>, Error> {
        let mut response = http
            .get(self.url.clone())
            .headers(self.headers.clone())
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|_| Error::Network)?;
        match response.status() {
            StatusCode::OK => (),
            StatusCode::TOO_MANY_REQUESTS => return Err(Error::TryLater),
            s if s.is_server_error() || s == StatusCode::REQUEST_TIMEOUT => {
                return Err(Error::Network);
            }
            _ => return Err(Error::Unavailable),
        }
        if response.content_length().is_some_and(|n| n > LIMIT as u64) {
            return Err(Error::Unavailable);
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
            if chunk.len() > LIMIT - data.len() {
                return Err(Error::Unavailable);
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }

    async fn download(self, proxy: Option<Url>) -> Result<CaptionFile, Error> {
        let http = client(proxy.as_ref())?
            .build()
            .map_err(|_| Error::Unavailable)?;
        for delay in [0, 350, 700] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let data = match self.fetch(&http).await {
                Err(Error::Network) => continue,
                other => other?,
            };
            let format = self.format;
            let file = tokio::task::spawn_blocking(move || subtitle(&data, format))
                .await
                .map_err(|_| Error::Unavailable)??;
            return Ok(CaptionFile {
                key: self.key,
                file,
            });
        }
        Err(Error::Network)
    }
}

fn timestamp(value: &str, format: Format) -> Option<u64> {
    let (clock, sub) = value
        .trim()
        .split_once(if format == Format::Srt { ',' } else { '.' })?;
    let mut parts = clock.rsplit(':');
    let seconds = parts.next()?;
    let minutes = parts.next()?;
    let hours = match parts.next() {
        Some(h) => h,
        None if format == Format::Vtt => "0",
        _ => return None,
    };
    if parts.next().is_some()
        || hours.len() > 3
        || minutes.len() != 2
        || seconds.len() != 2
        || sub.len() != if format == Format::Ass { 2 } else { 3 }
        || ![hours, minutes, seconds, sub]
            .iter()
            .all(|v| v.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let h = hours.parse::<u64>().ok()?;
    let m = minutes.parse::<u64>().ok()?;
    let s = seconds.parse::<u64>().ok()?;
    let fraction = sub.parse::<u64>().ok()? * if format == Format::Ass { 10 } else { 1 };
    (m < 60 && s < 60).then_some((h * 3600 + m * 60 + s) * 1000 + fraction)
}

fn time(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

// Drop overrides, positioning and markup. Only plain text survives conversion.
fn plain(text: &str, format: Format) -> String {
    let mut line = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                chars.by_ref().find(|&c| c == '}');
            }
            '<' if format == Format::Vtt || format == Format::Srt => {
                chars.by_ref().find(|&c| c == '>');
            }
            '\\' if format == Format::Ass => match chars.next() {
                Some('N' | 'n') => line.push('\n'),
                Some('h') => line.push(' '),
                _ => (),
            },
            '\n' => line.push('\n'),
            '\t' => line.push(' '),
            _ if !ch.is_control() => line.push(ch),
            _ => (),
        }
    }
    line
}

struct Cues {
    output: String,
    count: usize,
}

impl Cues {
    fn push(&mut self, start: u64, end: u64, content: &str, format: Format) -> Option<()> {
        if end >= 3_600_000_000 || self.count >= MAX_CUES || content.len() > MAX_TEXT {
            return None;
        }
        if start >= end {
            return Some(());
        }
        let text = plain(content, format);
        let mut lines = text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .peekable();
        if lines.peek().is_none() {
            return Some(());
        }
        writeln!(self.output, "{} --> {}", time(start), time(end)).ok()?;
        for line in lines {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("#ext")
                || lower.contains("://")
                || lower.starts_with('/')
                || lower.starts_with("[playlist]")
            {
                return None;
            }
            let line = if matches!(format, Format::Srt | Format::Vtt) {
                line.replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&")
            } else {
                line.to_owned()
            };
            let escaped = line
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            writeln!(self.output, "{escaped}").ok()?;
            if self.output.len() >= LIMIT {
                return None;
            }
        }
        self.output.push('\n');
        self.count += 1;
        Some(())
    }

    fn blocks(&mut self, text: &str, format: Format) -> Option<()> {
        let mut blocks = text.split("\n\n").map(str::trim).filter(|s| !s.is_empty());
        if format == Format::Vtt {
            let header = blocks.next()?;
            if header.split_ascii_whitespace().next() != Some("WEBVTT") || header.contains("-->") {
                return None;
            }
        }
        for block in blocks {
            let (first, remainder) = block.split_once('\n').unwrap_or((block, ""));
            if format == Format::Vtt
                && matches!(
                    first.split_ascii_whitespace().next(),
                    Some("NOTE" | "STYLE" | "REGION")
                )
            {
                continue;
            }
            let (timing, body) = if first.contains("-->") {
                (first, remainder)
            } else {
                remainder.split_once('\n')?
            };
            let (start, end) = timing.split_once("-->")?;
            self.push(
                timestamp(start, format)?,
                timestamp(end.split_ascii_whitespace().next()?, format)?,
                body,
                format,
            )?;
        }
        Some(())
    }

    fn ass(&mut self, text: &str) -> Option<()> {
        let mut events = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                if line.eq_ignore_ascii_case("[Fonts]") || line.eq_ignore_ascii_case("[Graphics]") {
                    return None;
                }
                events = line.eq_ignore_ascii_case("[Events]");
            }
            if events && let Some(data) = line.strip_prefix("Dialogue:") {
                let mut fields = data.splitn(10, ',');
                let start = timestamp(fields.nth(1)?, Format::Ass)?;
                let end = timestamp(fields.next()?, Format::Ass)?;
                self.push(start, end, fields.nth(6)?, Format::Ass)?;
            }
        }
        Some(())
    }

    fn json3(&mut self, text: &str) -> Option<()> {
        let data: serde_json::Value = serde_json::from_str(text).ok()?;
        let events = data["events"].as_array()?;
        if events.len() > MAX_CUES {
            return None;
        }
        for event in events {
            let Some(segs) = event["segs"].as_array() else {
                continue;
            };
            let mut text = String::new();
            for segment in segs {
                if let Some(word) = segment["utf8"].as_str() {
                    text.push_str(word);
                    if text.len() > MAX_TEXT {
                        return None;
                    }
                }
            }
            if text.trim().is_empty() {
                continue;
            }
            let start = event["tStartMs"].as_u64()?;
            let Some(duration) = event["dDurationMs"].as_u64() else {
                continue;
            };
            let end = start.checked_add(duration)?;
            self.push(start, end, &text, Format::Json3)?;
        }
        Some(())
    }
}

fn subtitle(data: &[u8], format: Format) -> Result<NamedTempFile, Error> {
    if data.len() > LIMIT || data.contains(&0) {
        return Err(Error::Unavailable);
    }
    let text = std::str::from_utf8(data)
        .map_err(|_| Error::Unavailable)?
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut cues = Cues {
        output: String::from("WEBVTT\n\n"),
        count: 0,
    };
    match format {
        Format::Srt | Format::Vtt => cues.blocks(&text, format),
        Format::Ass => cues.ass(&text),
        Format::Json3 => cues.json3(&text),
    }
    .ok_or(Error::Unavailable)?;
    if cues.count == 0 {
        return Err(Error::Unavailable);
    }
    let mut file = tempfile::Builder::new()
        .suffix(".vtt")
        .tempfile()
        .map_err(|_| Error::Unavailable)?;
    file.write_all(cues.output.as_bytes())
        .map_err(|_| Error::Unavailable)?;
    Ok(file)
}

pub struct CaptionFile {
    pub key: String,
    pub file: NamedTempFile,
}

pub type CaptionJob = oneshot::Receiver<Result<CaptionFile, Error>>;

impl Resolver {
    pub fn caption(&mut self, caption: Caption, proxy: Option<Proxy>) -> Result<CaptionJob, Error> {
        let proxy = proxy.map(super::route).transpose()?;
        let (mut sender, receiver) = oneshot::channel();
        let ctx = self.ctx.clone();
        self.runtime()?.spawn(async move {
            tokio::select! {
                _ = sender.closed() => (),
                result = caption.download(proxy) => {
                    let _ = sender.send(result);
                    ctx.request_repaint();
                }
            }
        });
        Ok(receiver)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: &str = "https://www.youtube.com/api/timedtext";
    const CUE: &str = "WEBVTT\n\n00:00:01.230 --> 00:00:02.500\nПривет, мир\n\n";

    fn read(data: &str, format: Format) -> String {
        let file = subtitle(data.as_bytes(), format).unwrap();
        let path = file.path().to_owned();
        assert_eq!(path.extension().unwrap(), "vtt");
        let text = std::fs::read_to_string(&path).unwrap();
        drop(file);
        assert!(!path.exists());
        text
    }

    #[test]
    fn distinguish_translations_from_auto_captions_and_unknown_authored_tracks() {
        use crate::tracks::Kind;
        let sub = |query: &str, auto| {
            Caption::new("ru", "Русский", auto, &format!("{BASE}?{query}")).unwrap()
        };
        assert_eq!(
            sub("lang=en&tlang=ru", true).kind(None),
            Some(Kind::Translated)
        );
        assert_eq!(
            sub("lang=ru&kind=asr", true).kind(None),
            Some(Kind::Automatic)
        );
        let authored = sub("lang=ru", false);
        assert_eq!(authored.kind(Some("ru-RU")), Some(Kind::Original));
        assert_eq!(authored.kind(Some("en")), Some(Kind::Translated));
        assert_eq!(authored.kind(None), None);
    }

    #[test]
    fn only_youtube_timed_text_can_supply_subtitles() {
        let caption = |url| Caption::new("ru", "Русский", false, url);
        let native = caption("https://www.youtube.com/api/timedtext?lang=ru&demo=a%2Bb").unwrap();
        assert_eq!(native.url.query(), Some("lang=ru&demo=a%2Bb&fmt=vtt"));
        for url in [
            "https://youtube.com.example.org/api/timedtext",
            "https://user@youtube.com/api/timedtext",
            "https://youtube.com:8080/api/timedtext",
            "https://www.youtube.com/redirect",
            "http://www.youtube.com/api/timedtext",
            "file:///tmp/test.vtt",
            "https://www.youtube.com/api/timedtext?fmt=m3u8",
            "https://www.youtube.com/api/timedtext?fmt=ass&fmt=srt",
            "https://www.youtube.com/api/timedtext?sparams=lang%2Cfmt",
            "https://www.youtube.com/api/timedtext?tlang=ru",
            "https://www.youtube.com/api/timedtext#example",
        ] {
            assert!(caption(url).is_none());
        }
    }

    #[test]
    fn prefer_authored_tracks_then_ass_srt_and_native_format() {
        let caption = |fmt, auto| {
            let url = format!("{BASE}?lang=ru&fmt={fmt}&sparams=lang%2Cfmt");
            let c = Caption::new("ru-orig", "", auto, &url).unwrap();
            assert_eq!(c.url.as_str(), url);
            assert_eq!(c.key, "ru");
            c
        };
        let ass = caption("ass", false);
        let srt = caption("srt", false);
        let vtt = caption("vtt", false);
        assert!(ass.preferred_to(&srt));
        assert!(srt.preferred_to(&vtt));
        assert!(vtt.preferred_to(&caption("ass", true)));
        assert!(caption("vtt", true).preferred_to(&caption("json3", true)));
    }

    #[test]
    fn normalize_explicit_and_automatic_cues_to_a_local_file() {
        assert_eq!(
            read(
                "\u{feff}WEBVTT\r\nKind: captions\r\n\r\nNOTE skip\r\n\r\ncue\r\n00:01.230 --> 00:02.500 align:start\r\n<c>Привет,<00:01.540> мир</c>",
                Format::Vtt
            ),
            CUE
        );
        assert_eq!(
            read(
                "1\n00:00:01,230 --> 00:00:02,500\n<i>Привет, мир</i>",
                Format::Srt
            ),
            CUE
        );
        assert_eq!(
            read(
                "[Script Info]\n[Events]\nDialogue: 0,0:00:01.23,0:00:02.50,Default,,0,0,0,,{\\pos(3,4)}Привет, мир",
                Format::Ass
            ),
            CUE
        );
        assert_eq!(
            read(
                r#"{"events":[{"id":2},{"tStartMs":1230,"dDurationMs":1270,"segs":[{"utf8":"Привет,"},{"utf8":" мир"}]}]}"#,
                Format::Json3
            ),
            CUE
        );
        assert_eq!(read(CUE, Format::Vtt), CUE);
    }

    #[test]
    fn reject_empty_over_limit_or_non_caption_inputs_and_drop_executable_sections() {
        let fallback = "WEBVTT\n\n00:01.230 --> 00:02.500\n";
        for text in [
            "<html>not available</html>",
            "WEBVTT\n",
            "WEBVTT\n\n00:00 --> later\nText\n",
            "#EXTM3U\nfile:///tmp/demo",
            "WEBVTT\n\n00:01.230 --> 00:02.500\nfile:///tmp/demo",
            "WEBVTT\n\n00:01.230 --> 00:02.500\n#EXTINF:42",
            "WEBVTT\n\n00:02.500 --> 00:01.230\nBad",
        ] {
            assert!(subtitle(text.as_bytes(), Format::Vtt).is_err());
        }
        let huge = format!("{fallback}{}", "a".repeat(MAX_TEXT + 1));
        assert!(subtitle(huge.as_bytes(), Format::Vtt).is_err());
        assert!(subtitle(&vec![b'a'; LIMIT + 1], Format::Vtt).is_err());
        let attached = "[Events]\nDialogue: 0,0:00:01.23,0:00:02.50,Default,,0,0,0,,Valid\n[Fonts]\nfontname: x";
        assert!(subtitle(attached.as_bytes(), Format::Ass).is_err());
        assert!(subtitle(br#"{"events":[{"tStartMs":18446744073709551615,"dDurationMs":1,"segs":[{"utf8":"text"}]}]}"#,Format::Json3).is_err());
        let text = read(
            "WEBVTT\n\nSTYLE\n::cue{color: red}\n\n00:01.230 --> 00:02.500\nПривет, мир",
            Format::Vtt,
        );
        assert_eq!(text, CUE);
    }
}
