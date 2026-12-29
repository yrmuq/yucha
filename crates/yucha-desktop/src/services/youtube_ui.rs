// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    settings::{Look, View, dropdown},
    youtube::{
        Error, Verified,
        browser::{Discovery, Session},
    },
};
use egui::{Context, RichText, Ui, vec2};
use std::sync::mpsc;

type Check = tokio::sync::oneshot::Receiver<Result<Verified, Error>>;

pub(super) fn error_id(error: Error) -> u32 {
    match error {
        Error::Cookies => 9304,
        Error::Proxy => 9310,
        Error::Unavailable => 9347,
        Error::Timeout => 9306,
        _ => 133,
    }
}

#[derive(Default)]
pub(super) struct YouTube {
    pub(super) saved: Option<Session>,
    scan: Option<mpsc::Receiver<Discovery>>,
    picker: Option<mpsc::Receiver<Option<Session>>>,
    file: Option<Session>,
    pub checking: Option<Check>,
    pub retry: Option<String>,
    pub position: f64,
    pub media_denied: bool,
    found: Discovery,
    browser: usize,
    profile: usize,
}

impl YouTube {
    pub fn new(ctx: &Context) -> Self {
        let saved = Session::selection();
        let selection = saved.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Discovery::scan(selection.as_ref()));
            ctx.request_repaint();
        });
        Self {
            file: saved
                .as_ref()
                .filter(|s| matches!(s, Session::Imported(_)))
                .cloned(),
            saved,
            scan: Some(rx),
            ..Self::default()
        }
    }

    fn selection(&self) -> Option<&Session> {
        self.file.as_ref().or_else(|| {
            let source = self.found.sources.get(self.browser)?;
            Some(&source.profiles.get(self.profile)?.1)
        })
    }

    pub fn retry_target(&self, current: Option<&yucha_core::playlist::Entry>) -> Option<&str> {
        let item = current?;
        self.retry
            .as_deref()
            .filter(|watch| !item.guest_only && *watch == item.path)
    }

    fn browser_link(&self, watch: &str) -> String {
        if self.position.is_finite() && self.position >= 1. {
            format!("{watch}&t={}s", self.position as u64)
        } else {
            watch.to_owned()
        }
    }

    pub fn candidate(&self) -> Option<&Session> {
        if self.scan.is_some() || self.picker.is_some() || self.checking.is_some() {
            return None;
        }
        self.selection().filter(|s| s.supported())
    }

    pub fn checked(&mut self) -> Option<Result<Verified, u32>> {
        use tokio::sync::oneshot::error::TryRecvError;
        let result = match self.checking.as_mut()?.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Closed) => Err(133),
            Ok(result) => result.map_err(error_id),
        };
        self.checking = None;
        Some(result)
    }

    fn pick_file(ctx: Context, title: String) -> Option<mpsc::Receiver<Option<Session>>> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("file-dialog".into())
            .spawn(move || {
                let file = rfd::FileDialog::new()
                    .set_title(&title)
                    .add_filter(&title, &["txt"])
                    .pick_file();
                let _ = tx.send(file.map(Session::Imported));
                ctx.request_repaint();
            })
            .ok()?;
        Some(rx)
    }

    fn poll_picker(&mut self, error: &mut Option<u32>) {
        let Some(rx) = &self.picker else { return };
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => *error = Some(9346),
            Ok(None) => (),
            Ok(Some(choice)) => {
                self.file = Some(choice);
                *error = None;
            }
        }
        self.picker = None;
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

    pub fn show(&mut self, ui: &mut Ui, view: &View<'_>, error: &mut Option<u32>) -> bool {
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
        if let Some(watch) = &self.retry {
            let message = if self.media_denied { 9358 } else { 9355 };
            ui.label(RichText::new(tr(message)).color(view.p.text));
            ui.hyperlink_to(tr(9356).as_ref(), self.browser_link(watch));
        }
        self.poll_picker(error);
        if self.checking.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr(130).as_ref());
            });
        }
        if self.checking.is_some() || self.picker.is_some() {
            ui.disable();
        }
        let p = view.p;
        let sources = &self.found.sources;
        if let Some(Session::Imported(path)) = &self.file {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            ui.label(format!("{} · {name}", tr(9335)));
        } else if !sources.is_empty() {
            let before = (self.browser, self.profile);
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
            if before != (self.browser, self.profile) {
                *error = None;
            }
            if self.selection().is_some_and(|s| !s.supported()) {
                ui.label(RichText::new(tr(9337)).color(p.accent_text()));
            }
        } else {
            ui.label(tr(9336).as_ref());
        }
        ui.horizontal_wrapped(|ui| {
            let (_, rect) = ui.allocate_space(vec2(176., 34.));
            if view.button(ui, rect, 9300, "", Look::Outline).clicked() {
                self.picker = Self::pick_file(ui.ctx().clone(), tr(9300).into_owned());
                if self.picker.is_none() {
                    *error = Some(9346);
                }
            }
            if self.file.is_some() && !sources.is_empty() {
                let (_, rect) = ui.allocate_space(vec2(218., 34.));
                if view.button(ui, rect, 9334, "", Look::Outline).clicked() {
                    self.file = None;
                    *error = None;
                }
            }
        });
        ui.label(RichText::new(tr(9514)).size(14.).color(p.muted));
        if let Some(saved) = &self.saved {
            match (saved, self.saved_position()) {
                (Session::Imported(path), _) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    ui.label(RichText::new(format!("{} · {name}", tr(9340))).color(p.muted));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::browser::Source;

    #[test]
    fn file_choice_is_pending_until_that_exact_session_passes() {
        let file = Session::Imported("/example/cookies.txt".into());
        let (tx, rx) = mpsc::channel();
        let mut form = YouTube {
            picker: Some(rx),
            ..YouTube::default()
        };
        let mut error = Some(133);
        assert!(form.candidate().is_none());
        assert!(tx.send(Some(file.clone())).is_ok());
        form.poll_picker(&mut error);
        assert_eq!(error, None);
        assert!(form.candidate() == Some(&file));
        assert!(form.saved.is_none());
        let (tx, rx) = tokio::sync::oneshot::channel();
        form.checking = Some(rx);
        assert!(form.candidate().is_none());
        assert!(form.checked().is_none());
        form.file = None;
        assert!(tx.send(Ok(Verified::fixture(file.clone()))).is_ok());
        assert!(matches!(form.checked(), Some(Ok(login)) if login.session == file));
        assert!(form.checked().is_none());
    }

    #[test]
    fn only_a_prompted_video_can_retry_after_sign_in() {
        let mut queue = yucha_core::playlist::Playlist::default();
        queue.add_shared("https://youtu.be/abcdefghijk");
        let mut form = YouTube::default();
        assert!(form.retry_target(queue.current()).is_none());
        form.retry = Some(queue.current().unwrap().path.clone());
        assert!(form.retry_target(queue.current()).is_none());
        queue.select(0);
        let watch = form.retry_target(queue.current()).unwrap().to_owned();
        assert_eq!(form.browser_link(&watch), watch);
        form.position = 86.9;
        assert_eq!(form.browser_link(&watch), format!("{watch}&t=86s"));
        assert_eq!(form.retry_target(queue.current()), Some(watch.as_str()));
        queue.add(["https://youtu.be/abcdefghijl"]);
        queue.select(1);
        assert!(form.retry_target(queue.current()).is_none());
        assert!(form.retry_target(None).is_none());
    }

    #[test]
    fn cancel_preserves_profile_and_failed_checks_leave_saved_session_alone() {
        let profile = Session::Browser {
            key: "firefox",
            path: "/example/profile".into(),
        };
        let saved = Session::Imported("/example/old.txt".into());
        let (tx, rx) = mpsc::channel();
        let mut form = YouTube {
            saved: Some(saved.clone()),
            picker: Some(rx),
            ..YouTube::default()
        };
        form.found.sources.push(Source {
            name: "Firefox".into(),
            profiles: vec![(String::new(), profile.clone())],
        });
        assert!(form.candidate().is_none());
        assert!(tx.send(None).is_ok());
        form.poll_picker(&mut None);
        assert!(form.candidate() == Some(&profile));
        let (tx, rx) = tokio::sync::oneshot::channel();
        form.checking = Some(rx);
        assert!(tx.send(Err(Error::Proxy)).is_ok());
        assert!(matches!(form.checked(), Some(Err(9310))));
        assert!(form.saved == Some(saved));
    }
}
