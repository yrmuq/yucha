// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{fs, os::unix::fs::MetadataExt, path::Path};

use egui::Color32;
use image::{ImageReader, Limits, imageops::FilterType};
use material_colors::{
    color::Rgb,
    dynamic_color::{DynamicScheme, Platform, SpecVersion, Variant},
    quantize::{Quantizer, QuantizerCelebi},
    score::Score,
};
use yucha_core::config::Appearance;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub raised: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub secondary: Color32,
    pub dark: bool,
}

fn color(c: Rgb) -> Color32 {
    Color32::from_rgb(c.red, c.green, c.blue)
}

impl Palette {
    pub(super) fn standard(appearance: &Appearance, dark: bool) -> Self {
        let tone = |light, night| color(Rgb::from_u32(if dark { night } else { light }));
        // Adapt only the built-in swatches. Keep manually chosen colors unchanged.
        let swatch = |value: &str, default: &str, fallback| {
            if value.eq_ignore_ascii_case(default) {
                fallback
            } else {
                Color32::from_hex(value).unwrap_or(fallback)
            }
        };
        let accent = swatch(
            &appearance.accent_color,
            "#9A3A52",
            tone(0x77233d, 0xfa91ad),
        );
        let linear = egui::Rgba::from(accent);
        let y = 0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b();
        Self {
            dark,
            bg: tone(0xbdc0c6, 0x101118),
            surface: tone(0xc4c7cc, 0x191a23),
            raised: tone(0xb0b3b9, 0x272832),
            border: tone(0x888c94, 0x393a46),
            text: tone(0x151720, 0xf6f5fa),
            muted: tone(0x383a44, 0xb4b5c3),
            accent,
            on_accent: if !dark && y < 0.12 {
                Color32::from_rgb(223, 226, 230)
            } else if y < 0.179 {
                Color32::WHITE
            } else {
                Color32::BLACK
            },
            secondary: swatch(
                &appearance.accent_color2,
                "#1F6A8A",
                tone(0x144762, 0x8dd4f8),
            ),
        }
    }

    fn from_scheme(s: DynamicScheme) -> Self {
        // Use the source's own HCT palettes for softer light surfaces. Lower the
        // accent tones too so labels remain readable even on the deepest fill.
        if !s.is_dark {
            return Self {
                dark: false,
                bg: color(s.neutral_palette.tone(77)),
                surface: color(s.neutral_palette.tone(80)),
                raised: color(s.neutral_palette.tone(73)),
                border: color(s.neutral_variant_palette.tone(58)),
                text: color(s.on_surface()),
                muted: color(s.neutral_variant_palette.tone(25)),
                accent: color(s.primary_palette.tone(27)),
                on_accent: color(s.neutral_palette.tone(89)),
                secondary: color(s.tertiary_palette.tone(27)),
            };
        }
        Self {
            dark: true,
            bg: color(s.surface()),
            surface: color(s.surface_container()),
            raised: color(s.surface_container_highest()),
            border: color(s.outline_variant()),
            text: color(s.on_surface()),
            muted: color(s.on_surface_variant()),
            accent: color(s.primary()),
            on_accent: color(s.on_primary()),
            secondary: color(s.tertiary()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pair {
    pub light: Palette,
    pub dark: Palette,
}

impl Pair {
    pub fn from_seed(seed: Rgb) -> Self {
        let [r, g, b] = [seed.red, seed.green, seed.blue];
        let variant = if r.max(g).max(b) - r.min(g).min(b) < 6 {
            Variant::Monochrome
        } else {
            Variant::TonalSpot
        };
        let palette = |dark| {
            Palette::from_scheme(DynamicScheme::from_spec(
                seed.into(),
                variant,
                dark,
                None,
                Platform::Phone,
                SpecVersion::Spec2021,
            ))
        };
        Self {
            light: palette(false),
            dark: palette(true),
        }
    }
}

// Recheck file identity on each poll so in-place updates and atomic replacements both work.
#[derive(Default)]
pub(super) struct ImageCache {
    file: Option<(u64, u64, i64, i64)>,
    seed: Option<Rgb>,
}

impl ImageCache {
    pub fn read(&mut self, path: &Path) -> Option<Rgb> {
        let file = fs::metadata(path).ok()?;
        if !file.is_file() || file.len() > 64 * 1024 * 1024 {
            return None;
        }
        let id = (file.dev(), file.ino(), file.ctime(), file.ctime_nsec());
        if self.file != Some(id) {
            self.file = Some(id);
            self.seed = extract(path);
        }
        self.seed
    }
}

fn extract(path: &Path) -> Option<Rgb> {
    let mut reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let sample = reader
        .decode()
        .ok()?
        .resize(128, 128, FilterType::Nearest)
        .into_rgba8();
    let pixels: Vec<_> = sample
        .pixels()
        .filter(|p| p[3] >= 128)
        .map(|p| Rgb::new(p[0], p[1], p[2]))
        .collect();
    if pixels.is_empty() {
        return None;
    }
    let counts = QuantizerCelebi::quantize(&pixels, 128).color_to_count;
    // A grayscale wallpaper should stay grayscale instead of using the library's blue fallback.
    let dominant = counts.iter().max_by_key(|(_, n)| *n)?.0;
    Score::score(&counts, Some(1), Some(*dominant), None)
        .first()
        .copied()
}
