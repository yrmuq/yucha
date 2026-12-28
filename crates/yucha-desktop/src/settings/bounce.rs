// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::motion;
use egui::{Context, Id, Modal, Ui, emath::TSTransform};

/// Opening and closing sample exactly the same curve in opposite directions.
/// Reverse in place, including when a dialog is reopened before it disappears.
pub(crate) struct Bounce {
    open: bool,
    progress: f32,
}

impl Bounce {
    pub fn new(ctx: &Context, id: Id, open: bool) -> Self {
        Self {
            open,
            progress: motion::ease(ctx, id.with("bounce"), open, 0.38),
        }
    }

    pub fn finished(&self) -> bool {
        !self.open && self.progress <= 0.
    }

    pub fn show(&self, ctx: &Context, mut modal: Modal, content: impl FnOnce(&mut Ui)) -> bool {
        let t = self.progress;
        let scale = 0.86 + 0.14 * super::tabbar::bezier(t, [0.32, 1.48, 0.55, 1.]);
        // Fade at the small end only. Keep the controls opaque through the overshoot.
        let fade = (t / 0.29).min(1.);
        let opacity = fade * (2. - fade);
        modal.frame = modal.frame.map(|f| f.multiply_with_opacity(opacity));
        modal.backdrop_color = modal.backdrop_color.gamma_multiply(t);
        modal.area = modal.area.fade_in(false);
        let layer = modal.area.layer();
        let modal = crate::corners::modal(ctx, modal);
        let start = ctx.graphics_mut(|g| g.entry(layer).next_idx());
        let response = modal.show(ctx, |ui| {
            if ui.is_sizing_pass() {
                ctx.request_discard("Measure dialog before showing the backdrop");
            }
            if !self.open {
                ui.disable();
            }
            ui.set_opacity(opacity);
            content(ui);
        });
        if scale != 1. {
            // Transform the finished panel as a unit. The backdrop stays fixed.
            let offset = response.response.rect.center().to_vec2() * (1. - scale);
            ctx.graphics_mut(|g| {
                let list = g.entry(layer);
                list.transform_after_rounding_range(
                    start,
                    list.next_idx(),
                    TSTransform::new(offset, scale),
                );
            });
        }
        self.open && response.should_close()
    }
}
