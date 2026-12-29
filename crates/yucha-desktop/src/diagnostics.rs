// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

pub(crate) mod quickjs;

use std::{
    collections::VecDeque,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use syncplay_client::Event;

// Keep raw tool output, arguments and process identifiers out of the report.
enum Detail {
    Code(u32),
    Lookup {
        total: Duration,
        quickjs: Option<quickjs::Report>,
    },
}

type Entry<T> = (T, &'static str, Option<Detail>);
type Events = VecDeque<Entry<Instant>>;
#[derive(Clone, Default)]
pub(crate) struct Trace(Arc<Mutex<Option<Events>>>);

impl Trace {
    pub fn enabled(&self) -> bool {
        self.0.lock().is_ok_and(|events| events.is_some())
    }

    pub fn record(&self, label: &'static str) {
        self.push(label, None);
    }

    pub fn lookup(&self, opening: bool, total: Duration, quickjs: Option<quickjs::Report>) {
        let label = if opening {
            "yt-dlp opening"
        } else {
            "yt-dlp other lookup"
        };
        self.push(label, Some(Detail::Lookup { total, quickjs }));
    }

    fn push(&self, label: &'static str, detail: Option<Detail>) {
        if let Ok(mut state) = self.0.lock()
            && let Some(events) = &mut *state
        {
            if events.len() == 128 {
                events.pop_front();
            }
            events.push_back((Instant::now(), label, detail));
        }
    }
}

// Accept only fixed event labels and numeric codes, never raw messages or media details.
#[derive(Default)]
pub struct Diagnostics {
    start: Option<Instant>,
    entries: VecDeque<Entry<u128>>,
}

impl Diagnostics {
    pub fn enable(&mut self, enabled: bool) {
        if enabled != self.start.is_some() {
            self.entries.clear();
            self.start = enabled.then(Instant::now);
            self.record("start", None);
        }
    }

    pub fn youtube(&mut self, trace: &Trace) {
        let Ok(mut state) = trace.0.lock() else {
            return;
        };
        let Some(start) = self.start else {
            *state = None;
            return;
        };
        for (at, label, detail) in state.get_or_insert_default().drain(..) {
            if self.entries.len() >= 512 {
                self.entries.pop_front();
            }
            self.entries.push_back((
                at.saturating_duration_since(start).as_millis(),
                label,
                detail,
            ));
        }
    }

    pub fn record(&mut self, event: &'static str, code: Option<u32>) {
        let Some(start) = self.start else { return };
        if self.entries.len() >= 512 {
            self.entries.pop_front();
        }
        self.entries
            .push_back((start.elapsed().as_millis(), event, code.map(Detail::Code)));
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
        for (ms, label, detail) in &self.entries {
            write!(file, "{ms} ms  {label}")?;
            match detail {
                Some(Detail::Code(code)) => write!(file, "  YUCHA-{code}")?,
                Some(Detail::Lookup { total, quickjs }) => {
                    write!(file, "  total {} ms  QuickJS-NG ", total.as_millis())?;
                    match quickjs {
                        Some(report) => report.write(&mut file)?,
                        None => write!(file, "timing unavailable")?,
                    }
                }
                None => (),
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
        let trace = Trace::default();
        log.enable(true);
        log.youtube(&trace);
        assert!(trace.enabled());
        trace.record("yt-dlp warning");
        trace.lookup(
            true,
            Duration::from_millis(18482),
            Some(quickjs::Report::default()),
        );
        trace.lookup(
            false,
            Duration::from_millis(200),
            Some(quickjs::Report::default()),
        );
        trace.lookup(true, Duration::from_millis(30), None);
        log.youtube(&trace);
        assert!(log.entries.iter().any(|e| e.1 == "yt-dlp warning"));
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
        assert!(data.contains("yt-dlp opening  total 18482 ms  QuickJS-NG not observed"));
        assert!(data.contains("yt-dlp other lookup  total 200 ms  QuickJS-NG not observed"));
        assert!(data.contains("QuickJS-NG timing unavailable"));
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
