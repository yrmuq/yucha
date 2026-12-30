// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, vec2};

pub fn paint(p: &Painter, name: &str, center: Pos2, size: f32, color: Color32) {
    let point = |x: f32, y: f32| center + vec2(x - 12., y - 12.) * (size / 24.);
    let stroke = Stroke::new((size / 11.5).max(1.3), color);
    let path = |v: &[(f32, f32)]| {
        p.add(Shape::line(
            v.iter().map(|&(x, y)| point(x, y)).collect(),
            stroke,
        ));
    };
    let circle = |x, y, r: f32| {
        p.circle_stroke(point(x, y), size * r / 24., stroke);
    };
    let rect = |x, y, x2, y2| {
        p.rect_stroke(
            Rect::from_two_pos(point(x, y), point(x2, y2)),
            2,
            stroke,
            StrokeKind::Middle,
        );
    };
    match name {
        "eye" | "eye-off" => {
            path(&[
                (2., 12.),
                (4., 9.),
                (7., 6.5),
                (10., 5.2),
                (12., 5.),
                (14., 5.2),
                (17., 6.5),
                (20., 9.),
                (22., 12.),
                (20., 15.),
                (17., 17.5),
                (14., 18.8),
                (12., 19.),
                (10., 18.8),
                (7., 17.5),
                (4., 15.),
                (2., 12.),
            ]);
            circle(12., 12., 3.);
            if name == "eye-off" {
                path(&[(3., 3.), (21., 21.)]);
            }
        }
        "edit" => {
            path(&[
                (4., 16.),
                (16., 4.),
                (20., 8.),
                (8., 20.),
                (3., 21.),
                (4., 16.),
            ]);
            path(&[(13., 7.), (17., 11.)]);
        }
        "trash" => {
            path(&[(3., 6.), (21., 6.)]);
            path(&[(9., 6.), (9., 3.), (15., 3.), (15., 6.)]);
            path(&[(6., 6.), (7., 21.), (17., 21.), (18., 6.)]);
            path(&[(10., 10.), (10., 17.)]);
            path(&[(14., 10.), (14., 17.)]);
        }
        "x" => {
            path(&[(5., 5.), (19., 19.)]);
            path(&[(5., 19.), (19., 5.)]);
        }
        "minus" | "plus" => {
            path(&[(4., 12.), (20., 12.)]);
            if name == "plus" {
                path(&[(12., 4.), (12., 20.)])
            }
        }
        "maximize" => rect(5., 5., 19., 19.),
        "check" => path(&[(3., 12.), (9., 18.), (21., 5.)]),
        "rotate-ccw" => {
            path(&[(3., 3.), (3., 9.), (9., 9.)]);
            path(&[
                (3., 9.),
                (7., 4.),
                (13., 3.),
                (18., 5.),
                (21., 10.),
                (20., 16.),
                (16., 20.),
                (10., 21.),
                (5., 18.),
            ]);
        }
        "send" => {
            // A solid paper plane pointing straight right with a horizontal wing cut.
            for wing in [
                [(3., 3.5), (21.5, 12.), (5.2, 10.9)],
                [(5.2, 13.1), (21.5, 12.), (3., 20.5)],
            ] {
                p.add(Shape::convex_polygon(
                    wing.map(|(x, y)| point(x, y)).to_vec(),
                    color,
                    Stroke::NONE,
                ));
            }
        }
        "folder" => {
            path(&[
                (2., 18.),
                (2., 5.),
                (9., 5.),
                (12., 8.),
                (20., 8.),
                (20., 11.),
            ]);
            path(&[(2., 19.), (5., 11.), (23., 11.), (20., 19.), (2., 19.)]);
        }
        "settings" => {
            let outer = (0..=32)
                .map(|i| {
                    let a = std::f32::consts::TAU * (i as f32 + 0.5) / 32.;
                    let r = if i % 4 < 2 { 10.5 } else { 8. };
                    (12. + r * a.sin(), 12. + r * a.cos())
                })
                .collect::<Vec<_>>();
            path(&outer);
            circle(12., 12., 3.4)
        }
        "sliders-horizontal" => {
            for (x, y) in [(7., 5.), (16., 12.), (10., 19.)] {
                path(&[(2., y), (x - 2., y)]);
                circle(x, y, 2.);
                path(&[(x + 2., y), (22., y)]);
            }
        }
        "users" => {
            circle(9., 8., 4.);
            path(&[
                (2., 21.),
                (2., 18.),
                (4., 15.),
                (13., 15.),
                (16., 18.),
                (16., 21.),
            ]);
            path(&[(16., 4.), (19., 6.), (19., 10.), (16., 12.)]);
            path(&[(18., 15.), (21., 17.), (22., 21.)]);
        }
        "palette" => {
            path(&[
                (13., 21.),
                (9., 21.),
                (5., 19.),
                (2., 14.),
                (2., 10.),
                (5., 5.),
                (10., 3.),
                (15., 3.),
                (20., 6.),
                (22., 10.),
                (21., 14.),
                (18., 15.),
                (14., 15.),
                (13., 17.),
                (15., 20.),
                (13., 21.),
            ]);
            for (x, y) in [(6., 12.), (9., 8.), (14., 7.), (18., 10.)] {
                p.circle_filled(point(x, y), size / 18., color);
            }
        }
        "info" => {
            circle(12., 12., 9.5);
            path(&[(12., 11.), (12., 17.)]);
            p.circle_filled(point(12., 7.5), size / 18., color);
        }
        "code" => {
            path(&[(8., 5.), (1., 12.), (8., 19.)]);
            path(&[(16., 5.), (23., 12.), (16., 19.)]);
        }
        "image" => {
            rect(3., 3., 21., 21.);
            circle(8., 8., 1.6);
            path(&[(6., 21.), (16., 11.), (21., 16.)]);
        }
        "monitor" => {
            rect(2., 3., 22., 17.);
            path(&[(12., 17.), (12., 21.)]);
            path(&[(7., 21.), (17., 21.)]);
        }
        "home" => {
            path(&[
                (3., 10.),
                (12., 3.),
                (21., 10.),
                (21., 21.),
                (15., 21.),
                (15., 14.),
                (9., 14.),
                (9., 21.),
                (3., 21.),
                (3., 10.),
            ]);
        }
        "chat" => {
            path(&[
                (3., 4.),
                (21., 4.),
                (21., 17.),
                (10., 17.),
                (4., 21.),
                (5., 17.),
                (3., 17.),
                (3., 4.),
            ]);
            path(&[(8., 10.), (16., 10.)]);
        }
        "link" => {
            path(&[
                (10., 7.),
                (14., 3.),
                (18., 3.),
                (21., 6.),
                (21., 10.),
                (17., 14.),
            ]);
            path(&[
                (7., 10.),
                (3., 14.),
                (3., 18.),
                (6., 21.),
                (10., 21.),
                (14., 17.),
            ]);
            path(&[(8., 16.), (16., 8.)]);
        }
        "share" => {
            for (x, y) in [(5., 12.), (18., 5.), (18., 19.)] {
                circle(x, y, 3.);
            }
            path(&[(8., 10.5), (15., 6.5)]);
            path(&[(8., 13.5), (15., 17.5)]);
        }
        "fullscreen" | "restore" => {
            for dx in [-1., 1.] {
                for dy in [-1., 1.] {
                    let (outer, inner) = if name == "fullscreen" {
                        (9., 4.)
                    } else {
                        (4., 9.)
                    };
                    path(&[
                        (12. + dx * inner, 12. + dy * outer),
                        (12. + dx * outer, 12. + dy * outer),
                        (12. + dx * outer, 12. + dy * inner),
                    ]);
                }
            }
        }
        "back" | "forward" => {
            let sign = if name == "forward" { 1. } else { -1. };
            let points = (0..=23)
                .map(|i| {
                    let angle = 1.1 + i as f32 * 0.215;
                    (12. - 9. * sign * angle.cos(), 12. - 9. * angle.sin())
                })
                .collect::<Vec<_>>();
            path(&points);
            path(&[
                (12. + sign * 2., 3.),
                (12. + sign * 8., 4.),
                (12. + sign * 8., -1.),
            ]);
            p.text(
                center + vec2(0., 1.5),
                egui::Align2::CENTER_CENTER,
                "10",
                egui::FontId::proportional(size * 0.42),
                color,
            );
        }
        "wave" => {
            for (x, h) in [(3., 2.), (7.5, 6.), (12., 10.), (16.5, 5.), (21., 2.)] {
                path(&[(x, 12. - h), (x, 12. + h)]);
            }
        }
        "pip" => {
            rect(2., 4., 22., 20.);
            rect(11., 10., 19., 17.);
        }
        "pause" => {
            for x in [9., 15.] {
                path(&[(x, 5.), (x, 19.)]);
            }
        }
        "play" => path(&[(6., 4.), (19., 12.), (6., 20.), (6., 4.)]),
        "seek" | "arrow-right" => {
            path(&[(4., 12.), (20., 12.)]);
            path(&[(13., 5.), (20., 12.), (13., 19.)]);
        }
        "arrow-left" => {
            path(&[(20., 12.), (4., 12.)]);
            path(&[(11., 5.), (4., 12.), (11., 19.)]);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, RawInput, pos2};

    #[test]
    fn send_icon_points_horizontally_right_and_stays_symmetric_across_scales() {
        for (dark, scale, size) in [(true, 1.0, 16.), (false, 1.7, 18.), (true, 2.0, 24.)] {
            let ctx = Context::default();
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            ctx.set_pixels_per_point(scale);
            let center = pos2(40., 40.);
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(100., 100.))),
                    ..Default::default()
                },
                |ui| {
                    paint(ui.painter(), "send", center, size, Color32::WHITE);
                },
            );
            output.textures_delta.clear();
            let mut points = Vec::new();
            for clipped in &output.shapes {
                if let Shape::Path(path) = &clipped.shape {
                    points.extend_from_slice(&path.points);
                }
            }
            assert_eq!(points.len(), 6);
            let tip = points
                .iter()
                .copied()
                .max_by(|a, b| a.x.total_cmp(&b.x))
                .unwrap();
            assert!((tip.y - center.y).abs() < 1e-4, "tip={tip:?}");
            let top = points.iter().map(|p| p.y).reduce(f32::min).unwrap();
            let bottom = points.iter().map(|p| p.y).reduce(f32::max).unwrap();
            assert!(((center.y - top) - (bottom - center.y)).abs() < 1e-4);
        }
    }
}
