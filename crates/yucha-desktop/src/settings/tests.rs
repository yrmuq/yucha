// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, FullOutput, Key, PointerButton, Pos2, RawInput, Shape};

fn frame(
    dialog: &mut Dialog,
    ctx: &Context,
    events: Vec<Event>,
) -> (FullOutput, Option<DialogAction>) {
    settings_frame(dialog, ctx, events, None)
}

fn test_palette() -> Palette {
    Palette {
        bg: Color32::BLACK,
        sidebar: Color32::DARK_GRAY,
        button: Color32::GRAY,
        surface: Color32::DARK_GRAY,
        raised: Color32::GRAY,
        border: Color32::GRAY,
        text: Color32::WHITE,
        muted: Color32::LIGHT_GRAY,
        accent: Color32::GOLD,
        on_accent: Color32::BLACK,
        secondary: Color32::LIGHT_BLUE,
        dark: true,
        rose: false,
    }
}

fn settings_frame(
    dialog: &mut Dialog,
    ctx: &Context,
    events: Vec<Event>,
    mut editor: Option<&mut rooms::Editor>,
) -> (FullOutput, Option<DialogAction>) {
    let palette = test_palette();
    let lang = Catalog::bundled("Russian");
    let mut action = None;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(870.0, 820.0))),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_pass(input, |ctx| {
        action = dialog.show(
            ctx,
            &palette,
            &lang,
            None,
            &crate::room::Session::default(),
            editor.is_some(),
        );
        if let Some(editor) = editor.as_deref_mut() {
            editor.show(
                ctx,
                &palette,
                &lang,
                false,
                true,
                &Bounce::new(ctx, egui::Id::unique("room-editor"), true),
            );
        }
    });
    output.textures_delta.clear();
    (output, action)
}

#[test]
fn reopening_room_editor_keeps_it_above_settings_and_preserves_the_preview() {
    let ctx = Context::default();
    let mut dialog = Dialog::default();
    let mut saved = Settings::default();
    dialog.open(&saved, true);
    frame(&mut dialog, &ctx, vec![]);
    click(&mut dialog, &ctx, "Material You");
    click(&mut dialog, &ctx, "Комната");
    settle(&mut dialog, &ctx);
    for _ in 0..3 {
        assert!(matches!(
            click(&mut dialog, &ctx, "Настроить комнату"),
            Some(DialogAction::Room(rooms::Choice::Edit(None)))
        ));
        let mut editor = rooms::Editor::new(&saved, None);
        for _ in 0..3 {
            settings_frame(&mut dialog, &ctx, vec![], Some(&mut editor));
        }
        let layer = ctx.memory(|m| m.top_modal_layer()).unwrap();
        assert_eq!(layer.id, egui::Id::unique("room-editor"));
        assert_eq!(ctx.layer_id_at(ctx.content_rect().center()), Some(layer));
        frame(&mut dialog, &ctx, vec![]);
    }
    saved.connection.host = "localhost".to_owned();
    saved.connection.room = "Cinema".to_owned();
    saved.connection.name = "Yura".to_owned();
    dialog.rooms_saved(&saved);
    let draft = dialog.draft().unwrap();
    assert!(draft.appearance.material_you);
    assert_eq!(draft.rooms().count(), 1);
    assert!(!saved.appearance.material_you);
}

fn settle(dialog: &mut Dialog, ctx: &Context) {
    for _ in 0..60 {
        frame(dialog, ctx, vec![]);
        if dialog.slide.is_none() {
            return;
        }
    }
    panic!("page transition did not finish")
}

fn center(screen: &FullOutput, label: &str) -> Pos2 {
    screen
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing control {label}"))
}

fn click(dialog: &mut Dialog, ctx: &Context, label: &str) -> Option<DialogAction> {
    let (screen, _) = frame(dialog, ctx, vec![]);
    let pos = center(&screen, label);
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(dialog, ctx, vec![Event::PointerMoved(pos), button(true)]);
    frame(dialog, ctx, vec![button(false)]).1
}

fn press(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }
}

