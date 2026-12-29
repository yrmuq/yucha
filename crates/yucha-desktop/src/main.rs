// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

#![deny(unsafe_code)]

mod bar;
mod chrome;
mod corners;
mod desktop;
mod diagnostics;
mod drop_files;
mod engine;
mod fit;
mod icons;
mod instance;
mod join;
mod motion;
mod network;
mod overlay;
mod palette;
#[allow(unsafe_code)]
mod playback;
mod room;
mod services;
mod settings;
mod sidebar;
mod tracks;
mod videos;
mod volume;
mod wayland_icon;
mod youtube;

use egui::{Context, Key, Ui, ViewportCommand};
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use syncplay_client::{Command, Event, Playback};
use yucha_core::{
    config::{Channel, ConfigStore, Settings},
    i18n::Catalog,
    player::{Action, Key as Shortcut, Shortcuts, clock},
    playlist::{Playlist, video_url},
};

use palette::{ThemeError, ThemeWatcher};
use playback::Player;
use room::Session;
use settings::{Dialog, DialogAction};

const CHANNEL: Channel = if cfg!(feature = "stable") {
    Channel::Stable
} else {
    Channel::Dev
};
const VERSION: &str = env!("CARGO_PKG_VERSION");
const APP_ID: &str = if cfg!(feature = "stable") {
    "org.yqhome.yucha"
} else {
    "org.yqhome.yucha.Devel"
};
const ICON: &[u8] = include_bytes!("../../../assets/icon.png");

fn main() -> std::process::ExitCode {
    let lang = Catalog::bundled("System");
    let mut args = std::env::args_os().skip(1).peekable();
    if let Some(first) = args.peek() {
        if first == "--version" {
            println!("{} {VERSION}", CHANNEL.display_name());
            return std::process::ExitCode::SUCCESS;
        }
        if first == "--yt-dlp-version" {
            return if youtube::show_tool_versions() {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::FAILURE
            };
        }
        if first == "--self-test" {
            return if CHANNEL.config_dir().is_ok()
                && CHANNEL.runtime_dir().is_ok()
                && Player::new(&Context::default()).available()
            {
                std::process::ExitCode::SUCCESS
            } else {
                eprintln!("YUCHA-9106 — {}", lang.tr(9106));
                std::process::ExitCode::FAILURE
            };
        }
    }
    let separate = args.peek().is_some_and(|s| s == "--window");
    if separate {
        args.next();
    }
    let files = instance::inputs(args);
    let primary = match instance::Instance::start(separate, &files) {
        Ok(Some(instance)) => instance,
        Ok(None) => return std::process::ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("YUCHA-205 — {}", lang.tr(205));
            return std::process::ExitCode::FAILURE;
        }
    };
    let Ok(store) = ConfigStore::for_channel(CHANNEL) else {
        eprintln!("YUCHA-9122 — {}", lang.tr(9122));
        return std::process::ExitCode::FAILURE;
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(CHANNEL.display_name())
        .with_app_id(wayland_icon::app_id())
        .with_inner_size([1440., 900.])
        .with_min_inner_size([640., 400.])
        .with_transparent(true)
        .with_decorations(false);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        CHANNEL.display_name(),
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, store, primary, files)))),
    );
    if result.is_err() {
        eprintln!("YUCHA-9134 — {}", lang.tr(9134));
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Logs,
    Media,
    Image,
}

struct Picker {
    kind: Pick,
    result: mpsc::Receiver<Vec<PathBuf>>,
}

struct App {
    motion: motion::Motion,
    desktop: desktop::Desktop,
    diagnostics: diagnostics::Diagnostics,
    video: videos::Video,
    services: services::Services,
    instance: instance::Instance,
    drops: drop_files::Drops,
    store: ConfigStore,
    lang: Catalog,
    language: String,
    theme: ThemeWatcher,
    dialog: Dialog,
    session: Session,
    joining: join::Joining,
    player: Player,
    fit_on_load: bool,
    queue: Playlist,
    logo: egui::TextureHandle,
    picker: Option<Picker>,
    panel: bool,
    panel_width: f32,
    popup: bar::Control,
    quick: bool,
    chat: String,
    pip: bool,
    last_move: Instant,
    last_sample: Instant,
    eof: bool,
    shown_theme: Option<palette::Palette>,
}

