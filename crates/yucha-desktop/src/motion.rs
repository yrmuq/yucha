// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Motion uses egui's frame clock. Reversing an animation keeps its current position.

use crate::bar::Control;
use egui::{Context, Id, Pos2, Response};
use std::{env, fs, path::PathBuf, time::Instant};
use yucha_core::config::Appearance;

#[derive(Default)]
pub struct Motion {
    pub menu: Control,
    pub anchor: Pos2,
    pub flash: Option<Instant>,
    pub pip_active: Option<Instant>,
    pub pip_menu: Option<Instant>,
    pub background_press: bool,
    pub header_press: bool,
    pub panel_pos: Option<Pos2>,
    pub drag_from: Option<usize>,
    pub last_playlist_current: Option<String>,
    pub compact_tab: usize,
    pub panel_drag: bool,
    pub panel_alpha: f32,
    pub bar_alpha: f32,
    pub osd_alpha: f32,
    appearance: Option<Appearance>,
    system: Option<f32>,
}

fn kde_factor(config: &str) -> f32 {
    let mut group = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            group = line == "[KDE]";
        }
        if group
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "AnimationDurationFactor"
            && let Ok(v) = value.trim().parse::<f32>()
            && v.is_finite()
            && v >= 0.
        {
            return v.min(2.);
        }
    }
    1.
}

fn factor() -> f32 {
    let path = env::var_os("XDG_CONFIG_HOME")
        .filter(|_| env::var_os("FLATPAK_ID").is_none())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    path.and_then(|dir| fs::read_to_string(dir.join("kdeglobals")).ok())
        .map_or(1., |file| kde_factor(&file))
}

impl Motion {
    pub fn sync(&mut self, ctx: &Context, a: &Appearance) {
        self.configure(ctx, a.animations);
        if self.appearance.as_ref() == Some(a) {
            return;
        }
        let dev = a.dev_values();
        let opacity = |key: &str| dev[key].as_f64().unwrap_or(90.) as f32 * 0.01;
        self.panel_alpha = opacity("panel_alpha");
        self.bar_alpha = opacity("bar_alpha");
        self.osd_alpha = opacity("osd_alpha");
        self.panel_drag = dev["panel_drag"].as_bool().unwrap_or(true);
        if !self.panel_drag {
            self.panel_pos = None;
        }
        self.appearance = Some(a.clone());
    }

    fn configure(&mut self, ctx: &Context, enabled: bool) {
        let scale = self.system.get_or_insert_with(factor);
        let duration = if enabled { 0.14 * *scale } else { 0. };
        if ctx.global_style().animation_time != duration {
            ctx.all_styles_mut(|s| s.animation_time = duration);
        }
    }
}

pub fn enabled(ctx: &Context) -> bool {
    ctx.global_style().animation_time > 0.
}

pub fn ease(ctx: &Context, id: Id, value: bool, seconds: f32) -> f32 {
    let time = ctx.global_style().animation_time * (seconds / 0.14);
    let t = ctx.animate_bool_with_time(id, value, time);
    t * t * (3. - 2. * t)
}

pub fn hot(response: &Response) -> f32 {
    ease(
        &response.ctx,
        response.id.with("glow"),
        response.hovered() || response.has_focus(),
        0.105,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plasma_can_disable_effects_without_changing_user_preferences() {
        assert_eq!(kde_factor("[KDE]\nAnimationDurationFactor=0"), 0.);
        assert_eq!(kde_factor("[KDE]\n[Other]\nAnimationDurationFactor=0"), 1.);
        assert_eq!(kde_factor("[KDE]\nAnimationDurationFactor=nan"), 1.);
    }

    #[test]
    fn reversing_motion_and_immediate_mode() {
        let ctx = Context::default();
        let mut motion = Motion {
            system: Some(1.),
            ..Default::default()
        };
        let mut step = |target, time, animated| {
            let mut t = 0.;
            let mut out = ctx.run_pass(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    motion.configure(ctx, animated);
                    t = ease(ctx, Id::unique("test-motion"), target, 0.2);
                },
            );
            out.textures_delta.clear();
            t
        };
        assert_eq!(step(false, 0., true), 0.);
        let first = step(true, 0.04, true);
        let second = step(true, 0.08, true);
        let back = step(false, 0.12, true);
        assert!(first > 0. && second > first && back < second && back > 0.);
        assert_eq!(step(true, 0.16, false), 1.);
        assert_eq!(step(false, 0.2, false), 0.);
    }
}
