// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{Appearance, Fields, bounded, font_name, hex_color};
use serde_json::{Value, json};

const RANGES: &[(&str, u16, u16, u16)] = &[
    ("panel", 380, 240, 900),
    ("bar", 57, 36, 160),
    ("bar_alpha", 90, 0, 100),
    ("panel_alpha", 90, 0, 100),
    ("osd_alpha", 90, 0, 100),
    ("bar_inset", 30, 0, 40),
    ("settings_h", 545, 240, 900),
    ("settings_w", 580, 360, 1100),
    ("settings_pad", 23, 0, 160),
    ("settings_top", 23, 0, 160),
    ("gamma", 10, 1, 96),
    ("chat_max", 340, 0, 2160),
    ("bar_min", 500, 0, 3840),
];

const FACE: &[(&str, &str, &str)] = &[
    ("bg", "#12141A", "#F7F4EE"),
    ("field", "#1C1E26", "#FFFCF7"),
    ("border", "#34363F", "#D9D3C7"),
    ("button", "#2C303A", "#E7E1D6"),
    ("button_fg", "#F3EFE6", "#1A1A1A"),
    ("ready", "#3EAD62", "#3EAD62"),
    ("away", "#C4453C", "#C4453C"),
    ("locked", "#2A2D36", "#E4E0D8"),
];

const BUTTONS: [&str; 6] = ["play", "ready", "volume", "tracks", "chat", "room"];

fn shades(row: &Value) -> Fields {
    let mut result = Fields::new();
    for shade in ["dark", "light"] {
        if let Some(color) = row[shade].as_str().and_then(hex_color) {
            result.insert(shade.into(), color.into());
        }
    }
    result
}

pub(super) fn clean(raw: &Value) -> Fields {
    let mut result = Fields::new();
    for &(key, default, min, max) in RANGES {
        if let Some(value) = raw.get(key) {
            result.insert(key.into(), bounded(Some(value), default, min, max).into());
        }
    }
    for key in [
        "slider_numbers",
        "bold_names",
        "panel_center",
        "panel_drag",
        "chapters",
    ] {
        if let Some(b) = raw[key].as_bool() {
            result.insert(key.into(), b.into());
        }
    }
    for key in ["ui", "alfa", "titles", "osd", "sub"] {
        let row = &raw[key];
        let mut fields = shades(row);
        if let Some(value) = row.get("size") {
            fields.insert("size".into(), bounded(Some(value), 13, 1, 96).into());
        }
        if let Some(b) = row["bold"].as_bool() {
            fields.insert("bold".into(), b.into());
        }
        if let Some(name) = row["family"].as_str() {
            fields.insert("family".into(), font_name(name).into());
        }
        if !fields.is_empty() {
            result.insert(key.into(), fields.into());
        }
    }
    let mut face = Fields::new();
    for &(key, _, _) in FACE {
        let row = shades(&raw["face"][key]);
        if !row.is_empty() {
            face.insert(key.into(), row.into());
        }
    }
    if !face.is_empty() {
        result.insert("face".into(), face.into());
    }
    let mut buttons = Fields::new();
    for key in BUTTONS {
        if let Some(b) = raw["bar_buttons"][key].as_bool() {
            buttons.insert(key.into(), b.into());
        }
    }
    if !buttons.is_empty() {
        result.insert("bar_buttons".into(), buttons.into());
    }
    result
}

impl Appearance {
    fn dev_defaults(&self, system_font: &str) -> Value {
        let mut values = json!({
            "panel_center": true, "panel_drag": true, "chapters": false,
            "slider_numbers": false, "bold_names": false,
            "sub": { "size": self.sub_font_size, "family": self.sub_font, "bold": false,
                     "dark": self.sub_color, "light": self.sub_color },
        });
        for &(key, default, _, _) in RANGES {
            values[key] = default.into();
        }
        values["panel"] = self.panel_width.into();
        for &(key, dark, light) in FACE {
            values["face"][key] = json!({ "dark": dark, "light": light });
        }
        for key in BUTTONS {
            values["bar_buttons"][key] = true.into();
        }
        let family = font_name(system_font);
        for (key, size) in [
            ("ui", self.ui_font_size),
            ("alfa", 10),
            ("titles", 11),
            ("osd", self.chat_font_size),
        ] {
            values[key] = json!({
                "size": size, "family": family, "bold": key == "titles",
                "dark": "#F3EFE6", "light": "#1A1A1A"
            });
        }
        values
    }

    /// The rendered form inherits font and panel settings without writing them to config.json.
    pub fn dev_values(&self, system_font: &str) -> Value {
        let mut values = self.dev_defaults(system_font);
        merge(&mut values, &self.dev);
        values
    }

    /// Apply only edited fields, removing overrides when the user restores a default.
    pub fn edit_dev(&mut self, system_font: &str, edits: &Value) {
        let defaults = self.dev_defaults(system_font);
        let mut values = defaults.clone();
        merge(&mut values, &self.dev);
        merge(&mut values, &clean(edits));
        self.dev = differences(&values, &defaults);
    }
}

fn merge(target: &mut Value, fields: &Fields) {
    for (key, value) in fields {
        if let Some(branch) = value.as_object() {
            merge(&mut target[key], branch);
        } else {
            target[key] = value.clone();
        }
    }
}

fn differences(values: &Value, defaults: &Value) -> Fields {
    let mut result = Fields::new();
    if let Some(fields) = values.as_object() {
        for (key, value) in fields {
            if value != &defaults[key] {
                let item = if value.is_object() {
                    differences(value, &defaults[key]).into()
                } else {
                    value.clone()
                };
                result.insert(key.clone(), item);
            }
        }
    }
    result
}
