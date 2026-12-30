// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    App, CHANNEL,
    bar::{self, Control},
    corners, icons, motion,
    palette::Palette,
    playback::VideoTarget,
    sidebar::ChatBarEvent,
    youtube::Chapter,
};
use egui::{
    Align2, Color32 as C, Context, CursorIcon, FontId, Key, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, ViewportCommand as Window, pos2, vec2,
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use yucha_core::{
    i18n::Catalog,
    player::{Action, Key as Shortcut, Shortcuts, clock},
};

const PIP_QUICK_IDLE: Duration = Duration::from_secs(5);

pub fn pip_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("pip")
}

pub fn map_shortcut_key(k: Key) -> Option<Shortcut> {
    Some(match k {
        Key::Space => Shortcut::Space,
        Key::Enter => Shortcut::Enter,
        Key::ArrowUp => Shortcut::Up,
        Key::ArrowDown => Shortcut::Down,
        Key::ArrowLeft => Shortcut::Left,
        Key::ArrowRight => Shortcut::Right,
        Key::P => Shortcut::P,
        Key::R => Shortcut::R,
        Key::M => Shortcut::M,
        _ => return None,
    })
}

pub enum PipEvent {
    Action(Action),
    SetVolume(f64),
    SendChat(String),
    DisconnectedChat,
    QuickClosed,
    Exit,
}

pub struct PipState {
    pub target: Option<VideoTarget>,
    pub palette: Option<Palette>,
    pub lang: Catalog,
    pub chapters: Vec<Chapter>,
    pub buffered: Vec<(f64, f64)>,
    pub is_youtube: bool,
    pub position: f64,
    pub position_at: Instant,
    pub duration: f64,
    pub speed: f64,
    pub buffering: bool,
    pub paused: bool,
    pub muted: bool,
    pub volume: f64,
    pub volume_max: f64,
    pub volume_overlay: String,
    pub connected: bool,
    pub ready: bool,
    pub volume_flash: Option<Instant>,
    pub active_at: Option<Instant>,
    pub menu_at: Option<Instant>,
    pub quick_open: bool,
    pub quick_chat: String,
    pub quick_timer: Option<Instant>,
    pub events: Vec<PipEvent>,
}

impl PipState {
    pub fn new(lang: Catalog) -> Self {
        Self {
            target: None,
            palette: None,
            lang,
            chapters: Vec::new(),
            buffered: Vec::new(),
            is_youtube: false,
            position: 0.,
            position_at: Instant::now(),
            duration: 0.,
            speed: 1.,
            buffering: false,
            paused: true,
            muted: false,
            volume: 100.,
            volume_max: 100.,
            volume_overlay: "horizontal".to_owned(),
            connected: false,
            ready: false,
            volume_flash: None,
            active_at: None,
            menu_at: None,
            quick_open: false,
            quick_chat: String::new(),
            quick_timer: None,
            events: Vec::new(),
        }
    }

    pub fn display_position(&self) -> f64 {
        let mut pos = self.position;
        if !self.paused && !self.buffering {
            let speed = if self.speed.is_finite() && self.speed > 0. {
                self.speed
            } else {
                1.
            };
            pos += self.position_at.elapsed().as_secs_f64() * speed;
        }
        if self.duration > 0. {
            pos.clamp(0., self.duration)
        } else {
            pos.max(0.)
        }
    }

    pub fn reset_interaction(&mut self) {
        self.active_at = None;
        self.menu_at = None;
        self.quick_open = false;
        self.quick_timer = None;
        self.events.clear();
    }
}

pub(crate) fn welcome_rect(free: Rect) -> Rect {
    // Leave room for a docked panel on either side, independent of its visibility.
    let width = (free.width() - 2. * (crate::sidebar::MIN_WIDTH + 6.)).clamp(124., 206.);
    Rect::from_center_size(free.center(), vec2(width, 204.))
}

pub fn visuals(ctx: &Context, c: Palette) {
    ctx.set_theme(if c.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let mut v = if c.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    // Stronger edge boosts make curves noticeably heavier than straight strokes.
    v.text_options.color_transfer_function = egui::epaint::FontColorTransferFunction::Gamma(0.93);
    v.error_fg_color = crate::overlay::ready_color(false, c.dark);
    v.panel_fill = c.bg;
    v.window_fill = c.surface;
    v.faint_bg_color = c.surface;
    v.extreme_bg_color = c.raised;
    v.override_text_color = Some(c.text);
    v.selection.bg_fill = c.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.5, c.accent);
    v.hyperlink_color = c.secondary;
    v.widgets.inactive.bg_fill = c.raised;
    v.widgets.inactive.weak_bg_fill = c.raised;
    v.widgets.hovered.bg_fill = c.accent;
    v.widgets.active.bg_fill = c.accent;
    ctx.set_visuals(v);
}

pub fn fullscreen(ctx: &Context) {
    ctx.send_viewport_cmd(Window::Fullscreen(
        !ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)),
    ));
}

pub fn start_drag(ctx: &Context) {
    // A Wayland/X11 compositor can consume the release after taking over the drag.
    ctx.stop_dragging();
    ctx.input_mut(|i| i.pointer = egui::PointerState::default());
    ctx.send_viewport_cmd(Window::StartDrag);
}

fn maximize(ctx: &Context) {
    if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
        fullscreen(ctx)
    } else {
        ctx.send_viewport_cmd(Window::Maximized(
            !ctx.input(|i| i.viewport().maximized.unwrap_or(false)),
        ))
    }
}

pub fn card(ui: &Ui, r: Rect, c: Palette, radius: u8) {
    ui.painter().rect(
        r,
        radius,
        c.surface.gamma_multiply(0.95),
        Stroke::new(1., c.border),
        StrokeKind::Inside,
    );
}

