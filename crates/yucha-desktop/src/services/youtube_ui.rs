// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    settings::{Look, View, dropdown},
    youtube::browser::{Discovery, Session},
};
use egui::{Context, RichText, Ui, vec2};
use std::sync::mpsc;

pub(super) struct YouTube {
    saved: Option<Session>,
    scan: Option<mpsc::Receiver<Discovery>>,
    pub checking: Option<tokio::sync::oneshot::Receiver<Result<(), crate::youtube::Error>>>,
    found: Discovery,
    browser: usize,
    profile: usize,
}

impl YouTube {
    pub fn new(ctx: &Context) -> Self {
        let saved = Session::current();
        let selection = saved.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Discovery::scan(selection.as_ref()));
            ctx.request_repaint();
        });
        Self {
            saved,
            scan: Some(rx),
            checking: None,
            found: Discovery::default(),
            browser: 0,
            profile: 0,
        }
    }

    pub fn index(&self) -> (usize, usize) {
        (self.browser, self.profile)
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

    pub fn can_import(&self) -> bool {
        self.checking.is_none() && self.found.available && self.selection().is_some()
    }

    fn profile_label(view: &View<'_>, profiles: &[(String, Session)], i: usize) -> String {
        let name = &profiles[i].0;
        if name.is_empty() {
            if profiles.len() == 1 {
                view.lang.tr(9507).into_owned()
            } else {
                view.lang.trf(9508, &[&(i + 1).to_string()])
            }
        } else if profiles.iter().filter(|(n, _)| n == name).count() > 1 {
            format!("{name} · {}", i + 1)
        } else {
            name.clone()
        }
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

    pub fn show(&mut self, ui: &mut Ui, view: &View<'_>) -> bool {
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
                    return false;
                }
            };
            self.scan = None;
            if let Some((b, p)) = self.saved_position() {
                self.browser = b;
                self.profile = p;
            }
        }
        if self.checking.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr(130).as_ref());
            });
            ui.disable();
        }
        let p = view.p;
        let sources = &self.found.sources;
        if !sources.is_empty() {
            view.section(ui, 9516, |ui| {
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
                    let profiles = &sources[self.browser].profiles;
                    let labels: Vec<_> = (0..profiles.len())
                        .map(|i| Self::profile_label(view, profiles, i))
                        .collect();
                    let names: Vec<_> = labels.iter().map(String::as_str).collect();
                    if let Some(i) =
                        dropdown(ui, p, ui.scope_id().with("profile"), self.profile, &names)
                    {
                        self.profile = i;
                    }
                });
            });
            ui.label(RichText::new(tr(9514)).size(14.).color(p.muted));
        } else {
            ui.label(tr(9336).as_ref());
        }
        if !self.found.available {
            ui.label(RichText::new(tr(9337)).color(p.accent_text()));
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
                            Self::profile_label(view, &source.profiles, i)
                        ))
                        .color(p.muted),
                    );
                }
                (_, None) => {
                    ui.label(tr(9339).as_ref());
                }
            }
        }
        let (_, rect) = ui.allocate_space(vec2(176., 34.));
        ui.add_enabled_ui(self.saved.is_some(), |ui| {
            view.button(ui, rect, 9506, "", Look::Outline).clicked()
        })
        .inner
    }
}
