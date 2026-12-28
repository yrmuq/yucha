// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::Color32;
use image::{Rgba, RgbaImage};
use std::fs;

fn save(path: &Path, rgba: [u8; 4]) {
    RgbaImage::from_pixel(16, 16, Rgba(rgba))
        .save(path)
        .unwrap();
}

fn luminance(color: Color32) -> f32 {
    let c = egui::Rgba::from(color);
    0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
}

#[test]
fn graphite_and_rose_have_fixed_brightness_and_distinct_surfaces() {
    let mut a = Appearance::default();
    let state = State::default();
    a.theme = "dark".into();
    let p = state.palette(&a, Some(egui::Theme::Light));
    for c in [
        p.bg, p.surface, p.sidebar, p.raised, p.button, p.border, p.text, p.muted,
    ] {
        assert_eq!(c, Color32::from_gray(c.r()));
    }
    for (name, dark, bg, side, accent) in [
        ("rose-black", true, "#130c0c", "#1a1111", "#764543"),
        ("rose-white", false, "#fff8f7", "#fff0ef", "#f3a4a1"),
    ] {
        a.theme = name.into();
        let p = state.palette(
            &a,
            Some(if dark {
                egui::Theme::Light
            } else {
                egui::Theme::Dark
            }),
        );
        assert_eq!(p.dark, dark);
        assert_eq!(p.bg, Color32::from_hex(bg).unwrap());
        assert_eq!(p.sidebar, Color32::from_hex(side).unwrap());
        assert_eq!(p.accent, Color32::from_hex(accent).unwrap());
        assert_ne!(p.accent_text(), p.accent);
    }
}

#[test]
fn light_palettes_keep_settings_rows_slightly_lighter_than_the_window() {
    let standard = Palette::standard(&Appearance::default(), false);
    for fill in [standard.bg, standard.surface, standard.raised] {
        assert!(fill.r() > fill.g() && fill.g() > fill.b());
        assert!((5..=12).contains(&(fill.r() - fill.b())));
    }
    let material = [0xe52643, 0x37b15a, 0x295eff, 0xffdd02, 0x808080]
        .map(|rgb| Pair::from_seed(Rgb::from_u32(rgb)).light);
    for palette in std::iter::once(standard).chain(material) {
        assert!(luminance(palette.surface) > luminance(palette.bg));
        let lift = luminance(palette.raised) - luminance(palette.surface);
        assert!((0.035..0.09).contains(&lift), "{palette:?}");
        for fill in [palette.bg, palette.surface, palette.raised] {
            assert!((0.72..0.91).contains(&luminance(fill)), "{fill:?}");
        }
    }
}

#[test]
fn standard_sections_stay_neutral_when_the_user_chooses_blue_accents() {
    let mut appearance = Appearance::default();
    appearance.accent_color = "#0A67EF".into();
    appearance.accent_color2 = "#86CAFF".into();
    for dark in [false, true] {
        let standard = Palette::standard(&Appearance::default(), dark);
        assert!(standard.secondary.r() > standard.secondary.b());
        if dark {
            assert_eq!(standard.raised, Color32::from_gray(standard.raised.r()));
        }
        let custom = Palette::standard(&appearance, dark);
        assert_eq!(custom.raised, standard.raised);
        assert_eq!(custom.border, standard.border);
        assert_eq!(custom.accent, Color32::from_rgb(10, 103, 239));
        assert_eq!(custom.secondary, Color32::from_rgb(134, 202, 255));
    }
}

