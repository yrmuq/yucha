// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use tempfile::tempdir;
use yucha_core::config::{
    Appearance, Channel, ConfigStore, Settings, font_name, hex_color, port_number,
};
use yucha_core::i18n::{Catalog, languages};

#[test]
fn existing_config_round_trips_and_keeps_private_permissions() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let previous = json!({
        "connection": {"host":"syncplay.pl", "name":"Игрок", "password":" padded ", "room":"Кино", "port":"8999"},
        "appearance": {"chatFontSize":18, "language":"Russian", "youtubeQuality":1440, "mainPanel":"left",
                       "accentColor2":"#ABCDEF", "fastforwardOnDesync":false, "slowOnDesync":false,
                       "devTab":true, "dev":{"alfa":{"size":18}, "panel_drag":false}, "future": {"key":1}},
        "extension": [1,2,3]
    });
    fs::write(&path, previous.to_string()).unwrap();
    let mut store = ConfigStore::open(&path).unwrap();
    assert!(store.data().connection.configured());
    assert_eq!(store.data().connection.port, 8999);
    assert_eq!(store.data().connection.password, " padded ");
    let mut draft = store.data().clone();
    draft.appearance.theme = "light".into();
    store.save(&draft).unwrap();
    let loaded = ConfigStore::open(&path).unwrap();
    assert!(loaded.data() == &draft);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let bytes = fs::read(&path).unwrap();
    assert!(bytes.ends_with(b"\n"));
    let written: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(written["extension"], previous["extension"]);
    for (key, value) in previous["appearance"].as_object().unwrap() {
        assert_eq!(written["appearance"][key], *value, "{key}");
    }
    assert_eq!(written["connection"]["port"], 8999);
}

#[test]
fn rose_modes_and_debug_round_trip_and_dev_reset_keeps_the_theme() {
    for name in ["rose-black", "rose-white"] {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut store = ConfigStore::open(&path).unwrap();
        let mut draft = store.data().clone();
        draft.appearance.debug_mode = true;
        draft.appearance.theme = name.into();
        store.save(&draft).unwrap();
        let mut loaded = ConfigStore::open(&path).unwrap();
        assert!(loaded.data().appearance.debug_mode);
        loaded.reset_dev().unwrap();
        assert!(!loaded.data().appearance.debug_mode);
        assert_eq!(loaded.data().appearance.theme, name);
    }
}

#[test]
fn malformed_fields_do_not_discard_valid_neighbors() {
    let payload = json!({
        "connection": {"name":false, "port":65536, "host":"localhost"},
        "appearance": {"theme":"blue", "uiFontSize":"bad", "chatFontSize":99, "subFontSize":1,
            "subFont":"  DejaVu   Sans ", "mainPanel":"center", "style":"custom", "chatColor":"#a47b10",
            "youtubeQuality":"1080", "volumeMax":158, "autoplayNext":"yes", "checkUpdates":0,
            "dev":{"bar":500, "settings_w":"bad", "panel_alpha":-2, "gamma":900, "bar_min":9000,
                "panel_center":true, "panel_drag":"false", "chat_max":9000,
                "alfa":{"size":900, "family":"  Demo Sans  ", "dark":"invalid"},
                "sub":"bad", "face":{"bg":[]}, "bar_buttons":{"volume":false, "tracks":"false"}}}
    });
    let config = Settings::from_json(payload.to_string().as_bytes()).unwrap();
    assert!(!config.connection.configured());
    assert_eq!(config.connection.port, 8999);
    let a = config.appearance;
    assert_eq!(
        (a.ui_font_size, a.chat_font_size, a.sub_font_size),
        (13, 20, 52)
    );
    assert_eq!(a.sub_font, "DejaVu Sans");
    assert_eq!(a.chat_color, "#A47B10");
    assert_eq!(a.theme, "dark");
    assert_eq!(a.style, "modern");
    assert_eq!(a.main_panel, "right");
    assert_eq!(a.youtube_quality, 720);
    assert_eq!(a.volume_ceiling(), 155);
    assert!(a.autoplay_next && !a.check_updates);
    assert_eq!(
        serde_json::to_value(a).unwrap()["dev"],
        json!({
            "bar":160, "settings_w":580, "panel_alpha":0, "gamma":96, "bar_min":3840,
            "chat_max":2160, "panel_center":true, "alfa":{"size":96, "family":"Demo Sans"},
            "bar_buttons":{"volume":false}
        })
    );
}

#[test]
fn dev_edits_are_sparse_and_inherit_regular_preferences() {
    let mut look = Appearance::default();
    look.ui_font_size = 16;
    look.sub_color = "#89ABCD".into();
    let seed = look.dev_values("Demo Sans");
    assert_eq!(seed["ui"]["size"], 16);
    assert_eq!(seed["sub"]["dark"], "#89ABCD");
    look.edit_dev("Demo Sans", &seed);
    assert_eq!(serde_json::to_value(&look).unwrap()["dev"], json!({}));
    let patch = json!({"gamma":18, "alfa":{"bold":true}, "face":{"border":{"dark":"#123456"}}});
    look.edit_dev("Demo Sans", &patch);
    assert_eq!(serde_json::to_value(&look).unwrap()["dev"], patch);
    look.edit_dev("Demo Sans", &json!({"gamma":10}));
    let saved = serde_json::to_value(&look).unwrap();
    assert!(saved["dev"].get("gamma").is_none());
    assert_eq!(saved["dev"]["alfa"]["bold"], true);
    assert_eq!(
        look.dev_values("Demo Sans")["face"]["border"]["light"],
        "#D9D3C7"
    );
}

