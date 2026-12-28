// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::VecDeque,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Instant,
};
use syncplay_client::Event;

// Accept only fixed event labels and numeric codes, never raw messages or media details.
#[derive(Default)]
pub struct Diagnostics {
    start: Option<Instant>,
    entries: VecDeque<(u128, &'static str, Option<u32>)>,
}

impl Diagnostics {
    pub fn enable(&mut self, enabled: bool) {
        if enabled != self.start.is_some() {
            self.entries.clear();
            self.start = enabled.then(Instant::now);
            self.record("start", None);
        }
    }

    pub fn record(&mut self, event: &'static str, code: Option<u32>) {
        let Some(start) = self.start else { return };
        if self.entries.len() >= 512 {
            self.entries.pop_front();
        }
        self.entries
            .push_back((start.elapsed().as_millis(), event, code));
    }

    pub fn room(&mut self, event: &Event) {
        match event {
            Event::Connecting { .. } => self.record("connecting", None),
            Event::Connected { encrypted, .. } => self.record(
                if *encrypted {
                    "connected TLS"
                } else {
                    "connected"
                },
                None,
            ),
            Event::Disconnected => self.record("disconnected", None),
            Event::Room(_) => self.record("room changed", None),
            Event::Player(_) => self.record("sync playback", None),
            Event::Error { code, .. } => self.record("room error", Some(u32::from(*code))),
            _ => {}
        }
    }

    pub fn export(&self, dir: &Path) -> io::Result<PathBuf> {
        let mut file = tempfile::Builder::new()
            .prefix("yucha-debug-")
            .suffix(".txt")
            .tempfile_in(dir)?;
        writeln!(file, "{} {}", crate::CHANNEL.display_name(), crate::VERSION)?;
        for (ms, label, code) in &self.entries {
            write!(file, "{ms} ms  {label}")?;
            if let Some(code) = code {
                write!(file, "  YUCHA-{code}")?;
            }
            writeln!(file)?;
        }
        file.flush()?;
        Ok(file.keep()?.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_omits_user_data_and_is_cleared_on_disable() {
        let mut log = Diagnostics::default();
        log.record("disabled", None);
        log.enable(true);
        log.room(&Event::Chat {
            user: "Private".into(),
            text: "Secret".into(),
        });
        log.room(&Event::Error {
            code: 306,
            detail: "Secret".into(),
            fatal: true,
        });
        let dir = tempfile::tempdir().unwrap();
        let data = std::fs::read_to_string(log.export(dir.path()).unwrap()).unwrap();
        assert!(data.contains("YUCHA-306"));
        assert!(
            !data.contains("Secret") && !data.contains("Private") && !data.contains("disabled")
        );
        for _ in 0..600 {
            log.record("play", None);
        }
        assert_eq!(log.entries.len(), 512);
        log.enable(false);
        assert!(log.entries.is_empty());
    }
}
