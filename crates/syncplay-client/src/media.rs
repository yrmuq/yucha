// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::Options;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

const HIDDEN: &str = "**Hidden filename**";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Privacy {
    #[default]
    Raw,
    Hashed,
    Hidden,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Youtube {
    pub title: String,
    pub height: u16,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Media {
    pub name: String,
    pub size: u64,
    pub duration: f64,
    pub youtube: Option<Youtube>,
    /// Remote peers may send a twelve-character digest instead of a byte count.
    pub size_hash: Option<String>,
}

fn abbreviated_hash(input: &str) -> String {
    Sha256::digest(input.as_bytes())[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn stripped(name: &str) -> String {
    let decoded = percent_decode_str(name).decode_utf8_lossy();
    let part = if name.contains("://") {
        decoded.rsplit('/').next().unwrap_or_default()
    } else {
        &decoded
    };
    part.chars()
        .filter(|c| !"-~_.[](): ".contains(*c))
        .collect()
}

fn title(text: &str) -> String {
    text.chars()
        .take(400)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) use yucha_media::video_url;

/// Never expose full filesystem paths or local stream proxy endpoints to room participants.
pub(crate) fn public_name(name: &str) -> Option<String> {
    if name.is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    if let Some(video) = video_url(name) {
        return Some(video);
    }
    if !name.contains("://") {
        let leaf = name.rsplit(['/', '\\']).next()?;
        return (!matches!(leaf, "" | "." | "..")).then(|| leaf.to_owned());
    }
    let url = Url::parse(name).ok()?;
    let domain = url.host_str()?.trim_end_matches('.');
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || matches!(
            domain,
            "localhost"
                | "[::1]"
                | "googlevideo.com"
                | "youtu.be"
                | "youtube.com"
                | "www.youtube.com"
                | "music.youtube.com"
                | "m.youtube.com"
        )
        || domain.starts_with("127.")
        || domain.ends_with(".googlevideo.com")
    {
        return None;
    }
    Some(name.to_owned())
}

impl Media {
    pub fn new(name: impl Into<String>, size: u64, duration: f64) -> Self {
        Self {
            name: name.into(),
            size,
            duration,
            ..Self::default()
        }
    }

    pub(crate) fn wire(&self, options: &Options) -> Option<Value> {
        let mut name = public_name(&self.name)?;
        let youtube = video_url(&name).is_some();
        match options.filename_privacy {
            Privacy::Hashed => name = abbreviated_hash(&stripped(&name)),
            Privacy::Hidden => name = HIDDEN.to_owned(),
            Privacy::Raw => (),
        }
        let size = match options.filesize_privacy {
            Privacy::Raw => json!(self.size),
            Privacy::Hidden => json!(0),
            Privacy::Hashed => json!(abbreviated_hash(&self.size.to_string())),
        };
        let duration = if self.duration.is_finite() {
            self.duration.max(0.0)
        } else {
            0.0
        };
        let mut file = json!({"name":name, "size":size, "duration":duration});
        if youtube
            && options.filename_privacy == Privacy::Raw
            && let Some(info) = &self.youtube
        {
            file["yucha_youtube"] = json!({
                "title":title(&info.title), "height":if info.height <= 16384 { info.height } else { 0 }
            });
        }
        Some(file)
    }

    pub(crate) fn from_wire(file: &Value) -> Option<Self> {
        let name = file["name"].as_str().filter(|s| !s.is_empty())?;
        let url = video_url(name);
        let info = &file["yucha_youtube"];
        let youtube = url.as_ref().map(|_| Youtube {
            title: title(info["title"].as_str().unwrap_or_default()),
            height: info["height"]
                .as_u64()
                .filter(|x| *x <= 16384)
                .unwrap_or_default() as u16,
        });
        Some(Self {
            name: url.unwrap_or_else(|| name.to_owned()),
            size: file["size"].as_u64().unwrap_or_default(),
            size_hash: file["size"]
                .as_str()
                .filter(|s| s.len() == 12 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                .map(str::to_owned),
            duration: file["duration"].as_f64().unwrap_or_default().max(0.0),
            youtube,
        })
    }

    pub fn same_filename(&self, other: &Self) -> bool {
        if self.name == HIDDEN || other.name == HIDDEN {
            return true;
        }
        let a = stripped(&self.name);
        let b = stripped(&other.name);
        a.eq_ignore_ascii_case(&b) || a == abbreviated_hash(&b) || b == abbreviated_hash(&a)
    }

    /// yucha compares local media by size and duration, independent of the displayed filename.
    pub fn same_media(&self, other: &Self) -> bool {
        match (video_url(&self.name), video_url(&other.name)) {
            (Some(a), Some(b)) => return a == b,
            (None, None) => (),
            _ => return false,
        }
        let same_size = match (&self.size_hash, &other.size_hash) {
            (Some(a), Some(b)) => a == b,
            (Some(a), None) => a == &abbreviated_hash(&other.size.to_string()),
            (None, Some(b)) => b == &abbreviated_hash(&self.size.to_string()),
            (None, None) => self.size == other.size || self.size == 0 || other.size == 0,
        };
        same_size && (self.duration * 1000.0).round() == (other.duration * 1000.0).round()
    }
}
