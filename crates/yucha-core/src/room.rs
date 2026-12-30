// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::i18n::Catalog;
use std::collections::BTreeSet;

/// One instance per connected room. Discard it on disconnect or room change.
#[derive(Default)]
pub struct Room {
    known: Option<BTreeSet<String>>,
    all_ready: bool,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Changes {
    pub joined: Vec<String>,
    pub alone_on_entry: bool,
    pub start_playback: bool,
}

impl Changes {
    pub fn join_notice(&self, catalog: &Catalog) -> Option<String> {
        match self.joined.as_slice() {
            [] => None,
            [name] => Some(catalog.trf(50, &[name])),
            [a, b] => Some(catalog.trf(51, &[a, b])),
            names => Some(catalog.trf(52, &[&names.len().to_string()])),
        }
    }
}

impl Room {
    /// Pass the current room's participants, including the local user.
    pub fn update<'a>(
        &mut self,
        me: &str,
        people: impl IntoIterator<Item = (&'a str, bool)>,
    ) -> Changes {
        let mut current = BTreeSet::new();
        let mut ready = true;
        for (name, is_ready) in people {
            if !name.is_empty() {
                current.insert(name.to_owned());
                ready &= is_ready;
            }
        }
        ready &= !current.is_empty();
        let mut changes = Changes::default();
        let mut someone_left = false;
        match &self.known {
            Some(known) => {
                someone_left = !known.is_subset(&current);
                changes.joined = current
                    .difference(known)
                    .filter(|name| *name != me)
                    .cloned()
                    .collect();
            }
            None if current.is_empty() => return changes,
            None => changes.alone_on_entry = current.len() == 1,
        }
        // A departure can leave everyone ready, but must never trigger playback.
        changes.start_playback = !someone_left && ready && !self.all_ready;
        self.known = Some(current);
        self.all_ready = ready;
        changes
    }
}