#[test]
fn switch_outlines_keyboard_focus_but_not_hover_and_responds_to_space() {
    let ctx = Context::default();
    let mut value = false;
    let mut render = |events| {
        let mut output = ctx.run_ui(
            RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                ui.set_width(270.);
                toggle(ui, &test_palette(), "Material You", &mut value);
            },
        );
        output.textures_delta.clear();
        let outlined = output.shapes.iter().any(|s| {
            matches!(&s.shape, Shape::Rect(r) if r.stroke.color == Color32::GOLD && r.stroke.width > 0.)
        });
        (value, outlined)
    };
    render(vec![]);
    let hover = Event::PointerMoved(egui::pos2(248., 15.));
    assert_eq!(render(vec![hover]), (false, false));
    assert_eq!(render(vec![press(Key::Tab)]), (false, true));
    assert_eq!(render(vec![press(Key::Space)]), (true, true));
}

#[test]
fn settings_controls_share_the_field_color_and_align_neighboring_labels() {
    let ctx = Context::default();
    ctx.set_pixels_per_point(1.7);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    crate::sidebar::install_fonts(&ctx);
    let mut dialog = Dialog::default();
    let mut settings = Settings::default();
    settings.appearance.language = "Russian".into();
    settings.connection.host = "localhost".into();
    settings.connection.name = "Лена".into();
    settings.connection.room = "Кино".into();
    let mut session = crate::room::Session::default();
    session.connected = true;
    let palette = test_palette();
    let lang = Catalog::bundled("Russian");
    dialog.open(&settings, false);
    let check = |dialog: &mut Dialog, labels: &[&str]| {
        settle(dialog, &ctx);
        let mut screen = ctx.run_pass(Default::default(), |ctx| {
            dialog.show(ctx, &palette, &lang, None, &session, false);
        });
        screen.textures_delta.clear();
        for &label in labels {
            let at = center(&screen, label);
            assert!(
                screen.shapes.iter().any(|s| {
                    matches!(&s.shape, Shape::Rect(r) if r.rect.contains(at)
                    && r.rect.height() < 50. && r.fill == palette.bg)
                }),
                "Missing field background for {label}"
            );
        }
        screen
    };
    let general = check(
        &mut dialog,
        &["Русский", "Слева", "Вертикальная", "100 %", "Отмена"],
    );
    assert_eq!(center(&general, "Слева").y, center(&general, "Справа").y);
    click(&mut dialog, &ctx, "Тема");
    check(&mut dialog, &["Rose Black"]);
    click(&mut dialog, &ctx, "Комната");
    check(&mut dialog, &["Настроить", "Отключиться"]);
}

#[test]
fn language_popup_selects_with_the_mouse_and_the_keyboard() {
    let ctx = Context::default();
    let mut dialog = Dialog::default();
    let mut original = Settings::default();
    original.appearance.language = "Russian".to_owned();
    dialog.open(&original, false);
    frame(&mut dialog, &ctx, vec![]);
    click(&mut dialog, &ctx, "Русский");
    frame(&mut dialog, &ctx, vec![]);
    click(&mut dialog, &ctx, "English");
    assert_eq!(dialog.draft().unwrap().appearance.language, "English");
    click(&mut dialog, &ctx, "English");
    frame(&mut dialog, &ctx, vec![press(Key::ArrowUp)]);
    frame(&mut dialog, &ctx, vec![press(Key::Enter)]);
    assert_eq!(dialog.draft().unwrap().appearance.language, "Russian");
}