#[test]
fn resets_commit_immediately_without_writing_dialog_previews_or_erasing_room_login() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut store = ConfigStore::open(&path).unwrap();
    let mut draft = store.data().clone();
    draft.connection.host = "host".into();
    draft.connection.password = " password ".into();
    draft.appearance.dev_tab = true;
    draft.appearance.slow_on_desync = false;
    draft.appearance.fastforward_on_desync = false;
    draft.appearance.ui_font_size = 16;
    draft.appearance.edit_dev("Sans", &json!({"gamma": 18}));
    store.save(&draft).unwrap();
    draft.connection.host = "unsaved".into();
    draft.appearance.ui_font_size = 15;
    store.reset_dev().unwrap();
    drop(draft);
    let restarted = ConfigStore::open(&path).unwrap();
    assert_eq!(restarted.data().connection.host, "host");
    let look = &restarted.data().appearance;
    assert!(look.dev_tab && look.fastforward_on_desync && look.slow_on_desync);
    assert_eq!(look.ui_font_size, 16);
    assert_eq!(serde_json::to_value(look).unwrap()["dev"], json!({}));
    store.reset_general().unwrap();
    let reset = ConfigStore::open(path).unwrap();
    assert!(reset.data().appearance == Appearance::default());
    assert!(reset.data().connection == restarted.data().connection);
}

#[test]
fn unreadable_config_and_failed_saves_never_replace_existing_data() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(&path, "{broken").unwrap();
    assert!(ConfigStore::open(&path).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{broken");
    fs::remove_file(&path).unwrap();
    let mut store = ConfigStore::open(&path).unwrap();
    let mut draft = store.data().clone();
    draft.appearance.theme = "light".to_owned();
    fs::create_dir(&path).unwrap();
    assert!(store.save(&draft).is_err());
    assert_eq!(store.data().appearance.theme, "auto");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let link = dir.path().join("link.json");
    symlink(&path, &link).unwrap();
    assert!(ConfigStore::open(link).is_err());
}

#[test]
fn channels_defaults_and_validation() {
    assert_eq!(Channel::Stable.display_name(), "yucha");
    assert_eq!(Channel::Dev.display_name(), "yucha dev");
    assert_ne!(Channel::Stable.profile(), Channel::Dev.profile());
    assert_eq!(port_number(" 8999 "), Some(8999));
    for invalid in ["", "a", "0", "65536", "-1"] {
        assert_eq!(port_number(invalid), None);
    }
    assert_eq!(hex_color("#a1b2c3").as_deref(), Some("#A1B2C3"));
    assert_eq!(hex_color("#ABC"), None);
    assert_eq!(font_name(&"Я".repeat(81)), "sans-serif");
}

#[test]
fn installed_catalogs_validate_placeholders_bom_and_paths() {
    let dir = tempdir().unwrap();
    let folder = dir.path().join("languages");
    fs::create_dir(&folder).unwrap();
    fs::write(
        folder.join("English.ini"),
        "\u{feff}1 = Users = Users\n14 = Track {} = Track {}\n15 = Menu = Menu\n",
    )
    .unwrap();
    fs::write(folder.join("Demo.ini"), "\u{feff}1 = Users = People\n 3 = Chat = Chat\n2 = A = B = Playlist\n14 = Track {} = Track\n15 = Menu = \n").unwrap();
    let outside = dir.path().join("outside.ini");
    fs::write(&outside, "1 = Users = outside").unwrap();
    symlink(&outside, folder.join("Escape.ini")).unwrap();
    let names = languages(&folder);
    assert_eq!(names, ["English", "Demo"]);
    let c = Catalog::load(&folder, "Demo");
    assert_eq!(c.language(), "Demo");
    assert_eq!(c.tr(1), "People");
    assert_eq!(c.tr(2), "Playlist");
    assert_eq!(c.tr(3), "Chat");
    assert_eq!(c.tr(15), "Menu");
    assert_eq!(c.trf(14, &["4"]), "Track 4");
    assert_eq!(c.tr(99), "99");
    for name in ["../outside", "..\\outside", "Escape", "Missing", "Russian"] {
        assert_eq!(Catalog::load(&folder, name).tr(1), "Users");
    }
    let ru = Catalog::bundled("Russian");
    assert_eq!(ru.tr(1), "Пользователи");
    assert_eq!(ru.trf(14, &[]), "Track {}");
    assert_eq!(
        ru.tr_error(173, &["{arg}"]),
        "YUCHA-173: Не удалось загрузить видео с YouTube: {arg}"
    );
}

#[test]
fn material_you_is_independent_of_brightness_and_does_not_replace_manual_colors() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(
        &path,
        br##"{"appearance":{"theme":"auto","accentColor":"#147ABC"}}"##,
    )
    .unwrap();
    let mut store = ConfigStore::open(&path).unwrap();
    let mut draft = store.data().clone();
    assert!(!draft.appearance.material_you);
    assert!(draft.appearance.material_image.is_empty());
    draft.appearance.material_you = true;
    draft.appearance.material_image = "/Картинки/Вода и лёд.webp".to_owned();
    for mode in ["auto", "dark", "light"] {
        draft.appearance.theme = mode.to_owned();
        store.save(&draft).unwrap();
        let other = ConfigStore::open(&path).unwrap();
        assert!(other.data().appearance == draft.appearance);
        assert_eq!(other.data().appearance.accent_color, "#147ABC");
    }
    store.reset_dev().unwrap();
    assert!(store.data().appearance.material_you);
    store.reset_general().unwrap();
    assert!(!store.data().appearance.material_you);
    assert!(store.data().appearance.material_image.is_empty());
}
