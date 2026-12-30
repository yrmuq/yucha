// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{Event, Options, Playback, PlayerAction};
use serde_json::{Value, json};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn timestamp() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

#[derive(Clone, Copy)]
struct Sample {
    value: Playback,
    at: Instant,
}

impl Sample {
    fn new(value: Playback) -> Self {
        Self {
            value,
            at: Instant::now(),
        }
    }

    fn current(self, speed: f64) -> Playback {
        let mut now = self.value;
        if !now.paused {
            now.position += self.at.elapsed().as_secs_f64() * speed;
        }
        now
    }
}

pub(crate) enum SyncMode {
    Observe(Option<String>),
    Follow,
    Publish,
    Wait,
}

pub(crate) struct Clock {
    local: Sample,
    global: Option<Sample>,
    observed_video: Option<String>,
    before_seek: Option<f64>,
    pending: u64,
    slowed: bool,
    behind_since: Option<Instant>,
    rtt: f64,
    mean_rtt: f64,
    delay: f64,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            local: Sample::new(Playback::default()),
            global: None,
            observed_video: None,
            before_seek: None,
            pending: 0,
            slowed: false,
            behind_since: None,
            rtt: 0.0,
            mean_rtt: 0.0,
            delay: 0.0,
        }
    }
}

impl Clock {
    pub fn reset(&mut self, events: &mut Vec<Event>) {
        self.speed(false, events);
        *self = Self {
            local: self.local,
            ..Self::default()
        };
    }

    pub fn start_video(&mut self, peer_video: Option<&str>, events: &mut Vec<Event>) {
        self.speed(false, events);
        self.before_seek = None;
        self.behind_since = None;
        self.pending = 0;
        self.observe(Playback::default());
        if self.observed_video.take().as_deref() != peer_video || peer_video.is_none() {
            self.global = None;
        }
    }

    pub fn observe(&mut self, playback: Playback) {
        if playback.position.is_finite() && playback.position >= 0.0 {
            self.local = Sample::new(playback);
        }
    }

    pub fn current(&self) -> Playback {
        self.local.current(if self.slowed { 0.95 } else { 1.0 })
    }

    pub fn pause(&mut self, paused: bool) {
        self.local = Sample::new(Playback {
            paused,
            ..self.current()
        });
    }

    pub fn seek(&mut self, target: f64) {
        let playback = self.current();
        self.before_seek = Some(playback.position);
        self.local = Sample::new(Playback {
            position: target.max(0.0),
            ..playback
        });
    }

    pub fn undo(&self) -> Option<f64> {
        self.before_seek
    }

    pub fn match_global(&mut self, offset: f64, events: &mut Vec<Event>) {
        if let Some(global) = self.global {
            let state = global.current(1.0);
            let position = (state.position + offset).max(0.0);
            self.observe(Playback {
                position,
                paused: state.paused,
            });
            events.push(Event::Player(PlayerAction::Seek(position)));
            events.push(Event::Player(PlayerAction::Pause(state.paused)));
        }
    }

    fn speed(&mut self, slowed: bool, events: &mut Vec<Event>) {
        if self.slowed != slowed {
            self.local = Sample::new(self.current());
            self.slowed = slowed;
            events.push(Event::Player(PlayerAction::Speed(if slowed {
                0.95
            } else {
                1.0
            })));
        }
    }

    fn ping(&mut self, ping: &Value) {
        let Some(sent) = ping["clientLatencyCalculation"].as_f64() else {
            return;
        };
        let rtt = timestamp() - sent;
        let server_rtt = ping["serverRtt"].as_f64().unwrap_or_default();
        if !(0.0..=12.5).contains(&rtt) || server_rtt < 0.0 {
            return;
        }
        self.rtt = rtt;
        self.mean_rtt = if self.mean_rtt == 0.0 {
            rtt
        } else {
            self.mean_rtt * 0.85 + rtt * 0.15
        };
        self.delay = self.mean_rtt / 2.0 + (rtt - server_rtt).max(0.0);
    }