impl App {
    fn new(
        cc: &eframe::CreationContext<'_>,
        store: ConfigStore,
        instance: instance::Instance,
        files: Vec<PathBuf>,
    ) -> Self {
        let ctx = &cc.egui_ctx;
        sidebar::install_fonts(ctx);
        let a = &store.data().appearance;
        let icon = image::load_from_memory(ICON)
            .expect("bundled icon")
            .thumbnail(128, 128)
            .into_rgba8();
        if let Some(window) = cc.winit_window() {
            let _ = wayland_icon::set(window, &icon);
        }
        let texture = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width() as usize, icon.height() as usize],
            icon.as_raw(),
        );
        let logo = ctx.load_texture("yucha", texture, Default::default());
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("about-logo"), logo.id()));
        let mut diagnostics = diagnostics::Diagnostics::default();
        diagnostics.enable(a.debug_mode);
        let mut app = Self {
            diagnostics,
            motion: motion::Motion::default(),
            desktop: desktop::Desktop::default(),
            video: videos::Video::new(ctx),
            services: services::Services::new(),
            instance,
            drops: drop_files::Drops::default(),
            language: a.language.clone(),
            lang: Catalog::bundled(&a.language),
            panel_width: a.panel_width.into(),
            dialog: Dialog::default(),
            theme: ThemeWatcher::new(),
            player: Player::new(ctx),
            fit_on_load: false,
            session: Session::default(),
            joining: join::Joining::default(),
            queue: Playlist::default(),
            store,
            logo,
            picker: None,
            chat: String::new(),
            panel: false,
            popup: bar::Control::None,
            quick: false,
            pip: false,
            last_move: Instant::now(),
            last_sample: Instant::now(),
            eof: false,
            shown_theme: None,
        };
        if app.store.data().connection.configured() {
            app.connect();
        }
        app.diagnostics.youtube(app.video.resolver.trace());
        app.add_files(files);
        app
    }
    fn add_files(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let files: Vec<_> = files
            .into_iter()
            .filter(|p| p.is_file() || p.to_str().and_then(video_url).is_some())
            .filter_map(|p| p.into_os_string().into_string().ok())
            .collect();
        if files.is_empty() {
            self.session.warn(&self.lang, 9107);
            return;
        }
        let first = self.queue.entries().len();
        let action = self.queue.add(files);
        for item in &self.queue.entries()[first..] {
            self.video.resolver.enqueue(&item.path);
        }
        if let Some(action) = action {
            self.apply(action);
        }
        self.video.check_next = Instant::now();
    }
    fn choose(&mut self, ctx: &Context, image: bool) {
        self.pick(ctx, if image { Pick::Image } else { Pick::Media });
    }
    fn pick(&mut self, ctx: &Context, kind: Pick) {
        if self.picker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let title = self
            .lang
            .tr(match kind {
                Pick::Image => 9102,
                Pick::Media => 9135,
                Pick::Logs => 198,
            })
            .into_owned();
        let ctx = ctx.clone();
        let result = std::thread::Builder::new()
            .name("file-dialog".into())
            .spawn(move || {
                let dialog = rfd::FileDialog::new().set_title(&title);
                let files = if kind == Pick::Logs {
                    dialog.pick_folder().into_iter().collect()
                } else if kind == Pick::Image {
                    dialog
                        .add_filter(&title, &["png", "jpg", "jpeg", "webp", "bmp", "gif"])
                        .pick_file()
                        .into_iter()
                        .collect()
                } else {
                    dialog.pick_files().unwrap_or_default()
                };
                let _ = tx.send(files);
                ctx.request_repaint();
            });
        if result.is_ok() {
            self.picker = Some(Picker { kind, result: rx });
        } else {
            self.session.warn(&self.lang, 9132);
        }
    }
    fn file_events(&mut self, ctx: &Context, frame: &eframe::Frame) {
        let mut image = self.dialog.theme_open();
        let mut files = match self.drops.poll(ctx, frame, image) {
            _ if self.modal_open() && !image => Vec::new(),
            Ok(files) => files,
            Err(message) => {
                self.session.warn(&self.lang, message);
                Vec::new()
            }
        };
        if let Some(picker) = &self.picker {
            match picker.result.try_recv() {
                Ok(picked) => {
                    let kind = picker.kind;
                    self.picker = None;
                    if kind == Pick::Logs {
                        if let Some(dir) = picked.first()
                            && self.store.data().appearance.debug_mode
                        {
                            let text = match self.diagnostics.export(dir) {
                                Ok(file) => self.lang.trf(199, &[&file.to_string_lossy()]),
                                Err(_) => format!("{} (YUCHA-200)", self.lang.tr(9518)),
                            };
                            self.services.message(text);
                        }
                        return;
                    }
                    files = picked;
                    image = kind == Pick::Image;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.session.warn(&self.lang, 9132);
                    self.picker = None;
                }
                _ => {}
            }
        }
        if image {
            if let Some(path) = files.first().and_then(|p| p.to_str()) {
                self.dialog.image_chosen(path.to_owned())
            }
        } else {
            self.add_files(files)
        }
    }

    fn media(&self) -> Option<syncplay_client::Media> {
        if !self.player.loaded {
            return None;
        }
        if self.is_youtube() {
            return self
                .queue
                .room_media(0, self.player.duration, self.video.height);
        }
        let size = std::fs::metadata(&self.queue.current()?.path).ok()?.len();
        self.queue.room_media(size, self.player.duration, 0)
    }
    fn connect(&mut self) {
        self.session = Session::default();
        self.chat.clear();
        if self.services.starting(true) {
            self.services.connect_after_start = true;
            return;
        }
        let Ok(proxy) = self.services.proxy(true) else {
            self.session.warn(&self.lang, 9124);
            return;
        };
        self.session.connect(self.store.data(), proxy, &self.lang);
        self.session.send(Command::Media(self.media()), &self.lang);
    }
    fn apply(&mut self, action: Action) {
        if matches!(action, Action::Load { .. } | Action::Stop) {
            self.session.send(Command::Media(None), &self.lang);
            self.fit_on_load = matches!(action, Action::Load { .. });
            self.eof = false;
            self.services.video_after_start = None;
            self.video.clear();
            if let Action::Load {
                ref path, paused, ..
            } = action
                && video_url(path).is_some()
            {
                let _ = self.player.apply(&Action::Stop);
                self.resolve_video(self.store.data().appearance.youtube_quality, paused);
                return;
            }
        }
        if let Err(e) = self.player.apply(&action) {
            if matches!(action, Action::Load { .. }) {
                let _ = self.player.apply(&Action::Stop);
            }
            self.player_error(e);
        }
    }
    fn player_error(&mut self, e: playback::Error) {
        let code = match e {
            playback::Error::Unavailable => 9106,
            playback::Error::InvalidFile | playback::Error::Playback => 9107,
            playback::Error::Command => 9108,
        };
        self.diagnostics.record("player error", Some(code));
        if code != 9108 {
            self.queue.load_failed();
            self.session.send(Command::Media(None), &self.lang);
        }
        self.session.warn(&self.lang, code);
    }
    fn local(&mut self, action: Action, ctx: &Context) {
        let name = if self.session.connected {
            self.session.name.clone()
        } else {
            String::new()
        };
        match action {
            Action::EnterChat => {
                if self.session.connected {
                    self.quick = true;
                    self.popup = bar::Control::None;
                } else {
                    self.dialog.room(self.store.data());
                }
            }
            Action::SetReady(ready) => self.session.send(Command::Ready(ready), &self.lang),
            Action::TogglePip => self.pip = !self.pip,
            Action::CycleRepeat => {
                self.queue.cycle_repeat();
            }
            Action::TogglePause if self.video_busy() && !self.player.loaded => {}
            Action::TogglePause if !self.player.loaded && !self.eof && self.is_youtube() => {
                self.resolve_video(self.store.data().appearance.youtube_quality, false)
            }
            Action::TogglePause if !self.player.loaded && !self.eof => self.choose(ctx, false),
            Action::TogglePause if self.eof => {
                self.eof = false;
                self.apply(Action::Restart);
                self.session.send(Command::Seek(0.), &self.lang);
                self.session.send(Command::Pause(false), &self.lang);
            }
            Action::TogglePause => {
                let paused = !self.player.paused;
                if self.session.connected {
                    self.session.send(Command::Pause(paused), &self.lang);
                } else {
                    self.apply(Action::SetPaused(paused));
                }
                self.session
                    .playback_note(&name, paused, self.player.position, &self.lang);
            }
            Action::SeekRelative(v) => {
                self.local(Action::SeekAbsolute(self.player.position + v), ctx)
            }
            Action::SeekAbsolute(v) if self.player.loaded => {
                let destination = v.clamp(0., self.player.duration.max(0.));
                self.session.say(
                    &name,
                    format!("{} → {}", clock(self.player.position), clock(destination)),
                    "seek",
                );
                self.eof = false;
                if self.session.connected {
                    self.session.send(Command::Seek(destination), &self.lang);
                } else {
                    self.apply(Action::SeekAbsolute(destination));
                }
            }
            Action::VolumeStep(step) => self.change_volume(self.player.volume + f64::from(step)),
            other => self.apply(other),
        }
    }
    fn volume(&mut self, value: f64) {
        let max = self.store.data().appearance.volume_ceiling();
        if let Err(e) = self.player.set_volume(value.clamp(0., f64::from(max))) {
            self.player_error(e);
        }
    }
    fn events(&mut self, ctx: &Context) {
        if let Some(files) = self.instance.receive(ctx) {
            self.add_files(files);
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        self.poll_video(ctx);
        for event in self.player.poll(ctx, ctx.content_rect().size()) {
            let ended = match event {
                playback::Event::Failed(e) => {
                    self.player_error(e);
                    continue;
                }
                playback::Event::Loaded => {
                    self.backup_loaded();
                    self.restore_caption();
                    self.diagnostics.record("media loaded", None);
                    self.session.send(Command::Media(self.media()), &self.lang);
                    if let Err(e) = self.player.subtitles(&self.store.data().appearance) {
                        self.player_error(e);
                    }
                    false
                }
                playback::Event::Ended => {
                    self.diagnostics.record("media ended", None);
                    true
                }
            };
            self.eof = ended;
            if let Some(item) = self.queue.current() {
                let path = item.path.clone();
                if let Some(action) = self.queue.observe(
                    &path,
                    self.player.duration,
                    ended,
                    self.store.data().appearance.autoplay_next,
                ) {
                    self.apply(action);
                }
            }
        }
        if self.video.waiting_for_frame && self.player.loaded && self.player.frame().is_some() {
            self.video.waiting_for_frame = false;
            self.diagnostics.record("YouTube first frame", None);
        }
        if self.fit_on_load
            && self.player.loaded
            && let Some(aspect) = self.player.display_aspect()
        {
            self.fit_on_load = false;
            if !self.pip {
                fit::apply(ctx, aspect);
            }
        }
        self.desktop
            .playing(self.player.loaded && !self.player.paused && !self.eof);
        if self.session.client.is_none() {
            return;
        }
        for _ in 0..64 {
            let Some(event) = self.session.client.as_ref().and_then(|c| c.try_recv().ok()) else {
                break;
            };
            self.diagnostics.room(&event);
            self.observe_join(&event);
            if let Event::Chat { ref user, ref text } = event
                && user != &self.session.name
                && !ctx.input(|i| i.focused)
            {
                self.desktop.notify(user, text);
            }
            match event {
                Event::Player(_) => {
                    if self.player.loaded
                        && let Some(action) = self.queue.room_action(&event)
                    {
                        self.apply(action);
                    }
                }
                Event::Nudge(user) => {
                    let body = self.lang.tr(9501).into_owned();
                    self.desktop.attention(&user, &body);
                    self.session.say(&user, body, "info");
                }
                Event::Shared { ref user, ref url } => {
                    if video_url(url).is_some() {
                        self.session
                            .say("", self.lang.trf(202, &[user, url]), "info");
                        if let Some(action) = self.queue.room_action(&event) {
                            self.apply(action);
                        }
                    }
                }
                Event::ShareResult { url, sent } => {
                    if sent {
                        self.session.say("", self.lang.trf(203, &[&url]), "info");
                    } else {
                        self.session.warn(&self.lang, 204);
                    }
                }
                _ => self.session.changed(event, &self.lang),
            }
        }
        if self.session.connected
            && self.player.loaded
            && self.last_sample.elapsed() >= Duration::from_millis(250)
        {
            self.last_sample = Instant::now();
            let sample = Playback {
                position: self.player.position,
                paused: self.player.paused,
            };
            self.session.send(Command::Playback(sample), &self.lang);
        }
        ctx.request_repaint_after(Duration::from_millis(80));
    }

    fn keys(&mut self, ctx: &Context) {
        if self.modal_open() {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.quick {
                self.quick = false;
            } else if self.popup != bar::Control::None {
                self.popup = bar::Control::None;
            } else if self.pip {
                self.pip = false;
            } else if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            } else {
                self.panel = false;
            }
            return;
        }
        if ctx.text_edit_focused() || self.quick {
            return;
        }
        let key_events = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } => Some((physical_key.unwrap_or(*key), *repeat, *modifiers)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        for (k, repeat, mods) in key_events {
            self.last_move = Instant::now();
            if mods.command {
                match k {
                    Key::O => self.choose(ctx, false),
                    Key::L => self.add_link(),
                    Key::Comma | Key::T => self.dialog.open(self.store.data(), k == Key::T),
                    _ => {}
                }
                continue;
            }
            let key = match k {
                Key::Space => Shortcut::Space,
                Key::Enter => Shortcut::Enter,
                Key::ArrowUp => Shortcut::Up,
                Key::ArrowDown => Shortcut::Down,
                Key::ArrowLeft => Shortcut::Left,
                Key::ArrowRight => Shortcut::Right,
                Key::P => Shortcut::P,
                Key::R => Shortcut::R,
                Key::M => Shortcut::M,
                Key::F11 => {
                    chrome::fullscreen(ctx);
                    continue;
                }
                _ => continue,
            };
            let shortcuts = Shortcuts {
                connected: self.session.connected,
                ready: self.session.ready(),
                ..Default::default()
            };
            if let Some(action) = shortcuts.press(key, repeat) {
                self.local(action, ctx);
            }
        }
    }

    fn save_settings(&mut self, mut data: Settings) {
        let previous = &self.store.data().appearance;
        let a = &mut data.appearance;
        if !a.material_image.is_empty()
            && a.material_image != previous.material_image
            && !self.theme.validated_image(&a.material_image)
        {
            if a.material_you {
                self.dialog.retry(data, false);
                return;
            }
            a.material_image.clone_from(&previous.material_image);
        }
        if self.store.save(&data).is_err() {
            self.dialog.retry(data, true);
            return;
        }
        self.session
            .send(Command::Update(data.sync_options()), &self.lang);
        self.panel_width = data.appearance.panel_width.into();
        if self.player.loaded
            && let Err(e) = self.player.subtitles(&data.appearance)
        {
            self.player_error(e);
        }
        if self.player.volume > data.appearance.volume_ceiling().into() {
            self.volume(self.player.volume);
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.; 4]
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.diagnostics
            .enable(self.store.data().appearance.debug_mode);
        self.diagnostics.youtube(self.video.resolver.trace());
        self.file_events(&ctx, frame);
        self.events(&ctx);
        self.poll_join(&ctx);
        self.keys(&ctx);
        let a = &self
            .dialog
            .draft()
            .unwrap_or_else(|| self.store.data())
            .appearance;
        if self.language != a.language {
            self.language.clone_from(&a.language);
            self.lang = Catalog::bundled(&a.language);
        }
        let colors = self.theme.update(&ctx, a);
        if self.shown_theme != Some(colors) {
            self.shown_theme = Some(colors);
            chrome::visuals(&ctx, colors);
        }
        self.window(ui, colors);
        let error = self.theme.error().map(|e| {
            let code = match e {
                ThemeError::Image => 9103,
                ThemeError::Desktop => 9104,
            };
            format!("{} (YUCHA-{code})", self.lang.tr(code))
        });
        match self.dialog.show(
            &ctx,
            &colors,
            &self.lang,
            error.as_deref(),
            &self.session,
            self.joining.is_open(),
        ) {
            Some(DialogAction::Logs) => {
                if self.store.data().appearance.debug_mode {
                    self.pick(&ctx, Pick::Logs);
                } else {
                    self.services.message(self.lang.tr(9517).into_owned());
                }
            }
            Some(DialogAction::PickImage) => self.choose(&ctx, true),
            Some(DialogAction::Save(draft)) => self.save_settings(*draft),
            Some(DialogAction::Room(choice)) => self.room_choice(choice),
            Some(DialogAction::Proxy) => self.services.open_proxy(),
            Some(DialogAction::Youtube) => self.services.open_youtube(&ctx),
            Some(DialogAction::Update) => self.services.update(&ctx),
            Some(DialogAction::ResetDev) => {
                if self.store.reset_dev().is_err() {
                    self.dialog.retry(self.store.data().clone(), true);
                }
            }
            Some(DialogAction::Reset) => {
                if self.store.reset_general().is_err() {
                    self.dialog.retry(self.store.data().clone(), true);
                } else {
                    self.panel_width = self.store.data().appearance.panel_width.into();
                }
            }
            None => {}
        }
        self.service_dialogs(&ctx);
        self.room_editor(&ctx, colors);
    }
}
