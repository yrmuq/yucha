// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

#![deny(unsafe_code)]

mod bar;
mod chrome;
mod corners;
mod desktop;
mod diagnostics;
mod drop_files;
mod fit;
mod icons;
mod instance;
mod join;
mod motion;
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
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use syncplay_client::{Command, Event, Playback, PlayerAction};
use yucha_core::{
    config::{Channel, ConfigStore, Settings},
    i18n::Catalog,
    player::{Action, Shortcuts, clock},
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
        if first == "--self-test" {
            return if CHANNEL.config_dir().is_ok()
                && CHANNEL.runtime_dir().is_ok()
                && CHANNEL.cache_dir().is_ok()
                && youtube::self_test()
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

#[derive(Clone, PartialEq)]
enum Pick {
    Logs,
    Media,
    Image,
    DropFolder(Vec<String>),
    DropFiles,
}

struct Picker {
    kind: Pick,
    result: mpsc::Receiver<Vec<PathBuf>>,
}

struct AutoPip {
    seen_away: bool,
    restore_maximized: bool,
    restore_fullscreen: bool,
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
    pending_drop_folders: VecDeque<(PathBuf, Vec<String>)>,
    pending_drop_choose: bool,
    last_drop_dir: Option<PathBuf>,
    panel: bool,
    panel_width: f32,
    panel_height: f32,
    popup: bar::Control,
    quick: bool,
    quick_chat: String,
    quick_timer: Option<Instant>,
    chat: String,
    pending_local_pause: Option<bool>,
    pip: bool,
    auto_pip: Option<AutoPip>,
    reminimize_for_pip: bool,
    pip_state: Arc<Mutex<chrome::PipState>>,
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
        let lang = Catalog::bundled(&a.language);
        let pip_state = Arc::new(Mutex::new(chrome::PipState::new(lang.clone())));
        let mut app = Self {
            diagnostics,
            motion: motion::Motion::default(),
            desktop: desktop::Desktop::default(),
            video: videos::Video::new(ctx),
            services: services::Services::new(),
            instance,
            drops: drop_files::Drops::default(),
            language: a.language.clone(),
            lang,
            panel_width: a.panel_width.into(),
            panel_height: a.panel_height.into(),
            dialog: Dialog::default(),
            theme: ThemeWatcher::new(),
            player: Player::new_gl(ctx, cc.gl.as_ref(), cc.get_proc_address.clone()),
            fit_on_load: false,
            session: Session::default(),
            joining: join::Joining::default(),
            queue: Playlist::default(),
            store,
            logo,
            picker: None,
            pending_drop_folders: VecDeque::new(),
            pending_drop_choose: false,
            last_drop_dir: None,
            chat: String::new(),
            quick_chat: String::new(),
            quick_timer: None,
            pending_local_pause: None,
            panel: false,
            popup: bar::Control::None,
            quick: false,
            pip: false,
            auto_pip: None,
            reminimize_for_pip: false,
            pip_state,
            last_move: Instant::now(),
            last_sample: Instant::now(),
            eof: false,
            shown_theme: None,
        };
        if app.store.data().connection.configured() {
            app.connect();
        }
        app.diagnostics.record(
            if app.player.is_opengl() {
                "player OpenGL"
            } else if app.player.available() {
                "player software"
            } else {
                "player unavailable"
            },
            None,
        );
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
        self.pick(ctx, if image { Pick::Image } else { Pick::Media }, None);
    }
    fn pick(&mut self, ctx: &Context, kind: Pick, initial_dir: Option<PathBuf>) {
        if self.picker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let title = match &kind {
            Pick::Image => self.lang.tr(9102).into_owned(),
            Pick::Media => self.lang.tr(9135).into_owned(),
            Pick::Logs => self.lang.tr(198).into_owned(),
            Pick::DropFolder(_) => {
                let label = initial_dir
                    .as_ref()
                    .and_then(|d| d.file_name().or(Some(d.as_os_str())))
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.lang.trf(169, &[&label])
            }
            Pick::DropFiles => self.lang.tr(170).into_owned(),
        };
        let is_folder = matches!(kind, Pick::Logs | Pick::DropFolder(_));
        let is_image = kind == Pick::Image;
        let ctx = ctx.clone();
        let result = std::thread::Builder::new()
            .name("file-dialog".into())
            .spawn(move || {
                let mut dialog = rfd::FileDialog::new().set_title(&title);
                if let Some(dir) = initial_dir {
                    dialog = dialog.set_directory(dir);
                }
                let files = if is_folder {
                    dialog.pick_folder().into_iter().collect()
                } else if is_image {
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
    fn pump_drop_fallback(&mut self, ctx: &Context) {
        if self.picker.is_some() {
            return;
        }
        if let Some((folder, names)) = self.pending_drop_folders.pop_front() {
            self.pick(ctx, Pick::DropFolder(names), Some(folder));
        } else if std::mem::take(&mut self.pending_drop_choose) {
            let dir = self.last_drop_dir.take();
            self.pick(ctx, Pick::DropFiles, dir);
        }
    }
    fn file_events(&mut self, ctx: &Context, frame: &eframe::Frame) {
        let mut image = self.dialog.theme_open();
        let mut files = match self.drops.poll(ctx, frame, image) {
            _ if self.modal_open() && !image => Vec::new(),
            Ok(batch) => {
                if !image {
                    if !batch.sandbox_folders.is_empty() {
                        self.pending_drop_folders.extend(batch.sandbox_folders);
                    }
                    if batch.choose_files {
                        self.pending_drop_choose = true;
                    }
                }
                batch.files
            }
            Err(message) => {
                self.session.warn(&self.lang, message);
                Vec::new()
            }
        };
        if let Some(picker) = &self.picker {
            match picker.result.try_recv() {
                Ok(picked) => {
                    let kind = picker.kind.clone();
                    self.picker = None;
                    match kind {
                        Pick::Logs => {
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
                        Pick::DropFolder(names) => {
                            if let Some(dir) = picked.first() {
                                self.last_drop_dir = Some(dir.clone());
                                let mut resolved = Vec::new();
                                for name in names {
                                    let path = dir.join(&name);
                                    if path.is_file() {
                                        resolved.push(path);
                                    } else {
                                        self.pending_drop_choose = true;
                                    }
                                }
                                files.extend(resolved);
                            }
                            image = false;
                        }
                        Pick::DropFiles => {
                            let accessible: Vec<_> =
                                picked.iter().filter(|p| p.is_file()).cloned().collect();
                            if accessible.len() != picked.len() {
                                self.session.warn(&self.lang, 172);
                            }
                            files.extend(accessible);
                            image = false;
                        }
                        Pick::Image => {
                            files = picked;
                            image = true;
                        }
                        Pick::Media => {
                            files = picked;
                            image = false;
                        }
                    }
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
            self.add_files(files);
            self.pump_drop_fallback(ctx);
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
        self.pending_local_pause = None;
        self.session.connect(self.store.data(), None, &self.lang);
        self.session.send(Command::Media(self.media()), &self.lang);
    }
    fn apply(&mut self, action: Action) {
        if matches!(action, Action::Load { .. } | Action::Stop) {
            self.session.send(Command::Media(None), &self.lang);
            self.fit_on_load = matches!(action, Action::Load { .. });
            self.eof = false;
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
    pub(crate) fn has_media(&self) -> bool {
        self.player.loaded || self.player.has_frame() || self.video_busy()
    }
    pub(crate) fn enter_pip(&mut self, auto: bool, ctx: &Context) {
        if self.pip || !self.has_media() {
            return;
        }
        self.pip = true;
        self.panel = false;
        self.popup = bar::Control::None;
        self.quick = false;
        self.quick_timer = None;
        self.player.set_pip_active(true);
        if auto {
            let (maximized, fullscreen) = ctx.input(|i| {
                let v = i.viewport();
                (v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false))
            });
            self.auto_pip = Some(AutoPip {
                seen_away: false,
                restore_maximized: maximized,
                restore_fullscreen: fullscreen,
            });
            self.reminimize_for_pip = true;
        } else {
            self.auto_pip = None;
        }
        if let Ok(mut state) = self.pip_state.lock() {
            state.reset_interaction();
        }
        self.sync_pip();
        ctx.request_repaint();
    }
    pub(crate) fn leave_pip(&mut self, ctx: &Context) {
        if !self.pip {
            return;
        }
        self.pip = false;
        self.reminimize_for_pip = false;
        self.last_move = Instant::now();
        self.player.set_pip_active(false);
        if let Ok(mut state) = self.pip_state.lock() {
            state.reset_interaction();
        }
        ctx.send_viewport_cmd_to(chrome::pip_viewport_id(), ViewportCommand::Close);
        if let Some(auto) = self.auto_pip.take() {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            if auto.restore_fullscreen {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
            } else if auto.restore_maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }
    pub(crate) fn sync_pip(&mut self) {
        if !self.pip {
            return;
        }
        let Ok(mut state) = self.pip_state.lock() else {
            return;
        };
        state.target = self.player.paint_target();
        if self.shown_theme.is_some() {
            state.palette = self.shown_theme;
        }
        state.lang = self.lang.clone();
        state.chapters = self.player.chapters().to_vec();
        state.buffered = self.player.buffered_ranges().to_vec();
        state.is_youtube = self.is_youtube();
        state.position = self.player.display_position();
        state.position_at = Instant::now();
        state.duration = self.player.duration;
        state.speed = self.player.speed;
        state.buffering = self.player.is_buffering();
        state.paused = self.player.paused;
        state.muted = self.player.muted;
        state.volume = self.player.volume;
        state.volume_max = f64::from(self.store.data().appearance.volume_ceiling());
        state.volume_overlay = self.store.data().appearance.volume_overlay.clone();
        state.connected = self.session.connected;
        state.ready = self.session.ready();
    }
    fn drain_pip_events(&mut self, ctx: &Context) {
        let events = if let Ok(mut state) = self.pip_state.lock() {
            std::mem::take(&mut state.events)
        } else {
            return;
        };
        for event in events {
            match event {
                chrome::PipEvent::Action(action) => self.local(action, ctx),
                chrome::PipEvent::SetVolume(value) => self.change_volume(value),
                chrome::PipEvent::SendChat(msg) => {
                    if self.session.connected {
                        self.session.send(Command::Chat(msg), &self.lang);
                    } else {
                        self.session.warn(&self.lang, 9109);
                    }
                }
                chrome::PipEvent::DisconnectedChat => {
                    self.session.warn(&self.lang, 9109);
                }
                chrome::PipEvent::QuickClosed => {}
                chrome::PipEvent::Exit => {
                    self.leave_pip(ctx);
                    break;
                }
            }
        }
    }
    fn update_auto_pip(&mut self, ctx: &Context) {
        let (minimized, focused) = ctx.input(|i| (i.viewport().minimized, i.focused));
        if !self.pip {
            if minimized == Some(true) && self.has_media() {
                self.enter_pip(true, ctx);
                // Temporarily un-minimize for one pass so App::ui spawns the deferred PiP viewport.
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            }
            return;
        }
        if self.reminimize_for_pip {
            return;
        }
        if let Some(auto) = &mut self.auto_pip {
            if minimized == Some(true) || !focused {
                auto.seen_away = true;
            } else if auto.seen_away && (focused || minimized == Some(false)) {
                self.leave_pip(ctx);
            }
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
                self.quick = true;
                self.quick_timer = Some(Instant::now());
                self.popup = bar::Control::None;
            }
            Action::SetReady(ready) => self.session.send(Command::Ready(ready), &self.lang),
            Action::TogglePip => {
                if self.pip {
                    self.leave_pip(ctx);
                } else {
                    self.enter_pip(false, ctx);
                }
            }
            Action::CycleRepeat => {
                self.queue.cycle_repeat();
            }
            Action::TogglePause if self.video_busy() && !self.player.loaded => {}
            Action::TogglePause if !self.player.loaded && !self.eof && self.is_youtube() => {
                self.resolve_video(self.store.data().appearance.youtube_quality, false)
            }
            Action::TogglePause if !self.player.loaded && !self.eof => {}
            Action::TogglePause if self.eof && self.queue.entries().len() == 1 => {
                self.eof = false;
                self.apply(Action::Restart);
                if self.session.connected {
                    self.session.send(Command::Seek(0.), &self.lang);
                    self.session.send(Command::Pause(false), &self.lang);
                }
            }
            Action::TogglePause => {
                let paused = !self.player.paused;
                if self.session.connected {
                    self.pending_local_pause = Some(paused);
                    self.session.send(Command::Pause(paused), &self.lang);
                } else {
                    self.apply(Action::SetPaused(paused));
                    self.session
                        .playback_note(&name, paused, self.player.position, &self.lang);
                }
            }
            Action::SeekRelative(v) => {
                self.local(Action::SeekAbsolute(self.player.position + v), ctx)
            }
            Action::SeekAbsolute(v) if self.player.loaded => {
                let destination = v.clamp(0., self.player.duration.max(0.));
                self.session.say_seek(
                    &name,
                    format!("{} → {}", clock(self.player.position), clock(destination)),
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
        if self.video.waiting_for_frame && self.player.loaded && self.player.has_frame() {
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
                Event::Player(player_action) => {
                    let was_paused = self.player.paused;
                    if self.player.loaded
                        && let Some(action) = self.queue.room_action(&event)
                    {
                        self.apply(action);
                        if let PlayerAction::Pause(paused) = player_action
                            && self.pending_local_pause.take() == Some(paused)
                            && was_paused != paused
                        {
                            let name = self.session.name.clone();
                            self.session.note_local_pause(paused);
                            self.session.playback_note(
                                &name,
                                paused,
                                self.player.position,
                                &self.lang,
                            );
                        }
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
                other => {
                    if matches!(
                        other,
                        Event::Disconnected
                            | Event::Room(_)
                            | Event::State { .. }
                            | Event::Ready { .. }
                    ) {
                        self.pending_local_pause = None;
                    }
                    let outcome = self.session.changed(other, &self.lang);
                    if outcome.start_playback && self.player.loaded && self.player.paused {
                        self.pending_local_pause = Some(false);
                        self.session.send(Command::Pause(false), &self.lang);
                    }
                    if !ctx.input(|i| i.focused) {
                        if outcome.connected_now {
                            self.desktop
                                .notify(CHANNEL.display_name(), &self.lang.tr(6));
                        }
                        if let Some(note) = outcome.join_notice {
                            self.desktop.notify(CHANNEL.display_name(), &note);
                        }
                    }
                }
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
                self.quick_timer = None;
            } else if self.popup != bar::Control::None {
                self.popup = bar::Control::None;
            } else if self.pip {
                self.leave_pip(ctx);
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
            if mods.command && !mods.alt && !mods.shift {
                if !repeat {
                    match k {
                        Key::O => self.choose(ctx, false),
                        Key::L => self.add_link(),
                        Key::Comma | Key::T => self.dialog.open(self.store.data(), k == Key::T),
                        _ => {}
                    }
                }
                continue;
            }
            if mods.any() {
                continue;
            }
            if k == Key::F11 {
                if !repeat {
                    chrome::fullscreen(ctx);
                }
                continue;
            }
            let Some(key) = chrome::map_shortcut_key(k) else {
                continue;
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
        self.panel_height = data.appearance.panel_height.into();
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

    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.diagnostics
            .enable(self.store.data().appearance.debug_mode);
        self.diagnostics.youtube(self.video.resolver.trace());
        self.file_events(ctx, frame);
        self.events(ctx);
        self.poll_join(ctx);
        self.drain_pip_events(ctx);
        self.update_auto_pip(ctx);
        self.sync_pip();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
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
                    self.pick(&ctx, Pick::Logs, None);
                } else {
                    self.services.message(self.lang.tr(9517).into_owned());
                }
            }
            Some(DialogAction::PickImage) => self.choose(&ctx, true),
            Some(DialogAction::Save(draft)) => self.save_settings(*draft),
            Some(DialogAction::Room(choice)) => self.room_choice(choice),
            Some(DialogAction::Youtube) => self.services.open_youtube(&ctx),
            Some(DialogAction::Update) => self.services.update(&ctx),
            Some(DialogAction::DevTab(enabled)) => {
                let mut data = self.store.data().clone();
                data.appearance.dev_tab = enabled;
                if self.store.save(&data).is_err() {
                    self.session.warn(&self.lang, 9105);
                }
            }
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
                    self.panel_height = self.store.data().appearance.panel_height.into();
                }
            }
            None => {}
        }
        self.service_dialogs(&ctx);
        self.room_editor(&ctx, colors);
        if self.reminimize_for_pip {
            self.reminimize_for_pip = false;
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.player.shutdown_gl(gl);
    }
}
