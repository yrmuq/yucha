// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Keep image decoding, color quantization and desktop calls off the rendering thread.

mod colors;
mod desktop;

use std::{
    path::Path,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

use colors::{ImageCache, Pair};
use desktop::{Desktop, Reader};
use egui::Context;
use material_colors::color::Rgb;
use yucha_core::config::Appearance;

pub use colors::Palette;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeError {
    Image,
    Desktop,
}

#[derive(Clone, Eq, PartialEq)]
struct Request {
    follow_system: bool,
    image: Option<String>,
}

#[derive(Default, Debug, Clone, Copy, Eq, PartialEq)]
struct State {
    dark: Option<bool>,
    material: Option<Result<Pair, ThemeError>>,
}

impl State {
    fn palette(self, appearance: &Appearance, system: Option<egui::Theme>) -> Palette {
        let dark = match appearance.theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => self.dark.unwrap_or(system != Some(egui::Theme::Light)),
        };
        match self.material {
            Some(Ok(pair)) if appearance.material_you => {
                if dark {
                    pair.dark
                } else {
                    pair.light
                }
            }
            _ => Palette::standard(appearance, dark),
        }
    }
}

pub struct ThemeWatcher {
    request: Option<Request>,
    state: State,
    send: Sender<(Request, Context)>,
    receive: Receiver<(Request, State)>,
}

impl Default for ThemeWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ThemeWatcher {
    pub fn new() -> Self {
        let (send, input) = mpsc::channel();
        let (output, receive) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("yucha-theme".into())
            .spawn(move || run(input, output));
        Self {
            request: None,
            state: State::default(),
            send,
            receive,
        }
    }

    pub fn update(&mut self, ctx: &Context, appearance: &Appearance) -> Palette {
        let image = appearance
            .material_you
            .then_some(appearance.material_image.as_str());
        let follow_system = !matches!(appearance.theme.as_str(), "light" | "dark");
        if self
            .request
            .as_ref()
            .is_none_or(|r| r.image.as_deref() != image || r.follow_system != follow_system)
        {
            let request = Request {
                follow_system,
                image: image.map(str::to_owned),
            };
            if self
                .request
                .as_ref()
                .is_none_or(|r| r.image != request.image)
            {
                self.state.material = None;
            }
            if self.send.send((request.clone(), ctx.clone())).is_err() {
                self.state.material = image.map(|_| Err(ThemeError::Desktop));
            }
            self.request = Some(request);
        }
        // A slow decode from the previous selection must never override a newer choice.
        for (request, state) in self.receive.try_iter() {
            if Some(&request) == self.request.as_ref() {
                self.state = state;
            }
        }
        self.state.palette(appearance, ctx.system_theme())
    }

    /// Only commit a new manual source after this exact selection was decoded.
    pub fn validated_image(&self, path: &str) -> bool {
        self.request.as_ref().and_then(|r| r.image.as_deref()) == Some(path)
            && matches!(self.state.material, Some(Ok(_)))
    }

    pub fn error(&self) -> Option<ThemeError> {
        self.state.material.and_then(Result::err)
    }
}

#[derive(Default)]
struct Cache {
    images: ImageCache,
    material: Option<(Rgb, Pair)>,
}

impl Cache {
    fn read(&mut self, image: Option<&str>, desktop: Desktop) -> State {
        let material = image.map(|source| {
            let seed = if source.is_empty() {
                desktop
                    .wallpaper
                    .as_deref()
                    .and_then(|path| self.images.read(path))
                    .or(desktop.accent)
                    .ok_or(ThemeError::Desktop)?
            } else {
                self.images
                    .read(Path::new(source))
                    .ok_or(ThemeError::Image)?
            };
            if let Some((cached, pair)) = self.material
                && cached == seed
            {
                return Ok(pair);
            }
            let pair = Pair::from_seed(seed);
            self.material = Some((seed, pair));
            Ok(pair)
        });
        State {
            dark: desktop.dark,
            material,
        }
    }
}

fn run(input: Receiver<(Request, Context)>, output: Sender<(Request, State)>) {
    let mut cache = Cache::default();
    let mut reader = None;
    let mut last = None;
    let Ok((mut request, mut ctx)) = input.recv() else {
        return;
    };
    loop {
        let wallpaper = request.image.as_deref() == Some("");
        let desktop = if request.follow_system || wallpaper {
            reader.get_or_insert_with(Reader::new).read(wallpaper)
        } else {
            Desktop::default()
        };
        let state = cache.read(request.image.as_deref(), desktop);
        if last != Some(state) {
            if output.send((request.clone(), state)).is_err() {
                return;
            }
            ctx.request_repaint();
            last = Some(state);
        }
        let next = if request.follow_system || request.image.is_some() {
            match input.recv_timeout(Duration::from_secs(2)) {
                Err(RecvTimeoutError::Timeout) => continue,
                other => other.ok(),
            }
        } else {
            input.recv().ok()
        };
        let Some(command) = next else { return };
        (request, ctx) = input.try_iter().last().unwrap_or(command);
        last = None;
    }
}

#[cfg(test)]
mod tests;