#[test]
fn quick_page_changes_keep_the_header_and_footer_still() {
    let ctx = Context::default();
    let mut dialog = Dialog::default();
    dialog.open(&Settings::default(), false);
    frame(&mut dialog, &ctx, vec![]);
    let (start, _) = frame(&mut dialog, &ctx, vec![]);
    for (label, tab) in [
        ("Тема", Tab::Theme),
        ("О программе", Tab::About),
        ("Комната", Tab::Room),
    ] {
        click(&mut dialog, &ctx, label);
        assert_eq!(dialog.tab, tab);
        assert!(dialog.slide.is_some());
        let (moving, _) = frame(&mut dialog, &ctx, vec![]);
        for fixed in ["Настройки", "Отмена", "ОК"] {
            assert_eq!(center(&moving, fixed), center(&start, fixed));
        }
    }
    settle(&mut dialog, &ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    click(&mut dialog, &ctx, "Тема");
    assert_eq!(dialog.tab, Tab::Theme);
    assert!(dialog.slide.is_none());
    click(&mut dialog, &ctx, "Material You");
    assert!(dialog.draft().unwrap().appearance.material_you);
}

#[test]
fn settings_bounce_and_fade_as_one_panel_over_a_fixed_backdrop() {
    let ctx = Context::default();
    ctx.all_styles_mut(|style| style.animation_time = 0.14);
    let mut dialog = Dialog::default();
    frame(&mut dialog, &ctx, vec![]);
    dialog.open(&Settings::default(), true);
    let sample = |output: &FullOutput| {
        let title = output
            .shapes
            .iter()
            .find(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Настройки"))
            .unwrap();
        let transform = title.transform_after_tessellation;
        let middle = ctx.content_rect().center();
        assert!((transform * middle).distance(middle) < 0.1);
        assert!(output.shapes.iter().any(|s| {
            matches!(&s.shape, Shape::Rect(r) if r.rect == ctx.content_rect() && r.fill.a() > 0)
                && s.transform_after_tessellation == egui::emath::TSTransform::IDENTITY
        }));
        let fill = output
            .shapes
            .iter()
            .find_map(|s| {
                let frame = match &s.shape {
                    Shape::Vec(group) => group.last(),
                    shape => Some(shape),
                };
                match frame {
                    Some(Shape::Rect(r))
                        if r.rect.width() > 720.
                            && r.rect != ctx.content_rect()
                            && s.transform_after_tessellation == transform =>
                    {
                        Some(r.fill)
                    }
                    _ => None,
                }
            })
            .expect("scaled dialog frame");
        if transform.scaling >= 1. {
            assert_eq!(fill, test_palette().surface);
        }
        (transform.scaling, fill.a())
    };
    let opening: Vec<_> = (0..28)
        .map(|_| sample(&frame(&mut dialog, &ctx, vec![]).0))
        .collect();
    assert!(opening[0].0 < 1. && opening.iter().any(|v| v.0 > 1.));
    assert!(opening[0].1 < 80);
    assert!(opening.windows(2).all(|p| p[0].1 <= p[1].1));
    assert_eq!(opening.last(), Some(&(1., 255)));
    click(&mut dialog, &ctx, "Отмена");
    assert!(dialog.draft().is_none() && dialog.visible());
    let mut closing = Vec::new();
    for _ in 0..28 {
        let (screen, _) = frame(&mut dialog, &ctx, vec![]);
        if !dialog.visible() {
            break;
        }
        closing.push(sample(&screen));
    }
    assert!(closing.iter().any(|v| v.0 > 1.) && closing.last().unwrap().0 < 1.);
    assert!(closing.windows(2).all(|p| p[0].1 >= p[1].1));
    assert!(closing.last().unwrap().1 < 80);
    assert!(!dialog.visible());
}

#[test]
fn only_the_free_header_starts_a_window_drag() {
    for (label, draggable) in [("Настройки", true), ("Тема", false), ("Отмена", false)]
    {
        let ctx = Context::default();
        let mut dialog = Dialog::default();
        dialog.open(&Settings::default(), false);
        frame(&mut dialog, &ctx, vec![]);
        let (screen, _) = frame(&mut dialog, &ctx, vec![]);
        let pos = center(&screen, label);
        let press = Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        };
        let (down, _) = frame(&mut dialog, &ctx, vec![Event::PointerMoved(pos), press]);
        let (moved, _) = frame(
            &mut dialog,
            &ctx,
            vec![Event::PointerMoved(pos + vec2(14., 0.))],
        );
        let drag = [&down, &moved].iter().any(|out| {
            out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::StartDrag))
        });
        assert_eq!(drag, draggable, "{label}");
        if draggable {
            // The compositor can consume the release. A second press must work.
            assert_eq!(ctx.dragged_id(), None);
        }
    }
}

