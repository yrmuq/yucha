// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::VecDeque,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use syncplay_client::Event;
use yucha_youtube::{LookupMetrics, SolveStage, client::format_stage};

// Keep raw upstream text, arguments, paths and identifiers out of the report.
enum Detail {
    Code(u32),
    Lookup(LookupMetrics),
}

type Entry<T> = (T, &'static str, Option<Detail>);
type Events = VecDeque<Entry<Instant>>;
#[derive(Clone, Default)]
pub(crate) struct Trace(Arc<Mutex<Option<Events>>>);

impl Trace {
    pub fn record(&self, label: &'static str) {
        self.push(label, None);
    }

    pub fn lookup(&self, opening: bool, metrics: LookupMetrics) {
        let label = if opening {
            "YouTube opening"
        } else {
            "YouTube other lookup"
        };
        self.push(label, Some(Detail::Lookup(metrics)));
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

fn write_lookup(out: &mut impl Write, m: &LookupMetrics) -> io::Result<()> {
    write!(
        out,
        "  total {} ms  watch {} ms  parse {} ms  api {} ms",
        m.total.as_millis(),
        m.watch_fetch.as_millis(),
        m.watch_parse.as_millis(),
        m.api_fetch.as_millis(),
    )?;
    if !m.player_fetch.is_zero() {
        write!(out, "  player {} ms", m.player_fetch.as_millis())?;
    }
    if !m.manifest_fetch.is_zero() {
        write!(out, "  manifest {} ms", m.manifest_fetch.as_millis())?;
    }
    if !m.ad_wait.is_zero() {
        write!(out, "  ad {} ms", m.ad_wait.as_millis())?;
    }
    write!(out, "  clients {}", m.clients_tried)?;
    if m.video_tracks > 0 || m.audio_tracks > 0 || m.muxed_tracks > 0 || m.has_hls || m.has_dash {
        write!(
            out,
            "  tracks {}v/{}a/{}m",
            m.video_tracks, m.audio_tracks, m.muxed_tracks
        )?;
        if m.has_hls {
            write!(out, " hls")?;
        }
        if m.has_dash {
            write!(out, " dash")?;
        }
    }
    if m.n_challenges > 0 || m.sig_challenges > 0 {
        write!(out, "  n {} sig {}", m.n_challenges, m.sig_challenges)?;
    }
    write!(out, "  QuickJS-NG ")?;
    match m.js.stage {
        None => write!(out, "not needed")?,
        Some(SolveStage::ResultCache) => write!(out, "result cache")?,
        Some(stage) => {
            write!(out, "{} ms", m.js.wall.as_millis())?;
            if let Some(cpu) = m.js.cpu {
                write!(out, " CPU {} ms", cpu.as_millis())?;
            }
            write!(out, " ({}, {} runs)", format_stage(stage), m.js.calls)?;
        }
    }
    Ok(())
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
                Some(Detail::Lookup(metrics)) => write_lookup(&mut file, metrics)?,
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
    use std::time::Duration;
    use yucha_youtube::SolveMetrics;

    #[test]
    fn report_omits_user_data_and_is_cleared_on_disable() {
        let mut log = Diagnostics::default();
        log.record("disabled", None);
        let trace = Trace::default();
        log.enable(true);
        log.youtube(&trace);
        trace.record("YouTube tracks parsed");
        trace.lookup(
            true,
            LookupMetrics {
                total: Duration::from_millis(420),
                watch_fetch: Duration::from_millis(180),
                watch_parse: Duration::from_millis(5),
                api_fetch: Duration::from_millis(230),
                player_fetch: Duration::ZERO,
                manifest_fetch: Duration::ZERO,
                ad_wait: Duration::from_secs(5),
                clients_tried: 2,
                n_challenges: 2,
                sig_challenges: 1,
                video_tracks: 12,
                audio_tracks: 4,
                muxed_tracks: 1,
                has_hls: true,
                has_dash: false,
                js: SolveMetrics {
                    wall: Duration::from_millis(3),
                    cpu: Some(Duration::from_millis(2)),
                    stage: Some(SolveStage::CompiledCache),
                    calls: 1,
                },
            },
        );
        trace.lookup(false, LookupMetrics::default());
        log.youtube(&trace);
        assert!(log.entries.iter().any(|e| e.1 == "YouTube tracks parsed"));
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
        assert!(data.contains(
            "YouTube opening  total 420 ms  watch 180 ms  parse 5 ms  api 230 ms  ad 5000 ms  clients 2  tracks 12v/4a/1m hls  n 2 sig 1  QuickJS-NG 3 ms CPU 2 ms (warm cache, 1 runs)"
        ));
        assert!(data.contains("YouTube other lookup  total 0 ms"));
        assert!(data.contains("QuickJS-NG not needed"));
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
