// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, FullOutput, PointerButton, Pos2, RawInput, Shape};

fn frame(
    dialog: &mut Dialog,
    ctx: &Context,
    events: Vec<Event>,
) -> (FullOutput, Option<DialogAction>) {
    settings_frame(dialog, ctx, events, None)
}

fn settings_frame(
    dialog: &mut Dialog,
    ctx: &Context,
    events: Vec<Event>,
    mut editor: Option<&mut rooms::Editor>,
) -> (FullOutput, Option<DialogAction>) {
    let palette = Palette {
        bg: Color32::BLACK,
        surface: Color32::DARK_GRAY,
        raised: Color32::GRAY,
        border: Color32::GRAY,
        text: Color32::WHITE,
        muted: Color32::LIGHT_GRAY,
        accent: Color32::GOLD,
        on_accent: Color32::BLACK,
        secondary: Color32::LIGHT_BLUE,
        dark: true,
    };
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
            editor.show(ctx, &palette, &lang, false, true);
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

fn click(dialog: &mut Dialog, ctx: &Context, label: &str) -> Option<DialogAction> {
    let (screen, _) = frame(dialog, ctx, vec![]);
    let pos = screen
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing control {label}"));
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(dialog, ctx, vec![Event::PointerMoved(pos), button(true)]);
    frame(dialog, ctx, vec![button(false)]).1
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
