// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{Appearance, Fields, bounded};
use serde_json::{Value, json};

const RANGES: &[(&str, u16, u16, u16)] = &[
    ("bar_alpha", 90, 0, 100),
    ("panel_alpha", 90, 0, 100),
    ("osd_alpha", 90, 0, 100),
];

pub(super) fn clean(raw: &Value) -> Fields {
    let mut result = Fields::new();
    for &(key, default, min, max) in RANGES {
        if let Some(value) = raw.get(key) {
            result.insert(key.into(), bounded(Some(value), default, min, max).into());
        }
    }
    if let Some(b) = raw["panel_drag"].as_bool() {
        result.insert("panel_drag".into(), b.into());
    }
    result
}

impl Appearance {
    fn dev_defaults(&self) -> Value {
        let mut values = json!({ "panel_drag": true });
        for &(key, default, _, _) in RANGES {
            values[key] = default.into();
        }
        values
    }

    /// Return effective Dev values without writing defaults to config.json.
    pub fn dev_values(&self) -> Value {
        let mut values = self.dev_defaults();
        merge(&mut values, &self.dev);
        values
    }

    /// Apply only edited fields, removing overrides when the user restores a default.
    pub fn edit_dev(&mut self, edits: &Value) {
        let defaults = self.dev_defaults();
        let mut values = defaults.clone();
        merge(&mut values, &self.dev);
        merge(&mut values, &clean(edits));
        self.dev = differences(&values, &defaults);
    }
}

fn merge(target: &mut Value, fields: &Fields) {
    for (key, value) in fields {
        target[key] = value.clone();
    }
}

fn differences(values: &Value, defaults: &Value) -> Fields {
    let mut result = Fields::new();
    if let Some(fields) = values.as_object() {
        for (key, value) in fields {
            if value != &defaults[key] {
                result.insert(key.clone(), value.clone());
            }
        }
    }
    result
}