#[test]
fn material_source_and_brightness_remain_independent_until_saved() {
    let ctx = Context::default();
    let mut dialog = Dialog::default();
    let saved = Settings::default();
    assert!(!saved.appearance.material_you);
    dialog.open(&saved, true);
    frame(&mut dialog, &ctx, vec![]);
    click(&mut dialog, &ctx, "Material You");
    assert!(dialog.draft().unwrap().appearance.material_you);
    assert!(matches!(
        click(&mut dialog, &ctx, "Выбрать картинку…"),
        Some(DialogAction::PickImage)
    ));
    dialog.image_chosen("/tmp/фон.png".to_owned());
    click(&mut dialog, &ctx, "Material You");
    assert!(!dialog.draft().unwrap().appearance.material_you);
    click(&mut dialog, &ctx, "Material You");
    for (label, mode) in [
        ("Тёмная", "dark"),
        ("Светлая", "light"),
        ("Rose Black", "rose-black"),
        ("Rose White", "rose-white"),
        ("Системный", "auto"),
    ] {
        click(&mut dialog, &ctx, label);
        let a = &dialog.draft().unwrap().appearance;
        assert_eq!(a.theme, mode);
        assert!(a.material_you);
        assert_eq!(a.material_image, "/tmp/фон.png");
    }
    let Some(DialogAction::Save(changed)) = click(&mut dialog, &ctx, "ОК") else {
        panic!()
    };
    assert!(saved.appearance.material_image.is_empty());
    assert!(!dialog.theme_open());
    dialog.open(&changed, true);
    click(&mut dialog, &ctx, "Обои рабочего стола");
    assert!(dialog.draft().unwrap().appearance.material_image.is_empty());
    click(&mut dialog, &ctx, "Отмена");
    assert!(dialog.draft().is_none());
    assert_eq!(changed.appearance.material_image, "/tmp/фон.png");
    dialog.room(&changed);
    dialog.image_chosen("/tmp/late.png".to_owned());
    assert_eq!(
        dialog.draft().unwrap().appearance.material_image,
        "/tmp/фон.png"
    );
}

#[test]
fn five_clicks_on_about_logo_toggle_dev_tab() {
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let tex = ctx.load_texture(
        "test-logo",
        egui::ColorImage::filled([32, 32], Color32::WHITE),
        Default::default(),
    );
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("about-logo"), tex.id()));
    let mut dialog = Dialog::default();
    dialog.open(&Settings::default(), false);
    frame(&mut dialog, &ctx, vec![]);
    click(&mut dialog, &ctx, "О программе");
    settle(&mut dialog, &ctx);
    let (screen, _) = frame(&mut dialog, &ctx, vec![]);
    let logo_pos = screen
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r) if r.fill_texture_id() == tex.id() => Some(r.rect.center()),
            Shape::Mesh(m) if m.texture_id == tex.id() => Some(m.calc_bounds().center()),
            _ => None,
        })
        .expect("About logo");
    let click_logo = |dialog: &mut Dialog| {
        let button = |pressed| Event::PointerButton {
            pos: logo_pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(
            dialog,
            &ctx,
            vec![Event::PointerMoved(logo_pos), button(true)],
        );
        frame(dialog, &ctx, vec![button(false)]).1
    };
    for _ in 0..4 {
        assert!(click_logo(&mut dialog).is_none());
        assert!(!dialog.draft().unwrap().appearance.dev_tab);
    }
    assert!(matches!(
        click_logo(&mut dialog),
        Some(DialogAction::DevTab(true))
    ));
    assert!(dialog.draft().unwrap().appearance.dev_tab);
    assert_eq!(dialog.tab, Tab::Dev);

    click(&mut dialog, &ctx, "О программе");
    settle(&mut dialog, &ctx);
    for _ in 0..4 {
        assert!(click_logo(&mut dialog).is_none());
    }
    assert!(matches!(
        click_logo(&mut dialog),
        Some(DialogAction::DevTab(false))
    ));
    assert!(!dialog.draft().unwrap().appearance.dev_tab);
    assert_eq!(dialog.tab, Tab::About);
}
