// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use egui::{Context, Rect, Vec2, ViewportCommand, vec2};

const NORMAL_MIN: Vec2 = vec2(640., 400.);

fn fitted(area: Vec2, aspect: f32, screen: Vec2) -> Vec2 {
    let bounds = (screen - vec2(16., 56.)).max(vec2(320., 300.));
    let max_height = bounds.y.min(bounds.x / aspect);
    let minimum = if aspect < 1. {
        vec2(360., 400.)
    } else {
        NORMAL_MIN
    };
    let min_height = minimum.y.max(minimum.x / aspect).min(max_height);
    let height = (area.x * area.y / aspect)
        .sqrt()
        .clamp(min_height, max_height);
    vec2((height * aspect).round(), height.round())
}

pub(crate) fn apply(ctx: &Context, aspect: f32) {
    if !super::corners::windowed(ctx) || !aspect.is_finite() || !(0.1..=10.).contains(&aspect) {
        return;
    }
    let current = ctx.content_rect().size();
    let (screen, outer) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().outer_rect));
    let screen = screen.unwrap_or_else(|| current + vec2(16., 56.));
    let size = fitted(current, aspect, screen);
    ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(NORMAL_MIN.min(size)));
    if (size - current).abs().max_elem() <= 1. {
        return;
    }
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
    if let Some(window) = outer {
        let center = window.center();
        let mut origin = center - size * 0.5;
        // Wayland owns placement. Never clamp a secondary display to the primary origin.
        if Rect::from_min_size(egui::Pos2::ZERO, screen).contains(center) {
            origin = origin.clamp(egui::Pos2::ZERO, (screen - size).max(Vec2::ZERO).to_pos2());
        }
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(origin.round()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_area_or_fits_the_current_monitor_without_distortion() {
        let old = vec2(960., 600.);
        for screen in [vec2(1920., 1080.), vec2(1280., 720.), vec2(1080., 1920.)] {
            for aspect in [16. / 9., 4. / 3., 9. / 16., 1., 2.4] {
                let size = fitted(old, aspect, screen);
                assert!(size.x <= screen.x && size.y <= screen.y);
                assert!((size.x / size.y - aspect).abs() < 0.005);
            }
        }
        let size = fitted(old, 16. / 9., vec2(1920., 1080.));
        assert!((size.x * size.y - old.x * old.y).abs() < 1000.);
    }

    #[test]
    fn skip_maximized_and_fullscreen() {
        for (maximized, fullscreen) in [(true, false), (false, true)] {
            let ctx = Context::default();
            let mut input = egui::RawInput::default();
            let viewport = input.viewports.get_mut(&input.viewport_id).unwrap();
            viewport.maximized = Some(maximized);
            viewport.fullscreen = Some(fullscreen);
            let mut result = ctx.run_ui(input, |ui| apply(ui.ctx(), 4. / 3.));
            result.textures_delta.clear();
            assert!(result.viewport_output.values().all(|v| {
                !v.commands
                    .iter()
                    .any(|c| matches!(c, ViewportCommand::InnerSize(_)))
            }));
        }
    }
}