pub fn tool(ui: &Ui, c: Palette, at: Pos2, icon: &str, label: &str) -> Response {
    let r = Rect::from_center_size(at, vec2(34., 34.));
    let out = ui
        .interact(r, ui.scope_id().with((icon, label)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let primary = icon == "x" || icon == "send";
    let hot = motion::hot(&out);
    let alpha = if icon == "x" {
        0.17 + 0.12 * hot
    } else {
        0.14 * hot
    };
    ui.painter()
        .rect_filled(r, 9, c.accent.gamma_multiply(alpha));
    icons::paint(
        ui.painter(),
        icon,
        at,
        if icon == "send" { 22. } else { 19. },
        if primary {
            c.accent
        } else {
            c.text.lerp_to_gamma(c.accent, hot)
        },
    );
    out.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    hint(out, label)
}

pub(crate) fn hint_text(label: &str) -> egui::RichText {
    // egui divides an explicit line-height equally above and below the text.
    egui::RichText::new(label).size(13.).line_height(Some(20.))
}

pub(crate) fn hint(response: Response, label: &str) -> Response {
    response.on_hover_text(hint_text(label))
}

/// Center the visible ink, including fonts with asymmetric ascenders/descenders.
pub(crate) fn line_top(text: &egui::Galley, middle: f32) -> f32 {
    let mid = if text.rows.len() == 1 && text.mesh_bounds.is_finite() {
        text.mesh_bounds.center().y
    } else {
        text.size().y * 0.5
    };
    middle - mid
}

pub fn text(ui: &Ui, r: Rect, value: &str, size: f32, color: C) {
    line_label(ui, r, value, crate::sidebar::medium(size), color, false);
}

pub(crate) fn line_label(
    ui: &Ui,
    r: Rect,
    value: &str,
    font: FontId,
    color: C,
    center: bool,
) -> bool {
    let mut job = egui::text::LayoutJob::simple_singleline(value.to_owned(), font, color);
    job.wrap.max_width = r.width().max(1.);
    job.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(job);
    let x = if center {
        r.center().x - galley.size().x * 0.5
    } else {
        r.left()
    };
    let start = pos2(x, line_top(&galley, r.center().y));
    let truncated = galley.elided;
    ui.painter()
        .with_clip_rect(r.intersect(ui.clip_rect()))
        .galley(start, galley, color);
    truncated
}

fn popup_width<'a>(ui: &Ui, labels: impl IntoIterator<Item = &'a str>, min: f32, max: f32) -> f32 {
    labels
        .into_iter()
        .map(|s| {
            ui.painter()
                .layout_no_wrap(s.to_owned(), crate::sidebar::medium(14.), C::WHITE)
                .size()
                .x
                .ceil()
                + 26.
        })
        .fold(min, f32::max)
        .min(max)
        .min((ui.ctx().content_rect().width() - 36.).max(60.))
}

pub(crate) const MENU_ROW: f32 = 30.;

fn menu_title(ui: &mut Ui, label: &str, color: C) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.), Sense::hover());
    line_label(ui, r, label, crate::sidebar::bold(14.), color, true);
}

pub(crate) fn menu_entry(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> Response {
    option_row(ui, p, label, selected, FontId::proportional(14.))
}

fn player_option(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> Response {
    option_row(ui, p, label, selected, crate::sidebar::medium(14.))
}

fn option_row(ui: &mut Ui, p: &Palette, label: &str, selected: bool, font: FontId) -> Response {
    let (r, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), MENU_ROW), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, response.enabled(), selected, label)
    });
    let color = if selected { p.accent_text() } else { p.text };
    let hot = motion::hot(&response);
    let fill = if selected {
        p.accent.gamma_multiply(0.13 + 0.08 * hot)
    } else {
        p.raised.gamma_multiply(hot)
    };
    ui.painter().rect_filled(r, 8, fill);
    if response.has_focus() {
        ui.painter()
            .rect_stroke(r, 8, Stroke::new(1., p.accent), StrokeKind::Inside);
    }
    let short = line_label(ui, r.shrink2(vec2(7., 0.)), label, font, color, true);
    if short {
        hint(response, label)
    } else {
        response
    }
}

const EDGE: f32 = 12.;

fn press_hits(screen: &Response, prev_rect: Option<Rect>, origin: Pos2) -> bool {
    if screen.is_pointer_button_down_on() {
        return true;
    }
    // When press + move > max_click_dist land in one frame, egui clears potential_click_id
    // before widgets run. Verify origin against the previous pass's interactive Z-order.
    let Some(rect) = prev_rect else {
        return false;
    };
    let rect = screen
        .ctx
        .layer_transform_to_global(screen.layer_id)
        .map_or(rect, |t| t * rect);
    if !rect.contains(origin) {
        return false;
    }
    let rects = screen.ctx.interactive_rects_last_pass();
    let Some(pos) = rects.iter().position(|r| *r == rect) else {
        return false;
    };
    !rects[pos + 1..].iter().any(|above| above.contains(origin))
}

// Arm only the click target so leaving a button cannot hand its drag to the background.
fn background_drag(
    screen: &Response,
    prev_rect: Option<Rect>,
    armed: &mut bool,
    enabled: bool,
) -> bool {
    let ctx = &screen.ctx;
    let windowed = corners::windowed(ctx);
    let threshold = ctx.options(|o| o.input_options.max_click_dist);
    let (active, pressed, could_click, origin, pos, inside_window) = ctx.input(|i| {
        let p = &i.pointer;
        let origin = p.press_origin();
        (
            enabled && p.primary_down() && !i.viewport().fullscreen.unwrap_or(false),
            p.primary_pressed(),
            p.could_any_button_be_click(),
            origin,
            p.latest_pos(),
            !windowed || origin.is_some_and(|at| i.content_rect().shrink(EDGE).contains(at)),
        )
    });
    if !active {
        *armed = false;
        return false;
    }
    if pressed {
        *armed = inside_window
            && origin.is_some_and(|at| {
                screen.is_pointer_button_down_on()
                    || (!could_click && press_hits(screen, prev_rect, at))
            });
    }
    if *armed
        && origin
            .zip(pos)
            .is_some_and(|(a, b)| a.distance(b) > threshold)
    {
        *armed = false;
        return true;
    }
    false
}

fn drag_surface(
    ui: &Ui,
    rect: Rect,
    id: egui::Id,
    armed: &mut bool,
    enabled: bool,
) -> (Response, bool) {
    let prev_rect = ui.ctx().read_response(id).map(|r| r.interact_rect);
    let response = ui.interact(rect, id, Sense::click());
    let drag = background_drag(&response, prev_rect, armed, enabled);
    (response, drag)
}

