// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use egui::{
    Color32, Context, Modal, Pos2, Rect, TextureId, Ui, emath::RectTransform, epaint::RectShape,
    pos2,
};

pub fn windowed(ctx: &Context) -> bool {
    ctx.input(|i| {
        let view = i.viewport();
        !view.fullscreen.unwrap_or(false) && !view.maximized.unwrap_or(false)
    })
}

pub fn radius(ctx: &Context) -> u8 {
    if windowed(ctx) { 16 } else { 0 }
}

pub fn video(ui: &Ui, texture: TextureId, destination: Rect) {
    // Project the texture over the window so PiP letterbox edges stay straight.
    let window = ui.max_rect();
    let unit = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
    let uv = RectTransform::from_to(destination, unit).transform_rect(window);
    ui.painter()
        .with_clip_rect(destination)
        .add(RectShape::filled(window, radius(ui.ctx()), Color32::WHITE).with_texture(texture, uv));
}

pub fn modal(ctx: &Context, modal: Modal) -> Modal {
    // egui's built-in backdrop always has square corners. Keep its input handling.
    ctx.layer_painter(modal.area.layer()).rect_filled(
        ctx.content_rect(),
        radius(ctx),
        modal.backdrop_color,
    );
    modal.backdrop_color(Color32::TRANSPARENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{CornerRadius, Id, RawInput, Shape, vec2};

    #[test]
    fn video_and_modal_follow_the_window_without_rounding_letterbox_edges() {
        let ctx = Context::default();
        let window = Rect::from_min_size(Pos2::ZERO, vec2(800., 500.));
        let picture = window.shrink2(vec2(200., 0.));
        let texture = TextureId::User(1);
        let shade = Color32::from_black_alpha(142);
        for (maximized, fullscreen, expected) in
            [(false, false, 16), (true, false, 0), (false, true, 0)]
        {
            let mut input = RawInput {
                screen_rect: Some(window),
                ..Default::default()
            };
            let view = input.viewports.get_mut(&input.viewport_id).unwrap();
            view.maximized = Some(maximized);
            view.fullscreen = Some(fullscreen);
            let mut output = ctx.run_ui(input, |ui| {
                video(ui, texture, picture);
                let dialog = Modal::new(Id::unique("dialog")).backdrop_color(shade);
                modal(ui.ctx(), dialog).show(ui.ctx(), |_| {});
            });
            output.textures_delta.clear();
            let mut layers = Vec::new();
            for clipped in output.shapes {
                let Shape::Rect(rect) = clipped.shape else {
                    continue;
                };
                if rect.fill_texture_id() == texture {
                    assert_eq!(clipped.clip_rect, picture);
                    let uv = rect.brush.as_ref().unwrap().uv;
                    assert_eq!(uv, Rect::from_min_max(pos2(-0.5, 0.), pos2(1.5, 1.)));
                } else if rect.fill != shade {
                    continue;
                }
                assert_eq!(rect.rect, window);
                assert_eq!(rect.corner_radius, CornerRadius::same(expected));
                layers.push(rect.fill_texture_id());
            }
            assert_eq!(layers, [texture, TextureId::default()]);
        }
    }
}
