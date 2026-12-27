// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Commands for the UI, the room client and the single embedded player.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// An automatic advance must also update the room client's rewind guard.
    Load {
        path: String,
        paused: bool,
        advance: bool,
    },
    /// Seek to the start and unpause without reopening the file.
    Restart,
    /// Stop playback and clear the local user's media in the room.
    Stop,
    SetPaused(bool),
    SetSpeed(f64),
    TogglePause,
    SetReady(bool),
    ToggleMute,
    SeekRelative(f64),
    SeekAbsolute(f64),
    VolumeStep(i16),
    TogglePip,
    CycleRepeat,
    EnterChat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Space,
    Enter,
    Left,
    Right,
    Up,
    Down,
    M,
    P,
    R,
}

impl Key {
    /// XKB scan codes are independent of the current keyboard layout.
    pub fn from_xkb(code: u32) -> Option<Self> {
        match code {
            33 => Some(Self::P),
            58 => Some(Self::M),
            27 => Some(Self::R),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Shortcuts {
    pub typing: bool,
    pub modal: bool,
    pub connected: bool,
    pub ready: bool,
}

impl Shortcuts {
    pub fn press(self, key: Key, auto_repeat: bool) -> Option<Action> {
        if self.typing || self.modal {
            return None;
        }
        Some(match key {
            Key::Left => Action::SeekRelative(-5.0),
            Key::Right => Action::SeekRelative(5.0),
            Key::Up => Action::VolumeStep(10),
            Key::Down => Action::VolumeStep(-10),
            _ if auto_repeat => return None,
            Key::Space if self.connected && !self.ready => Action::SetReady(true),
            Key::Space => Action::TogglePause,
            Key::P => Action::TogglePip,
            Key::M => Action::ToggleMute,
            Key::R => Action::CycleRepeat,
            Key::Enter => Action::EnterChat,
        })
    }
}

/// Both windows display the same timeline. Only releasing a scrub sends a seek.
#[derive(Clone, Debug)]
pub struct Timeline {
    at: Instant,
    position: f64,
    duration: f64,
    speed: f64,
    preview: Option<f64>,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            at: Instant::now(),
            position: 0.0,
            duration: 0.0,
            speed: 0.0,
            preview: None,
        }
    }
}

impl Timeline {
    pub fn observe(
        &mut self,
        now: Instant,
        position: f64,
        duration: f64,
        speed: f64,
        paused: bool,
    ) {
        self.duration = if duration.is_finite() {
            duration.max(0.0)
        } else {
            0.0
        };
        self.speed = if paused {
            0.0
        } else if speed.is_finite() && speed > 0.0 {
            speed
        } else {
            1.0
        };
        if self.duration == 0.0 {
            self.preview = None;
        }
        self.position = if position.is_finite() {
            self.clamp(position)
        } else {
            0.0
        };
        self.at = now;
    }

    fn clamp(&self, value: f64) -> f64 {
        if self.duration > 0.0 {
            value.clamp(0.0, self.duration)
        } else {
            value.max(0.0)
        }
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub fn position(&self, now: Instant) -> f64 {
        if let Some(fraction) = self.preview {
            return self.duration * fraction;
        }
        self.clamp(
            self.position + now.saturating_duration_since(self.at).as_secs_f64() * self.speed,
        )
    }

    pub fn preview(&mut self, fraction: f64) {
        if self.duration > 0.0 && fraction.is_finite() {
            self.preview = Some(fraction.clamp(0.0, 1.0));
        }
    }

    pub fn cancel_preview(&mut self) {
        self.preview = None;
    }

    pub fn release(&mut self, now: Instant) -> Option<Action> {
        self.position = self.duration * self.preview.take()?;
        self.at = now;
        Some(Action::SeekAbsolute(self.position))
    }

    pub fn seek_by(&mut self, now: Instant, delta: f64) -> Option<Action> {
        if !delta.is_finite() {
            return None;
        }
        self.position = self.clamp(self.position(now) + delta);
        self.at = now;
        Some(Action::SeekRelative(delta))
    }

    pub fn buffered(&self, ranges: &[(f64, f64)]) -> Vec<(f64, f64)> {
        if self.duration == 0.0 {
            return Vec::new();
        }
        ranges
            .iter()
            .filter_map(|&(start, end)| {
                if !start.is_finite() || !end.is_finite() {
                    return None;
                }
                let start = (start / self.duration).max(0.0);
                let end = (end / self.duration).min(1.0);
                (start < end).then_some((start, end))
            })
            .collect()
    }
}

pub fn clock(seconds: f64) -> String {
    let n = Duration::try_from_secs_f64(seconds.trunc())
        .unwrap_or_default()
        .as_secs();
    if n >= 3600 {
        format!("{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
    } else {
        format!("{}:{:02}", n / 60, n % 60)
    }
}