fn resize_edges(ui: &Ui, r: Rect) {
    use egui::ResizeDirection as D;
    let ctx = ui.ctx();
    if !corners::windowed(ctx) {
        return;
    }
    let Some(at) = ctx.pointer_hover_pos() else {
        return;
    };
    let x = if at.x < r.left() + EDGE {
        -1
    } else if at.x > r.right() - EDGE {
        1
    } else {
        0
    };
    let y = if at.y < r.top() + EDGE {
        -1
    } else if at.y > r.bottom() - EDGE {
        1
    } else {
        0
    };
    let (edge, cursor) = match (x, y) {
        (-1, -1) => (D::NorthWest, CursorIcon::ResizeNwSe),
        (1, -1) => (D::NorthEast, CursorIcon::ResizeNeSw),
        (-1, 1) => (D::SouthWest, CursorIcon::ResizeNeSw),
        (1, 1) => (D::SouthEast, CursorIcon::ResizeNwSe),
        (0, -1) => (D::North, CursorIcon::ResizeVertical),
        (0, 1) => (D::South, CursorIcon::ResizeVertical),
        (-1, 0) => (D::West, CursorIcon::ResizeHorizontal),
        (1, 0) => (D::East, CursorIcon::ResizeHorizontal),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.stop_dragging();
        ctx.input_mut(|i| i.pointer = egui::PointerState::default());
        ctx.send_viewport_cmd(Window::BeginResize(edge));
    }
}

fn pip_window_menu() {
    // KGlobalAccel operates on the active window. The PiP viewport must have focus first.
    let _ = std::thread::Builder::new()
        .name("pip-menu".into())
        .spawn(|| {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    if let Ok(bus) = zbus::Connection::session().await {
                        let _ = bus
                            .call_method(
                                Some("org.kde.kglobalaccel"),
                                "/component/kwin",
                                Some("org.kde.kglobalaccel.Component"),
                                "invokeShortcut",
                                &("Window Operations Menu",),
                            )
                            .await;
                    }
                })
                .await;
            });
        });
}

pub(crate) fn wheel(ctx: &Context) -> f64 {
    ctx.input(|i| {
        i.events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } if !modifiers.command && !modifiers.ctrl => {
                    let scale = match unit {
                        egui::MouseWheelUnit::Point => 1. / 40.,
                        egui::MouseWheelUnit::Line => 1.,
                        egui::MouseWheelUnit::Page => 3.,
                    };
                    Some(f64::from(delta.y) * scale * 5.)
                }
                _ => None,
            })
            .sum()
    })
}

fn pointer_moved(ctx: &Context) -> bool {
    ctx.input(|i| {
        i.pointer.delta() != egui::Vec2::ZERO
            || i.pointer.any_down()
            || i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::MouseWheel { .. } | egui::Event::PointerMoved(_)
                )
            })
    })
}

impl App {
    fn scroll_volume(&mut self, ui: &Ui) {
        let delta = wheel(ui.ctx());
        if delta != 0. && self.player.loaded {
            self.change_volume(self.player.volume + delta);
        }
    }

