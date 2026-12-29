// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Linux process counters for one lookup. No command lines, script contents or paths.

use super::Trace;
use std::{
    fs,
    io::{self, ErrorKind, Write},
    time::{Duration, Instant},
};

const MAX_DETAILS: usize = 16;

#[derive(Default)]
struct Counters {
    cpu: Option<Duration>,
    queued: Option<Duration>,
    read: Option<u64>,
}

fn counters(pid: u32) -> Counters {
    let path = format!("/proc/{pid}");
    let stats = fs::read_to_string(format!("{path}/schedstat")).unwrap_or_default();
    let mut fields = stats.split_ascii_whitespace();
    let mut duration = || fields.next()?.parse().ok().map(Duration::from_nanos);
    let cpu = duration();
    let queued = duration();
    let read = fs::read_to_string(format!("{path}/io"))
        .ok()
        .and_then(|io| {
            io.lines()
                .find_map(|s| s.strip_prefix("rchar: ")?.parse().ok())
        });
    Counters { cpu, queued, read }
}

// yt-dlp can start children on any of its worker threads.
fn children(pid: u32) -> io::Result<Vec<u32>> {
    let mut supported = false;
    let mut ids = Vec::new();
    for thread in fs::read_dir(format!("/proc/{pid}/task"))? {
        let path = thread?.path().join("children");
        let list = match fs::read_to_string(path) {
            Ok(list) => list,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        supported = true;
        for child in list
            .split_ascii_whitespace()
            .filter_map(|s| s.parse::<u32>().ok())
        {
            match fs::read_to_string(format!("/proc/{child}/comm")) {
                Ok(name) if name.trim_end() == "qjs" && !ids.contains(&child) => ids.push(child),
                Ok(_) => (),
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
    }
    supported
        .then_some(ids)
        .ok_or_else(|| ErrorKind::Unsupported.into())
}

#[cfg(test)]
pub(crate) fn available() -> bool {
    children(std::process::id()).is_ok()
}

#[derive(Default)]
struct Run {
    start: Duration,
    elapsed: Duration,
    counters: Counters,
}

#[derive(Default)]
pub(crate) struct Report {
    elapsed: Duration,
    count: usize,
    runs: Vec<Run>,
}

impl Report {
    pub(super) fn write(&self, out: &mut impl Write) -> io::Result<()> {
        if self.count == 0 {
            return write!(out, "not observed");
        }
        write!(
            out,
            "~{} ms  observed {}",
            self.elapsed.as_millis(),
            self.count
        )?;
        for (i, run) in self.runs.iter().enumerate() {
            write!(
                out,
                "  #{} +{} ms wall ~{} ms",
                i + 1,
                run.start.as_millis(),
                run.elapsed.as_millis()
            )?;
            match run.counters.cpu {
                Some(cpu) => write!(out, " CPU ~{} ms", cpu.as_millis())?,
                None => write!(out, " CPU unavailable")?,
            }
            if let Some(queued) = run.counters.queued {
                write!(out, " queued ~{} ms", queued.as_millis())?;
            }
            if let Some(read) = run.counters.read {
                write!(out, " read ~{} KiB", read / 1024)?;
            }
        }
        if self.count > self.runs.len() {
            write!(out, "  details truncated")?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Probe {
    last: Duration,
    // Keep process IDs in the live sampler only, never in the event queue.
    active: Vec<(u32, usize)>,
    report: Report,
}

impl Probe {
    fn sample(&mut self, now: Duration, ids: &[u32], mut read: impl FnMut(u32) -> Counters) {
        if !self.active.is_empty() {
            self.report.elapsed += now - self.last;
        }
        for &(_, index) in &self.active {
            if let Some(run) = self.report.runs.get_mut(index) {
                run.elapsed = now - run.start;
            }
        }
        self.last = now;
        self.active.retain(|(pid, _)| ids.contains(pid));
        for &pid in ids {
            let index = match self.active.iter().find(|(id, _)| *id == pid) {
                Some(&(_, index)) => index,
                None => {
                    let index = self.report.count;
                    self.report.count += 1;
                    self.active.push((pid, index));
                    if index < MAX_DETAILS {
                        self.report.runs.push(Run {
                            start: now,
                            ..Run::default()
                        });
                    }
                    index
                }
            };
            if let Some(run) = self.report.runs.get_mut(index) {
                let latest = read(pid);
                run.counters.cpu = latest.cpu.or(run.counters.cpu);
                run.counters.queued = latest.queued.or(run.counters.queued);
                run.counters.read = latest.read.or(run.counters.read);
            }
        }
    }

    fn finish(mut self, now: Duration) -> Report {
        self.sample(now, &[], counters);
        self.report
    }
}

pub(crate) async fn timed<T>(
    read: impl Future<Output = T>,
    pid: u32,
    trace: &Trace,
    opening: bool,
) -> T {
    let start = Instant::now();
    let mut probe = Probe::default();
    let mut tick = tokio::time::interval(Duration::from_millis(25));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(read);
    loop {
        tokio::select! {
            biased;
            result = &mut read => {
                let total = start.elapsed();
                trace.lookup(opening, total, Some(probe.finish(total)));
                return result;
            }
            _ = tick.tick() => {
                if !trace.enabled() {
                    return read.await;
                }
                match children(pid) {
                    Ok(ids) => probe.sample(start.elapsed(), &ids, counters),
                    Err(err) => {
                        // The parent can exit just before its output pipes reach EOF.
                        let report = (err.kind() == ErrorKind::NotFound && probe.report.count > 0)
                            .then(|| probe.finish(start.elapsed()));
                        let result = read.await;
                        trace.lookup(opening, start.elapsed(), report);
                        return result;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_counts_once_and_process_metrics_stay_separate() {
        let mut probe = Probe::default();
        for (ms, ids) in [
            (50, vec![11111]),
            (100, vec![11111, 22222]),
            (200, vec![22222]),
            (300, vec![]),
        ] {
            probe.sample(Duration::from_millis(ms), &ids, |pid| {
                if pid == 11111 && ms == 100 {
                    Counters {
                        cpu: Some(Duration::from_millis(44)),
                        queued: Some(Duration::from_millis(4)),
                        read: Some(4096),
                    }
                } else {
                    Counters::default()
                }
            });
        }
        let result = probe.finish(Duration::from_millis(350));
        let mut out = Vec::new();
        result.write(&mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "~250 ms  observed 2  #1 +50 ms wall ~150 ms CPU ~44 ms queued ~4 ms read ~4 KiB  #2 +100 ms wall ~200 ms CPU unavailable"
        );
    }

    #[test]
    fn bounds_details_and_closes_the_final_interval_on_exit() {
        let mut probe = Probe::default();
        for i in 0..20 {
            probe.sample(Duration::from_millis(i * 100), &[1], |_| {
                Counters::default()
            });
            probe.sample(Duration::from_millis(i * 100 + 50), &[], |_| unreachable!());
        }
        probe.sample(Duration::from_millis(2000), &[1], |_| Counters::default());
        let result = probe.finish(Duration::from_millis(2030));
        assert_eq!(result.count, 21);
        assert_eq!(result.runs.len(), MAX_DETAILS);
        assert_eq!(result.elapsed, Duration::from_millis(1030));
    }
}
