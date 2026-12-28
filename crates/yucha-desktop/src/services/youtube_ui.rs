// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    settings::{Look, View, dropdown},
    youtube::browser::{Discovery, Session},
};
use egui::{Context, RichText, Ui, vec2};
use std::{path::Path, sync::mpsc};

pub(super) struct YouTube {
    saved: Option<Session>,
    scan: Option<mpsc::Receiver<Discovery>>,
    found: Discovery,
    browser: usize,
    profile: usize,
}

impl YouTube {
    pub fn new(ctx: &Context, image: Option<&Path>) -> Self {
        let saved = Session::current();
        let selection = saved.clone();
        let ctx = ctx.clone();
        let image = image.map(Path::to_owned);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Discovery::scan(selection.as_ref(), image.as_deref()));
            ctx.request_repaint();
        });
        Self {
            saved,
            scan: Some(rx),
            found: Discovery::default(),
            browser: 0,
            profile: 0,
        }
    }

    pub fn selection(&self) -> Option<&Session> {
        Some(
            &self
                .found
                .sources
                .get(self.browser)?
                .profiles
                .get(self.profile)?
                .1,
        )
    }

    fn saved_position(&self) -> Option<(usize, usize)> {
        let saved = self.saved.as_ref()?;
        self.found.sources.iter().enumerate().find_map(|(i, s)| {
            s.profiles
                .iter()
                .position(|(_, p)| p == saved)
                .map(|p| (i, p))
        })
    }

    pub fn show(&mut self, ui: &mut Ui, view: &View<'_>, pick: &mut bool, remove: &mut bool) {
        ui.spacing_mut().item_spacing.y = 10.;
        let tr = |id| view.lang.tr(id);
        if let Some(rx) = &self.scan {
            self.found = match rx.try_recv() {
                Ok(found) => found,
                Err(mpsc::TryRecvError::Disconnected) => Discovery::default(),
                Err(mpsc::TryRecvError::Empty) => {
                    ui.set_min_height(210.);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr(9338).as_ref());
                    });
                    return;
                }
            };
            self.scan = None;
            if !self.found.image_selected
                && let Some((b, p)) = self.saved_position()
            {
                self.browser = b;
                self.profile = p;
            }
        }
        let p = view.p;
        let sources = &self.found.sources;
        if !sources.is_empty() {
            view.section(ui, 9335, |ui| {
                view.row(ui, 125, 320., |ui| {
                    let names: Vec<_> = sources.iter().map(|s| s.name.as_str()).collect();
                    if let Some(i) =
                        dropdown(ui, p, ui.scope_id().with("browser"), self.browser, &names)
                        && i != self.browser
                    {
                        self.browser = i;
                        self.profile = 0;
                    }
                });
                view.row(ui, 9333, 320., |ui| {
                    let names: Vec<_> = sources[self.browser]
                        .profiles
                        .iter()
                        .map(|(n, _)| n.as_str())
                        .collect();
                    if let Some(i) =
                        dropdown(ui, p, ui.scope_id().with("profile"), self.profile, &names)
                    {
                        self.profile = i;
                    }
                });
            });
            ui.label(RichText::new(tr(9334)).size(14.).color(p.muted));
        } else {
            ui.label(tr(9336).as_ref());
        }
        if self.found.image_missing {
            ui.label(tr(9342).as_ref());
        }
        if !self.found.available {
            ui.label(RichText::new(tr(9337)).color(p.accent));
        }
        if let Some(saved) = &self.saved {
            match (saved, self.saved_position()) {
                (Session::Imported(_), _) => {
                    ui.label(tr(9340).as_ref());
                }
                (_, Some((b, i))) => {
                    let source = &sources[b];
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {}",
                            tr(9343),
                            source.name,
                            source.profiles[i].0
                        ))
                        .color(p.muted),
                    );
                }
                (_, None) => {
                    ui.label(tr(9339).as_ref());
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            let (_, rect) = ui.allocate_space(vec2(190., 34.));
            *pick = view
                .button(ui, rect, 9341, "folder", Look::Outline)
                .clicked();
            if self.saved.is_some() {
                let (_, rect) = ui.allocate_space(vec2(152., 34.));
                *remove = view.button(ui, rect, 134, "", Look::Flat).clicked();
            }
        });
    }
}