    pub fn window(&mut self, ui: &mut Ui, c: Palette) {
        let ctx = ui.ctx().clone();
        let r = ui.max_rect();
        let a = &self
            .dialog
            .draft()
            .unwrap_or_else(|| self.store.data())
            .appearance;
        self.motion.sync(&ctx, a);
        let modal = self.modal_open();
        if pointer_moved(&ctx) {
            self.last_move = Instant::now();
        }
        ui.painter().rect_filled(
            r,
            corners::radius(&ctx),
            if self.pip || (!self.player.loaded && c.rose) {
                c.bg
            } else if self.player.loaded {
                C::BLACK
            } else {
                c.bg.lerp_to_gamma(C::BLACK, if c.dark { 0.65 } else { 0.14 })
            },
        );
        let can_move = !modal && !self.pip && !self.video_busy();
        let (screen, dragged) = drag_surface(
            ui,
            r,
            ui.scope_id().with("video"),
            &mut self.motion.background_press,
            can_move,
        );
        if dragged {
            self.drag_window(&ctx);
        }
        if !modal {
            if screen.double_clicked() {
                fullscreen(&ctx);
            } else if screen.clicked() {
                self.popup = Control::None;
                self.quick = false;
                let edge = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
                    && screen
                        .interact_pointer_pos()
                        .is_some_and(|at| at.x < r.left() + 12. || at.x >= r.right() - 12.);
                self.panel = edge && !self.panel;
            } else if screen.secondary_clicked() && self.player.loaded {
                self.popup = Control::None;
                self.local(Action::TogglePause, &ctx);
            }
            if screen.hovered() {
                self.scroll_volume(ui);
            }
        } else {
            self.popup = Control::None;
        }
        let hover_controls = ctx
            .pointer_hover_pos()
            .is_some_and(|at| at.y > r.bottom() - 73. || at.y < r.top() + 70.);
        let hold = !self.player.loaded
            || self.player.paused
            || self.panel
            || self.quick
            || self.pip
            || self.popup != Control::None
            || modal
            || hover_controls
            || self.video_busy();
        let idle = Duration::from_secs(3);
        let visible = hold || self.last_move.elapsed() < idle;
        if !hold && visible {
            ctx.request_repaint_after(idle.saturating_sub(self.last_move.elapsed()));
        }
        let bars = motion::ease(&ctx, ui.scope_id().with("chrome"), visible, 0.19);
        let side = motion::ease(&ctx, ui.scope_id().with("sidebar-open"), self.panel, 0.19);
        if !self.pip {
            self.motion.pip_active = None;
            self.motion.pip_menu = None;
        }
        let mut free = r.shrink2(vec2(if r.width() < 870. { 12. } else { 26. }, 10.));
        let welcome = if self.pip {
            self.picture_in_picture_placeholder(ui, c);
            None
        } else if self.player.paint(ui, r, corners::radius(&ctx)) {
            None
        } else {
            let group = welcome_rect(free);
            self.welcome(ui, c, group);
            Some(group.expand(6.))
        };
        free.min.y += 10. + 62. * bars.max(side);
        free.max.y -= 10. + 70. * bars.max(side);
        if bars > 0. {
            let header_rect = r.translate(vec2(0., (bars - 1.) * 10.));
            let mut header = ui.new_child(UiBuilder::new().id_salt("header").max_rect(header_rect));
            if !visible || modal {
                header.disable();
            }
            header.set_opacity(bars);
            self.header(&header, c);
        } else if !visible {
            ctx.set_cursor_icon(CursorIcon::None);
        }
        if side > 0. {
            self.sidebar(ui, c, &mut free, side, welcome);
        }
        self.overlays(ui, free, c, welcome);
        if bars > 0. {
            let mut buttons = ui.new_child(
                UiBuilder::new()
                    .id_salt("bottom")
                    .max_rect(r.translate(vec2(0., (1. - bars) * 13.))),
            );
            if !visible || modal {
                buttons.disable();
            }
            buttons.set_opacity(bars);
            self.controls(&mut buttons, c);
            if self.quick {
                self.quick_message(ui, c);
            }
        }
        if self.video_busy() {
            let rect = Rect::from_center_size(r.center() + vec2(0., 80.), vec2(250., 38.));
            card(ui, rect, c, 12);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                self.lang.tr(9204),
                crate::sidebar::medium(15.),
                c.text,
            );
        }
        if !modal {
            resize_edges(ui, r);
        }
        if self.pip {
            self.sync_pip();
            self.show_pip_viewport(&ctx);
        }
    }

    fn drag_window(&mut self, ctx: &Context) {
        self.panel = false;
        self.popup = Control::None;
        self.quick = false;
        start_drag(ctx);
    }

    fn header(&mut self, ui: &Ui, c: Palette) {
        let ctx = ui.ctx();
        let r = ui.max_rect();
        let y = r.top() + 44.;
        let tools = Rect::from_center_size(pos2(r.right() - 89., y), vec2(130., 44.));
        let header = Rect::from_min_max(r.min + vec2(8., 8.), pos2(tools.left() - 12., y + 24.));
        let (handle, dragged) = drag_surface(
            ui,
            header,
            ui.scope_id().with("title"),
            &mut self.motion.header_press,
            ui.is_enabled(),
        );
        if dragged {
            self.drag_window(ctx);
        }
        if handle.double_clicked() {
            maximize(ctx);
        }
        ui.interact(tools, ui.scope_id().with("window-actions"), Sense::click());
        card(ui, tools, c, 15);
        for (i, (icon, id)) in [("minus", 9119), ("maximize", 9120), ("x", 9121)]
            .into_iter()
            .enumerate()
        {
            if tool(
                ui,
                c,
                pos2(tools.left() + 24. + 41. * i as f32, y),
                icon,
                &self.lang.tr(id),
            )
            .clicked()
            {
                match i {
                    0 => {
                        if !self.pip && self.has_media() {
                            self.enter_pip(true, ctx);
                        } else {
                            ctx.send_viewport_cmd(Window::Minimized(true));
                        }
                    }
                    1 => maximize(ctx),
                    _ => ctx.send_viewport_cmd(Window::Close),
                }
            }
        }
    }

    fn welcome(&mut self, ui: &Ui, c: Palette, group: Rect) {
        // The cup has a transparent rim inside its square texture.
        let image = Rect::from_center_size(group.center_top() + vec2(0., 36.5), vec2(104., 104.));
        ui.interact(image, ui.scope_id().with("cup"), Sense::click());
        ui.painter().image(
            self.logo.id(),
            image,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            C::WHITE,
        );
        let link = group.with_min_y(group.bottom() - 45.);
        let open = link.translate(vec2(0., -51.));
        let button = |rect: Rect, label, icon, fill: C, hover, ink| {
            let response = ui
                .interact(rect, ui.scope_id().with(label), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let painter = ui.painter();
            painter.rect_filled(rect, 14, fill.lerp_to_gamma(hover, motion::hot(&response)));
            let caption = self.lang.tr(label);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), &caption)
            });
            let font = crate::sidebar::medium(17.);
            let width = painter
                .layout_no_wrap(caption.to_string(), font.clone(), ink)
                .size()
                .x;
            let left = rect.center().x - ((width + 31.) / 2.).min(rect.width() / 2. - 12.);
            icons::paint(painter, icon, pos2(left + 10.5, rect.center().y), 21., ink);
            line_label(
                ui,
                rect.with_min_x(left + 31.).with_max_x(rect.right() - 12.),
                &caption,
                font,
                ink,
                false,
            );
            response.clicked()
        };
        let choose = button(open, 9137, "folder", c.accent, c.secondary, c.on_accent);
        let youtube = button(link, 9138, "link", c.raised, c.border, c.text);
        if choose {
            self.choose(ui.ctx(), false);
        } else if youtube {
            self.add_link();
        }
        if !self.video_busy() && !self.player.available() {
            let warning = ui.painter().text(
                open.center() + vec2(0., 95.),
                Align2::CENTER_CENTER,
                self.lang.tr(9106),
                crate::sidebar::medium(14.),
                c.muted,
            );
            ui.interact(
                warning,
                ui.scope_id().with("player-warning"),
                Sense::click(),
            );
        }
    }

    fn picture_in_picture_placeholder(&mut self, ui: &mut Ui, c: Palette) {
        let center = ui.max_rect().center();
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            self.lang.tr(160),
            crate::sidebar::medium(18.),
            c.text,
        );
        if ui
            .put(
                Rect::from_center_size(center + vec2(0., 45.), vec2(200., 35.)),
                egui::Button::new(self.lang.tr(158).as_ref()),
            )
            .clicked()
        {
            self.leave_pip(ui.ctx());
        }
    }

    pub(crate) fn show_pip_viewport(&self, ctx: &Context) {
        let shared = self.pip_state.clone();
        ctx.show_viewport_deferred(
            pip_viewport_id(),
            egui::ViewportBuilder::default()
                .with_title(CHANNEL.display_name())
                .with_app_id(crate::wayland_icon::app_id())
                .with_inner_size([520., 325.])
                .with_min_inner_size([280., 170.])
                .with_always_on_top()
                .with_transparent(true)
                .with_decorations(false),
            move |ui, _| render_pip(ui, &shared),
        );
    }

    fn controls(&mut self, ui: &mut Ui, c: Palette) {
        let r = ui.max_rect();
        let rect = Rect::from_center_size(
            r.center_bottom() - vec2(0., 40.),
            vec2(576f32.min(r.width() - 18.), bar::HEIGHT),
        );
        let mut strip = ui.new_child(UiBuilder::new().id_salt("controls").max_rect(rect));
        let mut media = bar::Media {
            youtube: self.is_youtube(),
            audio_count: 0,
            subtitle_count: 0,
        };
        if let Some(stream) = self.player.youtube() {
            media.audio_count = stream.audio.len();
            media.subtitle_count = stream.captions.len();
        } else {
            for track in &self.player.tracks {
                if track.subtitle {
                    media.subtitle_count += 1;
                } else {
                    media.audio_count += 1;
                }
            }
        }
        let state = bar::State {
            lang: &self.lang,
            colors: c,
            alpha: self.motion.bar_alpha,
            media,
            chapters: self.player.chapters(),
            position: self.player.display_position(),
            duration: self.player.duration,
            paused: self.player.paused,
            muted: self.player.muted || self.player.volume == 0.,
            room: self.panel,
            quality: self.quality().into(),
            popup: self.popup,
        };
        let response = bar::show(&mut strip, &state, self.player.buffered_ranges());
        match response.action {
            Control::Play => {
                self.popup = Control::None;
                self.local(Action::TogglePause, ui.ctx());
            }
            Control::Room => {
                self.panel = !self.panel;
                self.popup = Control::None;
            }
            Control::Seek => {
                self.popup = Control::None;
                if response.complete
                    && let Some(v) = response.seek_to
                {
                    self.local(Action::SeekAbsolute(v), ui.ctx());
                }
            }
            Control::None => {}
            action => {
                self.motion.flash = None;
                self.popup = if self.popup == action {
                    Control::None
                } else {
                    action
                }
            }
        }
        if (self.popup == Control::Quality && !media.youtube)
            || (self.popup == Control::Tracks && !media.tracks())
        {
            self.popup = Control::None;
        }
        if !self.pip && !self.modal_open() {
            self.volume_panel(
                ui.ctx(),
                c,
                response.volume_anchor,
                response.action == Control::Volume,
            );
        }
        let menu_open = matches!(self.popup, Control::Tracks | Control::Quality);
        if menu_open && let Some(anchor) = response.popup_position {
            self.motion.anchor = anchor;
            self.motion.menu = self.popup;
        }
        let t = motion::ease(ui.ctx(), ui.scope_id().with("options"), menu_open, 0.12);
        if t > 0. && self.popup != Control::Volume {
            self.menu(ui.ctx(), self.motion.anchor, c, t);
        }
    }

    fn menu(&mut self, ctx: &Context, anchor: Pos2, c: Palette, t: f32) {
        let menu = self.motion.menu;
        let open = self.popup == menu;
        egui::Area::new(egui::Id::unique(("popup", menu as u8)))
            .movable(false)
            .interactable(open)
            .fade_in(false)
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(anchor - vec2(0., 9. + 9. * t))
            .show(ctx, |ui| {
                if !open {
                    ui.disable();
                }
                ui.set_opacity(t);
                egui::Frame::new()
                    .fill(c.surface)
                    .stroke(Stroke::new(1., c.border))
                    .corner_radius(14)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.;
                        if menu == Control::Quality {
                            let heading = self.lang.tr(120);
                            let width =
                                popup_width(ui, [heading.as_ref(), "4K (2160p)"], 96., 154.);
                            ui.set_width(width);
                            menu_title(ui, &heading, c.secondary);
                            let list = self.qualities();
                            if list.is_empty() {
                                menu_title(
                                    ui,
                                    &self.lang.tr(if self.video_busy() { 9204 } else { 121 }),
                                    c.muted,
                                );
                            }
                            egui::ScrollArea::vertical()
                                .max_height(ctx.content_rect().height() * 0.5)
                                .show(ui, |ui| {
                                    for quality in list {
                                        let selected = quality == self.quality();
                                        let label = match quality {
                                            2160 => "4K (2160p)".to_owned(),
                                            1440 => "2K (1440p)".to_owned(),
                                            n => format!("{n}p"),
                                        };
                                        if player_option(ui, &c, &label, selected).clicked() {
                                            if !selected {
                                                self.set_quality(quality);
                                            }
                                            self.popup = Control::None;
                                        }
                                    }
                                });
                        } else if menu == Control::Tracks {
                            let choices = self.track_choices();
                            let headers = [self.lang.tr(12), self.lang.tr(13), self.lang.tr(122)];
                            let labels = choices
                                .iter()
                                .map(|t| t.title.as_str())
                                .chain(headers.iter().map(|s| s.as_ref()));
                            let width = popup_width(ui, labels, 128., 220.);
                            ui.set_width(width);
                            let mut selected = None;
                            egui::ScrollArea::vertical()
                                .max_height(ctx.content_rect().height() * 0.5)
                                .show(ui, |ui| {
                                    for sub in [true, false] {
                                        let tracks = choices.iter().filter(|t| t.subtitle == sub);
                                        if tracks.clone().next().is_none() {
                                            continue;
                                        }
                                        menu_title(
                                            ui,
                                            &self.lang.tr(if sub { 12 } else { 13 }),
                                            c.secondary,
                                        );
                                        if sub
                                            && player_option(
                                                ui,
                                                &c,
                                                &self.lang.tr(122),
                                                !tracks.clone().any(|t| t.selected),
                                            )
                                            .clicked()
                                        {
                                            selected = Some((sub, None));
                                        }
                                        for track in tracks {
                                            let label = if track.title.is_empty()
                                                || track.title == format!("#{}", track.id)
                                            {
                                                self.lang.trf(14, &[&track.id.to_string()])
                                            } else {
                                                track.title.clone()
                                            };
                                            if player_option(ui, &c, &label, track.selected)
                                                .clicked()
                                            {
                                                selected = Some((sub, Some(track.id)));
                                            }
                                        }
                                    }
                                });
                            if let Some((sub, id)) = selected {
                                self.select_track(sub, id);
                                self.popup = Control::None;
                            }
                        }
                    });
            });
    }
}

