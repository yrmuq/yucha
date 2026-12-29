// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::player::Action;
use std::collections::HashSet;
use std::path::Path;
use url::Url;

pub use yucha_media::{video_input, video_url};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub name: String,
    /// Links received from the room stay anonymous until the viewer chooses them.
    pub guest_only: bool,
}

impl Entry {
    fn new(path: &str) -> Option<Self> {
        if let Some(url) = video_url(path) {
            return Some(Self {
                name: url.clone(),
                path: url,
                guest_only: false,
            });
        }
        let path = if path.starts_with("file://") {
            Url::parse(path)
                .ok()?
                .to_file_path()
                .ok()?
                .into_os_string()
                .into_string()
                .ok()?
        } else if path.contains("://") {
            return None;
        } else {
            path.to_owned()
        };
        if path.contains('\0') {
            return None;
        }
        let name = Path::new(&path).file_name()?.to_str()?.to_owned();
        Some(Self {
            path,
            name,
            guest_only: false,
        })
    }
}

/// A numeric run compares by significant digit count, then lexically. No integer overflow.
fn natural_key(name: &str) -> Vec<(bool, usize, String)> {
    let mut parts = Vec::new();
    let lower = name.to_lowercase();
    let mut rest = lower.as_str();
    while !rest.is_empty() {
        let digit = rest.as_bytes()[0].is_ascii_digit();
        let end = rest
            .find(|c: char| c.is_ascii_digit() != digit)
            .unwrap_or(rest.len());
        let (part, tail) = rest.split_at(end);
        if digit {
            let digits = part.trim_start_matches('0');
            parts.push((false, digits.len(), digits.to_owned()));
        } else {
            parts.push((true, 0, part.to_owned()));
        }
        rest = tail;
    }
    parts
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Repeat {
    #[default]
    Off,
    One,
    All,
}

#[derive(Default)]
pub struct Playlist {
    entries: Vec<Entry>,
    current: Option<usize>,
    repeat: Repeat,
    pending_pause: Option<bool>,
    eof_seen: bool,
}

impl Playlist {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.current?)
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    pub fn cycle_repeat(&mut self) -> Repeat {
        self.repeat = match self.repeat {
            Repeat::Off => Repeat::One,
            Repeat::One => Repeat::All,
            Repeat::All => Repeat::Off,
        };
        self.repeat
    }

    /// Sort only the new batch. Appending must preserve the playing item and pause state.
    pub fn add(&mut self, paths: impl IntoIterator<Item = impl AsRef<str>>) -> Option<Action> {
        let mut known: HashSet<_> = self.entries.iter().map(|item| item.path.clone()).collect();
        let mut batch: Vec<_> = paths
            .into_iter()
            .filter_map(|path| Entry::new(path.as_ref()))
            .filter(|item| known.insert(item.path.clone()))
            .collect();
        batch.sort_by_cached_key(|item| natural_key(&item.name));
        let fresh = self.entries.is_empty() && !batch.is_empty();
        self.entries.extend(batch);
        fresh.then(|| self.load(0, true, false))
    }

    /// Do not allow a peer to select an arbitrary local file or network address.
    pub fn add_shared(&mut self, link: &str) -> Option<Action> {
        let index = self.entries.len();
        let action = self.add([video_url(link)?]);
        if let Some(entry) = self.entries.get_mut(index) {
            entry.guest_only = true;
        }
        action
    }

    pub fn share_url(&self, connected: bool, running: bool) -> Option<String> {
        if !connected || !running {
            return None;
        }
        video_url(&self.current()?.path)
    }

    pub fn rename_video(&mut self, link: &str, title: &str) {
        let Some(url) = video_url(link) else { return };
        let title = title
            .chars()
            .take(400)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !title.is_empty()
            && let Some(entry) = self.entries.iter_mut().find(|item| item.path == url)
        {
            entry.name = title;
        }
    }

    fn load(&mut self, index: usize, paused: bool, advance: bool) -> Action {
        self.current = Some(index);
        self.pending_pause = Some(paused);
        self.eof_seen = true;
        Action::Load {
            path: self.entries[index].path.clone(),
            paused,
            advance,
        }
    }

    pub fn select(&mut self, index: usize) -> Option<Action> {
        self.entries.get_mut(index)?.guest_only = false;
        Some(self.load(index, false, false))
    }

    pub fn allow_current_session(&mut self) {
        if let Some(index) = self.current {
            self.entries[index].guest_only = false;
        }
    }

    pub fn remove(&mut self, index: usize) -> Option<Action> {
        self.entries.get(index)?;
        self.entries.remove(index);
        let current = self.current?;
        if index != current {
            self.current = Some(current - usize::from(index < current));
            return None;
        }
        if self.entries.is_empty() {
            self.current = None;
            self.pending_pause = None;
            return Some(Action::Stop);
        }
        Some(self.load(index.min(self.entries.len() - 1), false, false))
    }

    /// Destination is the insertion slot before removal, including the slot past the end.
    pub fn move_before(&mut self, source: usize, dest: usize) {
        let len = self.entries.len();
        if source >= len {
            return;
        }
        let dest = dest.min(len) - usize::from(dest > source);
        let entry = self.entries.remove(source);
        self.entries.insert(dest, entry);
        self.current = self.current.map(|i| {
            if i == source {
                dest
            } else if source < i && i <= dest {
                i - 1
            } else if dest <= i && i < source {
                i + 1
            } else {
                i
            }
        });
    }

    fn restart(&mut self) -> Action {
        self.eof_seen = true;
        self.pending_pause = None;
        Action::Restart
    }

    fn next_index(&self) -> Option<usize> {
        let current = self.current?;
        match self.repeat {
            Repeat::One => Some(current),
            Repeat::All => Some((current + 1) % self.entries.len()),
            Repeat::Off => (current + 1 < self.entries.len()).then_some(current + 1),
        }
    }

    pub fn upcoming(&self) -> Option<&Entry> {
        let next = self.next_index()?;
        (next != self.current?).then(|| &self.entries[next])
    }

    fn advance(&mut self, autoplay: bool) -> Option<Action> {
        let current = self.current?;
        let next = self.next_index()?;
        if next == current {
            return Some(self.restart());
        }
        let start = autoplay || self.repeat == Repeat::All;
        Some(self.load(next, !start, start))
    }

    pub fn load_failed(&mut self) {
        self.pending_pause = None;
    }

    /// Apply a pending pause only once, after mpv reports the selected file as loaded.
    pub fn observe(
        &mut self,
        path: &str,
        duration: f64,
        eof: bool,
        autoplay: bool,
    ) -> Option<Action> {
        if !same_path(path, &self.current()?.path) || !duration.is_finite() || duration <= 0.0 {
            return None;
        }
        if eof {
            if self.eof_seen {
                return None;
            }
            self.eof_seen = true;
            return self.advance(autoplay);
        }
        self.eof_seen = false;
        self.pending_pause.take().map(Action::SetPaused)
    }

    pub fn toggle_pause(&mut self, loaded: &str, eof: bool) -> Action {
        if let Some(index) = self.current
            && !same_path(loaded, &self.entries[index].path)
        {
            return self.load(index, false, false);
        }
        self.pending_pause = None;
        if eof && self.entries.len() == 1 {
            self.restart()
        } else {
            Action::TogglePause
        }
    }
}

