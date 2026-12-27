// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Numeric catalog IDs are stable across installed translations and bundled fallbacks.

use std::{borrow::Cow, collections::BTreeMap, env, fs, path::Path};

const ENGLISH: &str = include_str!("../../../languages/English.ini");
const RUSSIAN: &str = include_str!("../../../languages/Russian.ini");

#[derive(Clone)]
pub struct Catalog {
    language: String,
    labels: BTreeMap<u32, Label>,
}

#[derive(Clone)]
struct Label {
    english: String,
    translated: Option<String>,
}

impl Label {
    fn new(english: &str) -> Self {
        Self {
            english: english.to_owned(),
            translated: None,
        }
    }
}

impl Catalog {
    pub fn bundled(language: &str) -> Self {
        Self::read(None, language)
    }

    pub fn load(directory: &Path, language: &str) -> Self {
        Self::read(directory.is_dir().then_some(directory), language)
    }

    fn read(directory: Option<&Path>, language: &str) -> Self {
        let requested = match language.trim() {
            "System" => system_language(),
            other => other,
        };
        let english = directory.and_then(|dir| read_file(dir, "English"));
        let mut labels: BTreeMap<_, _> = rows(english.as_deref().unwrap_or(ENGLISH))
            .map(|(id, original, _)| (id, Label::new(original)))
            .collect();
        let installed = directory
            .filter(|_| requested != "English")
            .and_then(|dir| read_file(dir, requested));
        let overlay = match requested {
            "Russian" if directory.is_none() => Some(RUSSIAN),
            _ => installed.as_deref(),
        };
        if let Some(contents) = overlay {
            for (id, original, shown) in rows(contents) {
                let label = labels.entry(id).or_insert_with(|| Label::new(original));
                label.translated = (!shown.is_empty() && same_fields(&label.english, shown))
                    .then(|| shown.to_owned());
            }
        }
        let language = if overlay.is_some() {
            requested
        } else {
            "English"
        };
        Self {
            language: language.to_owned(),
            labels,
        }
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn tr(&self, id: u32) -> Cow<'_, str> {
        self.labels.get(&id).map_or_else(
            || Cow::Owned(id.to_string()),
            |label| Cow::Borrowed(label.translated.as_deref().unwrap_or(&label.english)),
        )
    }

    /// Render positional {} fields without interpreting braces in user-provided arguments.
    pub fn trf(&self, id: u32, args: &[&str]) -> String {
        let pattern = self.tr(id);
        let mut output = String::new();
        let mut next = 0;
        let result = visit(&pattern, |part| {
            match part {
                Part::Text(text) => output.push_str(text),
                Part::Field(field) => {
                    let index = if field.is_empty() {
                        next += 1;
                        next - 1
                    } else {
                        field.parse().ok()?
                    };
                    output.push_str(args.get(index)?);
                }
            }
            Some(())
        });
        if result.is_some() {
            output
        } else {
            self.labels
                .get(&id)
                .map_or_else(|| id.to_string(), |label| label.english.clone())
        }
    }

    pub fn tr_error(&self, id: u32, args: &[&str]) -> String {
        let message = if args.is_empty() {
            self.tr(id)
        } else {
            Cow::Owned(self.trf(id, args))
        };
        format!("YUCHA-{id}: {message}")
    }
}

pub fn system_language() -> &'static str {
    let get = |key| env::var(key).ok().filter(|s| !s.is_empty());
    let language = get("LANGUAGE").unwrap_or_default();
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(get);
    locale_language(&language, locale.as_deref().unwrap_or_default())
}

fn locale_language(language: &str, locale: &str) -> &'static str {
    for name in language.split(':').chain([locale]) {
        let code = name
            .trim()
            .split(['_', '.', '@', '-'])
            .next()
            .unwrap_or_default();
        if code.eq_ignore_ascii_case("ru") {
            return "Russian";
        }
        if code.eq_ignore_ascii_case("en") {
            return "English";
        }
    }
    "English"
}

pub fn languages(directory: &Path) -> Vec<String> {
    if !directory.is_dir() {
        return vec![String::from("English"), String::from("Russian")];
    }
    let mut names = vec![String::from("English")];
    if let Ok(files) = fs::read_dir(directory) {
        for file in files.flatten() {
            if let Some(name) = file
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".ini"))
                && read_file(directory, name).is_some()
            {
                names.push(name.to_owned());
            }
        }
    }
    names.sort_by(|a, b| (a != "English", a).cmp(&(b != "English", b)));
    names.dedup();
    names
}

fn read_file(directory: &Path, name: &str) -> Option<String> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\\']) {
        return None;
    }
    let directory = directory.canonicalize().ok()?;
    let path = directory.join(format!("{name}.ini")).canonicalize().ok()?;
    if path.parent()? != directory || !path.is_file() {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn rows(contents: &str) -> impl Iterator<Item = (u32, &str, &str)> {
    contents
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let (id, text) = line.split_once('=')?;
            let (original, shown) = text.rsplit_once('=')?;
            let original = original.trim();
            if original.is_empty() {
                return None;
            }
            Some((id.trim().parse().ok()?, original, shown.trim()))
        })
}

enum Part<'a> {
    Text(&'a str),
    Field(&'a str),
}

fn visit<'a>(mut text: &'a str, mut emit: impl FnMut(Part<'a>) -> Option<()>) -> Option<()> {
    while let Some(index) = text.find(['{', '}']) {
        emit(Part::Text(&text[..index]))?;
        text = &text[index..];
        if text.starts_with("{{") || text.starts_with("}}") {
            emit(Part::Text(&text[..1]))?;
            text = &text[2..];
        } else {
            let (field, rest) = text.strip_prefix('{')?.split_once('}')?;
            if field.contains('{') {
                return None;
            }
            emit(Part::Field(field))?;
            text = rest;
        }
    }
    emit(Part::Text(text))
}

fn fields(pattern: &str) -> Option<Vec<&str>> {
    let mut keys = Vec::new();
    visit(pattern, |part| {
        if let Part::Field(key) = part {
            keys.push(key);
        }
        Some(())
    })?;
    keys.sort_unstable();
    Some(keys)
}

fn same_fields(original: &str, shown: &str) -> bool {
    fields(original).is_some_and(|expected| fields(shown).as_ref() == Some(&expected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_list_has_priority_over_locale() {
        assert_eq!(locale_language("de:ru-RU", "en_US.UTF-8"), "Russian");
        assert_eq!(locale_language("", "ru_RU.UTF-8"), "Russian");
        assert_eq!(locale_language("de", "fr_FR.UTF-8"), "English");
    }

    #[test]
    fn field_names_formats_and_counts_must_match() {
        for text in [
            "{user}",
            "{name!r}",
            "{name:>10}",
            "{name",
            "}",
            "{name} {name}",
        ] {
            assert!(!same_fields("{name}", text));
        }
        assert!(same_fields("{name}: {0:.2f}", "{0:.2f} — {name}"));
        assert!(same_fields("{{literal}} {}", "{}"));
    }

    #[test]
    fn bundled_catalogs_keep_all_ids() {
        let en: BTreeMap<_, _> = rows(ENGLISH)
            .map(|(n, original, shown)| {
                assert_eq!(original, shown);
                (n, original)
            })
            .collect();
        assert_eq!(en.len(), rows(ENGLISH).count());
        let ru: BTreeMap<_, _> = rows(RUSSIAN)
            .map(|(n, original, shown)| {
                assert!(same_fields(original, shown), "bad placeholders for {n}");
                (n, original)
            })
            .collect();
        assert_eq!(en, ru);
    }
}
