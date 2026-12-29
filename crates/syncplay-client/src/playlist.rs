// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared playlist editing and safe source selection. The host chooses when to open a source.

use crate::media::public_name;
use rand::seq::SliceRandom;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use url::Url;

pub(crate) fn checked(files: Vec<String>) -> Option<Vec<String>> {
    if files.len() > 250 {
        return None;
    }
    let names = files
        .iter()
        .map(|name| public_name(name))
        .collect::<Option<Vec<_>>>()?;
    let chars: usize = names.iter().map(|f| f.chars().count()).sum();
    (chars <= 10_000 && serde_json::to_string(&names).ok()?.len() <= 16_000).then_some(names)
}

/// Accept ordinary Syncplay text lists and M3U/M3U8 with UTF-8 BOM and metadata.
pub fn load(path: &Path) -> io::Result<Vec<String>> {
    let source = fs::read_to_string(path)?;
    let m3u = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "m3u8" | "m3u"));
    let files = source
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|s| !(s.is_empty() || m3u && s.starts_with('#')))
        .map(str::to_owned)
        .collect();
    checked(files)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid shared playlist"))
}

pub fn save(path: &Path, files: &[String]) -> io::Result<()> {
    let names = checked(files.to_vec())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid shared playlist"))?;
    fs::write(path, names.join("\n"))
}

/// Only exact hosts and single-label wildcards match. Path suffixes narrow the allowlist.
pub fn trusted_url(raw: &str, trusted_domains: &[String], only_trusted: bool) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    !only_trusted
        || trusted_domains.iter().any(|entry| {
            let (pattern, path) = entry.split_once('/').unwrap_or((entry, ""));
            if !url.path().trim_start_matches('/').starts_with(path) {
                return false;
            }
            let domain = pattern.to_ascii_lowercase();
            if host == domain || host.strip_prefix("www.") == Some(domain.as_str()) {
                return true;
            }
            let mut labels = host.split('.');
            domain.split('.').all(|part| {
                labels
                    .next()
                    .is_some_and(|label| !label.is_empty() && (part == "*" || part == label))
            }) && labels.next().is_none()
        })
}

/// Call from a background worker. A peer can provide a basename, never a path or a symlink.
pub fn find_file(
    filename: &str,
    roots: &[PathBuf],
    limit: Duration,
) -> io::Result<Option<PathBuf>> {
    if filename.is_empty()
        || filename.contains(['/', '\\', ':', '\0'])
        || matches!(filename, "." | "..")
    {
        return Ok(None);
    }
    let start = Instant::now();
    let mut pending = roots.iter().rev().cloned().collect::<Vec<_>>();
    while let Some(dir) = pending.pop() {
        if start.elapsed() >= limit {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let candidate = dir.join(filename);
        if candidate.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Ok(Some(candidate));
        }
        let Ok(entries) = dir.read_dir() else {
            continue;
        };
        for entry in entries.flatten() {
            if start.elapsed() >= limit {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                pending.push(entry.path());
            }
        }
    }
    Ok(None)
}

#[derive(Default)]
pub(crate) struct Queue {
    pub files: Vec<String>,
    pub index: Option<usize>,
    pub previous: Option<Vec<String>>,
    pub had_index: bool,
    pub received_playlist: bool,
    pub last_share: Option<u64>,
    pub restore: bool,
    pub awaiting_echo: bool,
    // Apply automatic removal only after the server echoes the requested advance.
    remove_after: Option<(usize, usize, Vec<String>)>,
}

impl Queue {
    pub fn replace(&mut self, files: Vec<String>) {
        if self.files == files {
            return;
        }
        let current = self.index.unwrap_or(0);
        let index = self
            .files
            .iter()
            .skip(current)
            .find_map(|name| files.iter().position(|f| f == name));
        self.index = if files.is_empty() {
            None
        } else {
            Some(index.unwrap_or_else(|| current.min(files.len() - 1)))
        };
        self.previous = Some(std::mem::replace(&mut self.files, files));
        self.remove_after = None;
    }

    pub fn shuffled(&self, remaining: bool) -> Vec<String> {
        let mut files = self.files.clone();
        let start = if remaining {
            self.index.map_or(0, |i| i + 1)
        } else {
            0
        };
        if let Some(part) = files.get_mut(start..) {
            part.shuffle(&mut rand::rng());
        }
        files
    }

    pub fn advance(&mut self, repeat_one: bool, repeat_all: bool, remove: bool) -> Option<usize> {
        let current = self.index?;
        if repeat_one {
            return Some(current);
        }
        let next = if current + 1 < self.files.len() {
            current + 1
        } else if repeat_all {
            0
        } else {
            return None;
        };
        if remove && next != current {
            self.remove_after = Some((current, next, self.files.clone()));
        }
        Some(next)
    }

    pub fn confirm(&mut self, index: Option<usize>, mine: bool) -> Option<Vec<String>> {
        self.index = index.filter(|&i| i < self.files.len());
        self.had_index = true;
        let (old, expected, mut original) = self.remove_after.take()?;
        if !mine || self.index != Some(expected) || original != self.files {
            return None;
        }
        original.remove(old);
        Some(original)
    }
}