fn render_pip(ui: &mut Ui, shared: &Arc<Mutex<PipState>>) {
    let Ok(mut state) = shared.lock() else {
        return;
    };
    let Some(c) = state.palette else {
        return;
    };
    let ctx = ui.ctx().clone();
    let r = ui.max_rect();
    let radius = corners::radius(&ctx);
    ui.painter().rect_filled(r, radius, C::BLACK);
    if let Some(target) = &state.target {
        target.paint_fitted(ui, r, radius);
    }
    let drag = ui.interact(r, ui.scope_id().with("pip-drag"), Sense::click_and_drag());
    if drag.drag_started() {
        start_drag(&ctx);
    }
    if drag.clicked() && state.quick_open {
        state.quick_open = false;
        state.quick_timer = None;
        state.events.push(PipEvent::QuickClosed);
    }
    if drag.secondary_clicked() {
        ctx.send_viewport_cmd(Window::Focus);
        state.menu_at = Some(Instant::now());
    }
    if let Some(at) = state.menu_at {
        if ctx.input(|i| i.focused) {
            state.menu_at = None;
            pip_window_menu();
        } else if at.elapsed() < Duration::from_millis(450) {
            ctx.request_repaint_after(Duration::from_millis(24));
        } else {
            state.menu_at = None;
        }
    }
    if drag.hovered() {
        let delta = wheel(&ctx);
        if delta != 0. {
            let next = (state.volume + delta).clamp(0., state.volume_max);
            state.volume = next;
            state.muted = false;
            state.volume_flash = Some(Instant::now());
            state.events.push(PipEvent::SetVolume(next));
        }
    }
    let mut back = false;
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        if state.quick_open {
            state.quick_open = false;
            state.quick_timer = None;
            state.events.push(PipEvent::QuickClosed);
        } else {
            back = true;
        }
    } else if !ctx.text_edit_focused() && !state.quick_open {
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
            if mods.any() {
                continue;
            }
            let Some(shortcut) = map_shortcut_key(k) else {
                continue;
            };
            let shortcuts = Shortcuts {
                connected: state.connected,
                ready: state.ready,
                ..Default::default()
            };
            match shortcuts.press(shortcut, repeat) {
                Some(Action::TogglePip) => back = true,
                Some(Action::EnterChat) => {
                    state.quick_open = true;
                    state.quick_timer = Some(Instant::now());
                    state.active_at = Some(Instant::now());
                }
                Some(Action::VolumeStep(step)) => {
                    let next = (state.volume + f64::from(step)).clamp(0., state.volume_max);
                    state.volume = next;
                    state.muted = false;
                    state.volume_flash = Some(Instant::now());
                    state
                        .events
                        .push(PipEvent::Action(Action::VolumeStep(step)));
                }
                Some(action) => state.events.push(PipEvent::Action(action)),
                None => {}
            }
        }
    }
    let elapsed = {
        let last = state.active_at.get_or_insert_with(Instant::now);
        if pointer_moved(&ctx) {
            *last = Instant::now();
        }
        last.elapsed()
    };
    let visible = elapsed < Duration::from_secs(3) || state.paused || state.quick_open;
    if visible && !state.paused && !state.quick_open {
        ctx.request_repaint_after(Duration::from_secs(3).saturating_sub(elapsed));
    }
    let fade = motion::ease(&ctx, ui.scope_id().with("pip-controls"), visible, 0.16);
    if fade > 0. {
        let mut controls = ui.new_child(UiBuilder::new().id_salt("pip-tools").max_rect(r));
        if !visible {
            controls.disable();
        }
        controls.set_opacity(fade);
        back |= pip_controls(&mut controls, c, &mut state);
    } else {
        ctx.set_cursor_icon(CursorIcon::None);
    }
    if state.quick_open {
        let at = pos2(r.center().x, (r.bottom() - 114.).max(r.top() + 34.));
        let qrect = Rect::from_center_size(at, vec2((r.width() - 24.).min(392.), 42.));
        let mut area = ui.new_child(
            UiBuilder::new()
                .id_salt("pip-quick")
                .max_rect(qrect)
                .sense(Sense::click()),
        );
        let lang = state.lang.clone();
        let connected = state.connected;
        match crate::sidebar::chat_input_bar(
            &mut area,
            qrect,
            c,
            &lang,
            &mut state.quick_chat,
            "pip-quick-chat",
            true,
            connected,
        ) {
            ChatBarEvent::Submit(msg) => {
                if connected {
                    state.quick_open = false;
                    state.quick_timer = None;
                    state.events.push(PipEvent::SendChat(msg));
                } else {
                    state.quick_timer = None;
                    state.events.push(PipEvent::DisconnectedChat);
                }
            }
            ChatBarEvent::CloseEmpty => {
                state.quick_open = false;
                state.quick_timer = None;
                state.events.push(PipEvent::QuickClosed);
            }
            ChatBarEvent::None => {
                if state.quick_chat.is_empty() {
                    let start = state.quick_timer.get_or_insert_with(Instant::now);
                    if start.elapsed() >= PIP_QUICK_IDLE {
                        state.quick_open = false;
                        state.quick_timer = None;
                        state.events.push(PipEvent::QuickClosed);
                    } else {
                        ctx.request_repaint_after(PIP_QUICK_IDLE.saturating_sub(start.elapsed()));
                    }
                } else {
                    state.quick_timer = None;
                }
            }
        }
    }
    let setting = state.volume_overlay.clone();
    let lang = state.lang.clone();
    let volume = state.volume;
    let volume_max = state.volume_max;
    let muted = state.muted;
    let quick_open = state.quick_open;
    let (new_vol, toggle_mute) = crate::volume::show_pip_volume(
        &ctx,
        c,
        &lang,
        volume,
        volume_max,
        muted,
        &setting,
        quick_open,
        &mut state.volume_flash,
        r.center_bottom() - vec2(0., if quick_open { 142. } else { 54. }),
    );
    if toggle_mute {
        state.muted = !state.muted;
        state.events.push(PipEvent::Action(Action::ToggleMute));
    }
    if let Some(v) = new_vol {
        state.volume = v;
        state.muted = false;
        state.events.push(PipEvent::SetVolume(v));
    }
    back |= drag.double_clicked() || ctx.input(|i| i.viewport().close_requested());
    if back {
        state.events.push(PipEvent::Exit);
    }
    if !state.events.is_empty() {
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    resize_edges(ui, r);
}