fn same_path(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    if let Some(url) = video_url(right) {
        return video_url(left) == Some(url);
    }
    if left.contains("://") {
        return false;
    }
    let (left, right) = (Path::new(left), Path::new(right));
    left == right
        || ((left.components().count() == 1 || right.components().count() == 1)
            && left.file_name().is_some()
            && left.file_name() == right.file_name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_links_stay_anonymous_until_a_local_retry_or_selection() {
        let link = "https://youtu.be/abcdefghijk";
        let mut queue = Playlist::default();
        assert!(matches!(
            queue.add_shared(link),
            Some(Action::Load { paused: true, .. })
        ));
        queue.load_failed();
        assert!(queue.current().unwrap().guest_only);
        queue.allow_current_session();
        assert!(!queue.current().unwrap().guest_only);
        assert!(queue.add_shared(link).is_none());
        assert!(!queue.current().unwrap().guest_only);

        let mut queue = Playlist::default();
        queue.add(["movie.mkv"]);
        assert!(queue.add_shared(link).is_none());
        assert!(!queue.current().unwrap().guest_only);
        assert!(queue.upcoming().unwrap().guest_only);
        queue.observe("movie.mkv", 60., false, true);
        assert!(matches!(
            queue.observe("movie.mkv", 60., true, true),
            Some(Action::Load { advance: true, .. })
        ));
        assert!(queue.current().unwrap().guest_only);
        queue.select(1);
        assert!(!queue.current().unwrap().guest_only);
    }
}