    fn correction(
        &mut self,
        state: Playback,
        seek: bool,
        mine: bool,
        can_control: bool,
        opts: &Options,
        events: &mut Vec<Event>,
    ) {
        let local = self.current();
        let target = (state.position + opts.offset).max(0.0);
        let diff = local.position - target;
        let first = self.global.is_none();
        let pause_changed = local.paused != state.paused;
        let rewind = opts.rewind_on_desync && diff > opts.rewind_threshold;
        let lagging = diff < -1.75
            && (!can_control || opts.dont_slow_down_with_me)
            && opts.fastforward_on_desync
            && !seek
            && !mine;
        let mut advance = false;
        if lagging {
            let since = self.behind_since.get_or_insert_with(Instant::now);
            advance = diff < -opts.fastforward_threshold
                && since.elapsed().as_secs_f64() > opts.fastforward_threshold - 1.75;
            if advance {
                *since = Instant::now() + Duration::from_secs(3);
            }
        } else {
            self.behind_since = None;
        }
        let reposition =
            first || (!mine && (seek || rewind || advance || (state.paused && pause_changed)));
        if reposition {
            let pos = target + if advance { 0.25 } else { 0.0 };
            if seek {
                self.before_seek = Some(local.position);
            }
            self.local = Sample::new(Playback {
                position: pos,
                paused: state.paused,
            });
            events.push(Event::Player(PlayerAction::Seek(pos)));
        }
        let slow = !reposition
            && !state.paused
            && !mine
            && opts.slow_on_desync
            && diff
                > if self.slowed {
                    0.1
                } else {
                    opts.slow_threshold
                };
        self.speed(slow, events);
        if first || pause_changed {
            self.pause(state.paused);
            events.push(Event::Player(PlayerAction::Pause(state.paused)));
        }
    }

    fn packet(
        &self,
        opts: &Options,
        playing: bool,
        seek: bool,
        changed: bool,
        incoming: &Value,
    ) -> Value {
        let mut state =
            json!({"ping":{"clientLatencyCalculation":timestamp(),"clientRtt":self.rtt}});
        if let Some(timestamp) = incoming["ping"]["latencyCalculation"].as_f64() {
            state["ping"]["latencyCalculation"] = json!(timestamp);
        }
        if let Some(server) = incoming["ignoringOnTheFly"]["server"].as_u64() {
            state["ignoringOnTheFly"]["server"] = json!(server);
        }
        if self.pending != 0 {
            state["ignoringOnTheFly"]["client"] = json!(self.pending);
        }
        if playing && (changed || (self.pending == 0 && self.global.is_some())) {
            let local = self.current();
            let position = if opts.dont_slow_down_with_me
                && !changed
                && let Some(remote) = self.global
            {
                remote.current(1.0).position
            } else {
                (local.position - opts.offset).max(0.0)
            };
            state["playstate"] = json!({"position":position, "paused":local.paused});
            if seek {
                state["playstate"]["doSeek"] = json!(true);
            }
        }
        json!({"State":state})
    }

    pub fn change(&mut self, opts: &Options, seek: bool) -> Value {
        self.pending = self.pending.saturating_add(1);
        self.packet(opts, true, seek, true, &Value::Null)
    }

    pub fn receive(
        &mut self,
        msg: &Value,
        username: &str,
        mode: SyncMode,
        can_control: bool,
        opts: &Options,
        events: &mut Vec<Event>,
    ) -> Value {
        let follow = matches!(mode, SyncMode::Follow);
        let ignore = &msg["ignoringOnTheFly"];
        if (ignore["server"].is_u64() && !matches!(mode, SyncMode::Wait))
            || ignore["client"].as_u64() == Some(self.pending)
        {
            self.pending = 0;
        }
        self.ping(&msg["ping"]);
        if matches!(mode, SyncMode::Wait | SyncMode::Publish) {
            self.speed(false, events);
            let report = matches!(mode, SyncMode::Publish) && self.pending == 0;
            return self.packet(opts, report, false, true, msg);
        }
        let incoming = &msg["playstate"];
        if self.pending == 0
            && let Some(paused) = incoming["paused"].as_bool()
        {
            let position = incoming["position"].as_f64().unwrap_or_default().max(0.0)
                + if paused { 0.0 } else { self.delay };
            let state = Playback { position, paused };
            let user = incoming["setBy"].as_str().map(str::to_owned);
            let seek = incoming["doSeek"].as_bool().unwrap_or(false);
            self.observed_video = if let SyncMode::Observe(video) = mode {
                video
            } else {
                None
            };
            if follow {
                self.correction(
                    state,
                    seek,
                    user.as_deref() == Some(username),
                    can_control,
                    opts,
                    events,
                );
            }
            self.global = Some(Sample::new(state));
            events.push(Event::State {
                playback: state,
                user,
                seek,
                rtt: self.rtt,
            });
        }
        self.packet(opts, follow, false, false, msg)
    }
}