#[test]
fn default_and_material_palettes_keep_text_and_links_legible() {
    let contrast = |a, b| {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    let standard = [false, true].map(|dark| Palette::standard(&Appearance::default(), dark));
    let material = [0xe52643, 0x37b15a, 0x295eff, 0xffdd02, 0x808080]
        .into_iter()
        .flat_map(|rgb| {
            let pair = Pair::from_seed(Rgb::from_u32(rgb));
            [pair.light, pair.dark]
        });
    for palette in standard.into_iter().chain(material) {
        for fill in [palette.bg, palette.surface, palette.raised] {
            for ink in [
                palette.text,
                palette.muted,
                palette.accent,
                palette.secondary,
            ] {
                assert!(contrast(fill, ink) >= 4.5, "{fill:?} / {ink:?}");
            }
        }
        assert!(contrast(palette.accent, palette.on_accent) >= 4.5);
    }
}

#[test]
fn material_responds_to_the_selected_mode_and_system_changes() {
    let pair = Pair::from_seed(Rgb::new(0, 164, 120));
    let mut a = Appearance::default();
    a.material_you = true;
    let mut state = State {
        dark: Some(false),
        material: Some(Ok(pair)),
    };
    assert_eq!(state.palette(&a, None), pair.light);
    state.dark = Some(true);
    assert_eq!(state.palette(&a, None), pair.dark);
    a.theme = "light".into();
    assert_eq!(state.palette(&a, None), pair.light);
    a.theme = "dark".into();
    state.dark = Some(false);
    assert_eq!(state.palette(&a, None), pair.dark);
    a.theme = "auto".into();
    state.dark = None;
    assert_eq!(state.palette(&a, Some(egui::Theme::Light)), pair.light);
    assert_eq!(state.palette(&a, Some(egui::Theme::Dark)), pair.dark);
    a.material_you = false;
    a.accent_color = "#ABCD42".into();
    assert_eq!(
        state.palette(&a, None).accent,
        Color32::from_rgb(0xab, 0xcd, 0x42)
    );
}

#[test]
fn different_images_and_atomic_replacements_change_the_same_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.png");
    let other = dir.path().join("new.png");
    let mut cache = Cache::default();
    let src = path.to_str();
    save(&path, [229, 42, 44, 255]);
    let first = cache
        .read(src, Desktop::default())
        .material
        .unwrap()
        .unwrap();
    assert!(first.light.accent.r() > first.light.accent.b());
    save(&other, [16, 32, 240, 255]);
    fs::rename(&other, &path).unwrap();
    let second = cache
        .read(src, Desktop::default())
        .material
        .unwrap()
        .unwrap();
    assert!(second.dark.accent.b() > second.dark.accent.r());
    assert_ne!(first.light.bg, second.light.bg);
    assert_ne!(first.dark.bg, second.dark.bg);
    save(&other, [110, 110, 110, 255]);
    let gray = cache
        .read(other.to_str(), Desktop::default())
        .material
        .unwrap()
        .unwrap();
    assert_eq!(gray.dark.accent.r(), gray.dark.accent.b());
}

#[test]
fn wallpaper_decoder_uses_pixels_for_each_supported_format() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::default();
    let picture = image::RgbImage::from_pixel(32, 32, image::Rgb([27, 204, 32]));
    for extension in ["png", "jpg", "webp", "bmp", "gif"] {
        let path = dir.path().join(format!("photo.{extension}"));
        picture.save(&path).unwrap();
        let desktop = Desktop {
            wallpaper: Some(path),
            dark: None,
        };
        let pair = cache.read(Some(""), desktop).material.unwrap().unwrap();
        for accent in [pair.dark.accent, pair.light.accent] {
            assert!(
                accent.g() > accent.r().max(accent.b()),
                "{extension}: {accent:?}"
            );
        }
    }
}

#[test]
fn invalid_or_missing_source_reports_an_error_for_both_modes() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::default();
    let path = dir.path().join("empty.png");
    let system = || Desktop {
        wallpaper: Some(path.clone()),
        dark: Some(true),
    };
    for _ in 0..2 {
        assert_eq!(
            cache.read(path.to_str(), system()).material,
            Some(Err(ThemeError::Image))
        );
        assert_eq!(
            cache.read(Some(""), system()).material,
            Some(Err(ThemeError::Desktop))
        );
        save(&path, [0, 0, 0, 0]);
    }
    fs::write(&path, b"wrong format").unwrap();
    assert_eq!(
        cache.read(path.to_str(), system()).material,
        Some(Err(ThemeError::Image))
    );
    assert_eq!(
        cache.read(Some(""), Desktop::default()).material,
        Some(Err(ThemeError::Desktop))
    );
    assert!(cache.read(None, system()).material.is_none());
}

#[test]
fn stale_picture_does_not_override_a_new_user_selection() {
    let (send, input) = mpsc::channel();
    let (output, receive) = mpsc::channel();
    let mut watcher = ThemeWatcher {
        state: State::default(),
        request: None,
        send,
        receive,
    };
    let mut a = Appearance::default();
    a.material_you = true;
    let ctx = Context::default();
    watcher.update(&ctx, &a);
    let (old, _) = input.recv().unwrap();
    a.material_image = "/tmp/picture".into();
    let stale = State {
        dark: Some(false),
        material: Some(Err(ThemeError::Desktop)),
    };
    output.send((old, stale)).unwrap();
    watcher.update(&ctx, &a);
    assert_eq!(watcher.error(), None);
    assert!(!watcher.validated_image(&a.material_image));
    let (fresh, _) = input.recv().unwrap();
    output
        .send((
            fresh.clone(),
            State {
                material: Some(Err(ThemeError::Image)),
                ..State::default()
            },
        ))
        .unwrap();
    watcher.update(&ctx, &a);
    assert!(!watcher.validated_image(&a.material_image));
    output
        .send((
            fresh,
            State {
                material: Some(Ok(Pair::from_seed(Rgb::new(0, 164, 120)))),
                ..State::default()
            },
        ))
        .unwrap();
    watcher.update(&ctx, &a);
    assert!(watcher.validated_image(&a.material_image));
    assert!(!watcher.validated_image("/tmp/other-picture"));
}