fn pip_controls(ui: &mut Ui, c: Palette, state: &mut PipState) -> bool {
    let r = ui.max_rect();
    let close = r.right_top() + vec2(-28., 28.);
    card(ui, Rect::from_center_size(close, vec2(38., 38.)), c, 11);
    let mut back = tool(ui, c, close, "x", &state.lang.tr(140)).clicked();
    let rect = Rect::from_center_size(
        r.center_bottom() - vec2(0., 47.),
        vec2((r.width() - 24.).min(392.), 72.),
    );
    ui.interact(rect, ui.scope_id().with("pip-controls-bg"), Sense::click());
    card(ui, rect, c, 14);
    let y = rect.top() + 24.;
    let start = rect.center().x - 84.;
    for (index, (icon, id)) in [
        ("back", 162),
        if state.paused {
            ("play", 102)
        } else {
            ("pause", 9131)
        },
        ("forward", 163),
        ("pip", 158),
    ]
    .into_iter()
    .enumerate()
    {
        let at = pos2(start + index as f32 * 56., y);
        if index == 1 {
            ui.painter()
                .circle_filled(at, 17., c.accent.gamma_multiply(0.24));
        }
        if tool(ui, c, at, icon, &state.lang.tr(id)).clicked() {
            match index {
                0 => state
                    .events
                    .push(PipEvent::Action(Action::SeekRelative(-10.))),
                1 => state.events.push(PipEvent::Action(Action::TogglePause)),
                2 => state
                    .events
                    .push(PipEvent::Action(Action::SeekRelative(10.))),
                _ => back = true,
            }
        }
    }
    let line = rect.with_min_y(rect.bottom() - 28.).shrink2(vec2(12., 0.));
    let duration = state.duration.max(0.);
    let width = if duration >= 3600. { 56. } else { 42. };
    let track = line.shrink2(vec2(width + 7., 0.));
    let hit = ui
        .interact(
            track,
            ui.scope_id().with("pip-seek"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    let timeline = bar::Timeline {
        left: track.left(),
        right: track.right(),
        duration,
        chapters: state.chapters.as_slice(),
    };
    let mut pos = state.display_position().min(duration);
    let mut seek = None;
    if duration > 0.
        && (hit.dragged() || hit.clicked() || hit.drag_stopped())
        && let Some(pt) = hit.interact_pointer_pos()
    {
        pos = timeline.target(pt.x, hit.clicked(), timeline.seconds(pt.x));
        if hit.clicked() || hit.drag_stopped() {
            seek = Some(pos);
        }
    }
    let y = line.center().y - 2.;
    ui.painter().text(
        pos2(line.left(), y),
        Align2::LEFT_CENTER,
        clock(pos),
        crate::sidebar::medium(12.),
        c.text,
    );
    ui.painter().text(
        pos2(line.right(), y),
        Align2::RIGHT_CENTER,
        clock(duration),
        crate::sidebar::medium(12.),
        c.text,
    );
    let x = track.left() + track.width() * (pos / duration.max(1.)) as f32;
    ui.painter()
        .hline(track.x_range(), y, Stroke::new(4., c.border));
    if state.is_youtube && duration > 0. {
        let project = |t: f64| track.left() + track.width() * (t / duration).clamp(0., 1.) as f32;
        for &(start, end) in &state.buffered {
            let from = project(start);
            let to = project(end);
            if to > from {
                ui.painter()
                    .hline(from..=to, y, Stroke::new(4., C::from_gray(154)));
            }
        }
    }
    ui.painter()
        .hline(track.left()..=x, y, Stroke::new(4., c.accent));
    timeline.paint(ui.painter(), y, 2.0, c.surface);
    ui.painter()
        .circle_filled(pos2(x, y), 4.5 + motion::hot(&hit) * 1.5, c.accent);
    if !state.paused && duration > 0. {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
    timeline.hint(hit);
    if let Some(pos) = seek {
        state
            .events
            .push(PipEvent::Action(Action::SeekAbsolute(pos)));
    }
    back
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};

    #[test]
    fn dragging_the_window_must_start_on_video_or_bare_background() {
        for scale in [1., 1.5, 2.] {
            for (origin, enabled, expected) in [
                (pos2(200., 100.), true, true),
                (pos2(200., 100.), false, false),
                (pos2(100., 100.), true, false),
                (pos2(5., 100.), true, false),
            ] {
                let ctx = Context::default();
                ctx.set_pixels_per_point(scale);
                let mut armed = false;
                let mut frame = |events| {
                    let mut moved = false;
                    let mut output = ctx.run_ui(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640., 360.))),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            let (_, drag) = drag_surface(
                                ui,
                                ui.max_rect(),
                                ui.scope_id().with("screen"),
                                &mut armed,
                                enabled,
                            );
                            moved |= drag;
                            let button = Rect::from_center_size(pos2(100., 100.), vec2(60., 40.));
                            ui.interact(button, ui.scope_id().with("button"), Sense::click());
                        },
                    );
                    output.textures_delta.clear();
                    moved
                };
                assert!(!frame(vec![Event::PointerMoved(origin)]));
                assert!(!frame(vec![Event::PointerButton {
                    pos: origin,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }]));
                assert_eq!(frame(vec![Event::PointerMoved(pos2(290., 160.))]), expected);
                assert!(!frame(vec![Event::PointerMoved(pos2(320., 160.))]));
            }
        }
    }

    #[test]
    fn fast_same_frame_and_repeated_video_drags_never_drop() {
        let ctx = Context::default();
        let mut armed = false;
        let mut time = 0.0;
        let mut step = |events, dt: f64| {
            time += dt;
            let mut moved = false;
            let mut output = ctx.run_ui(
                RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640., 360.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let (_, drag) = drag_surface(
                        ui,
                        ui.max_rect(),
                        ui.scope_id().with("screen"),
                        &mut armed,
                        true,
                    );
                    if drag {
                        start_drag(ui.ctx());
                        moved = true;
                    }
                    let button = Rect::from_center_size(pos2(100., 100.), vec2(60., 40.));
                    ui.interact(button, ui.scope_id().with("button"), Sense::click());
                },
            );
            output.textures_delta.clear();
            moved
        };

        // Prime previous pass widget rects.
        assert!(!step(vec![Event::PointerMoved(pos2(300., 180.))], 0.016));

        // Pressing on a button and flicking > 6px onto bare video in one frame must NOT drag.
        assert!(!step(
            vec![
                Event::PointerMoved(pos2(100., 100.)),
                Event::PointerButton {
                    pos: pos2(100., 100.),
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerMoved(pos2(220., 180.)),
            ],
            0.016,
        ));
        assert!(!step(
            vec![Event::PointerButton {
                pos: pos2(220., 180.),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            0.016,
        ));

        // Stationary long-press on video must NOT drag.
        assert!(!step(
            vec![Event::PointerButton {
                pos: pos2(300., 180.),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            0.016,
        ));
        assert!(!step(vec![], 1.2));
        assert!(!step(
            vec![Event::PointerButton {
                pos: pos2(300., 180.),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            0.016,
        ));

        // Repeated fast grab-release-grab cycles with compositor-consumed releases (Wayland & X11).
        for cycle in 0..10 {
            let origin = pos2(250. + (cycle % 3) as f32 * 40., 180.);
            if cycle % 2 == 0 {
                // Fast same-frame press + move (> 6px) immediately after PointerGone.
                assert!(
                    step(
                        vec![
                            Event::PointerMoved(origin),
                            Event::PointerButton {
                                pos: origin,
                                button: PointerButton::Primary,
                                pressed: true,
                                modifiers: Modifiers::NONE,
                            },
                            Event::PointerMoved(origin + vec2(12., 4.)),
                        ],
                        0.016,
                    ),
                    "same-frame drag dropped on cycle {cycle}"
                );
                // Wayland compositor takes grab and consumes release.
                assert!(!step(vec![Event::PointerGone], 0.016));
            } else {
                // Multi-frame drag after X11-style swallowed release (no PointerGone).
                assert!(!step(
                    vec![
                        Event::PointerMoved(origin),
                        Event::PointerButton {
                            pos: origin,
                            button: PointerButton::Primary,
                            pressed: true,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    0.016,
                ));
                assert!(
                    step(vec![Event::PointerMoved(origin + vec2(10., 0.))], 0.016),
                    "two-frame drag dropped on cycle {cycle}"
                );
            }
        }
    }

    #[test]
    fn pip_shortcuts_match_main_window_and_open_inline_quick_chat() {
        let ctx = Context::default();
        let lang = Catalog::bundled("English");
        let palette = crate::palette::ThemeWatcher::new().update(&ctx, &Default::default());
        let shared = Arc::new(Mutex::new(PipState {
            palette: Some(palette),
            connected: true,
            ready: false,
            ..PipState::new(lang)
        }));
        let key = |k: Key, pressed: bool, repeat: bool, modifiers: Modifiers| Event::Key {
            key: k,
            physical_key: Some(k),
            pressed,
            repeat,
            modifiers,
        };
        let step = |events: Vec<Event>| {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(520., 325.))),
                    events,
                    ..Default::default()
                },
                |ui| render_pip(ui, &shared),
            );
            out.textures_delta.clear();
            std::mem::take(&mut shared.lock().unwrap().events)
        };

        // Space when connected & unready sets Ready first; key repeat is ignored.
        let events = step(vec![
            key(Key::Space, true, false, Modifiers::NONE),
            key(Key::Space, true, true, Modifiers::NONE),
            key(Key::Space, false, false, Modifiers::NONE),
        ]);
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            PipEvent::Action(Action::SetReady(true))
        ));

        // Modifiers on single-key shortcuts are ignored.
        assert!(
            step(vec![
                key(Key::Space, true, false, Modifiers::ALT),
                key(Key::Space, false, false, Modifiers::ALT),
                key(Key::P, true, false, Modifiers::SHIFT),
                key(Key::P, false, false, Modifiers::SHIFT),
                key(Key::R, true, false, Modifiers::CTRL),
                key(Key::R, false, false, Modifiers::CTRL),
            ])
            .is_empty()
        );

        // Ready user toggling Space -> TogglePause; R -> CycleRepeat.
        shared.lock().unwrap().ready = true;
        let events = step(vec![
            key(Key::Space, true, false, Modifiers::NONE),
            key(Key::Space, false, false, Modifiers::NONE),
            key(Key::R, true, false, Modifiers::NONE),
            key(Key::R, true, true, Modifiers::NONE),
            key(Key::R, false, false, Modifiers::NONE),
        ]);
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0], PipEvent::Action(Action::TogglePause)));
        assert!(matches!(events[1], PipEvent::Action(Action::CycleRepeat)));

        // Enter opens quick chat directly over PiP without exiting PiP.
        let events = step(vec![
            key(Key::Enter, true, false, Modifiers::NONE),
            key(Key::Enter, false, false, Modifiers::NONE),
        ]);
        assert!(events.is_empty());
        assert!(shared.lock().unwrap().quick_open);

        // Escape closes PiP quick chat first; second Escape exits PiP.
        let events = step(vec![
            key(Key::Escape, true, false, Modifiers::NONE),
            key(Key::Escape, false, false, Modifiers::NONE),
        ]);
        assert!(matches!(events.as_slice(), [PipEvent::QuickClosed]));
        assert!(!shared.lock().unwrap().quick_open);
        let events = step(vec![
            key(Key::Escape, true, false, Modifiers::NONE),
            key(Key::Escape, false, false, Modifiers::NONE),
        ]);
        assert!(matches!(events.as_slice(), [PipEvent::Exit]));
    }
}
