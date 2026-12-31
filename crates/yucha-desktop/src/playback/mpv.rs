// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal Linux libmpv.so.2 bindings for hardware OpenGL and software fallback rendering.

use super::{Error, gl::GlState};
use eframe::glow::{self, HasContext as _};
use egui::{Color32, ColorImage};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub(super) type Handle = *mut c_void;
type Callback = Option<unsafe extern "C" fn(Handle)>;
pub type GetProcAddress = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

#[repr(C)]
pub(super) struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: Handle,
}

#[repr(C)]
pub(super) struct Param(pub(super) c_int, pub(super) Handle);

#[repr(C)]
struct OpenGlInit {
    get_proc_address: unsafe extern "C" fn(Handle, *const c_char) -> Handle,
    get_proc_address_ctx: Handle,
}

#[repr(C)]
pub(super) struct OpenGlFbo {
    pub(super) fbo: c_int,
    pub(super) w: c_int,
    pub(super) h: c_int,
    pub(super) internal_format: c_int,
}

macro_rules! api {
    ($($name:ident($($arg:ty),*) $(-> $out:ty)?;)+) => {
        pub(super) struct Api {
            $(pub(super) $name: unsafe extern "C" fn($($arg),*) $(-> $out)?,)+
            _lib: Library,
        }

        impl Api {
            fn load() -> Result<Self, libloading::Error> {
                // SAFETY: signatures mirror libmpv v2 client.h, render.h and render_gl.h.
                // API keeps the library mapped for the lifetime of the process.
                unsafe {
                    let lib = Library::new("libmpv.so.2")?;
                    Ok(Self {
                        $($name: *lib.get(concat!(stringify!($name), "\0").as_bytes())?,)+
                        _lib: lib,
                    })
                }
            }
        }
    };
}

api! {
    mpv_create() -> Handle;
    mpv_set_option_string(Handle, *const c_char, *const c_char) -> c_int;
    mpv_initialize(Handle) -> c_int;
    mpv_command(Handle, *const *const c_char) -> c_int;
    mpv_set_property_string(Handle, *const c_char, *const c_char) -> c_int;
    mpv_get_property_string(Handle, *const c_char) -> *mut c_char;
    mpv_free(Handle);
    mpv_observe_property(Handle, u64, *const c_char, c_int) -> c_int;
    mpv_wait_event(Handle, f64) -> *const Event;
    mpv_set_wakeup_callback(Handle, Callback, Handle);
    mpv_terminate_destroy(Handle);
    mpv_render_context_create(*mut Handle, Handle, *mut Param) -> c_int;
    mpv_render_context_set_update_callback(Handle, Callback, Handle);
    mpv_render_context_update(Handle) -> u64;
    mpv_render_context_render(Handle, *mut Param) -> c_int;
    mpv_render_context_report_swap(Handle);
    mpv_render_context_free(Handle);
}

pub(super) enum Change {
    Loaded,
    Ended,
    Failed,
    Property(&'static str),
}

const PROPERTIES: &[&str] = &[
    "pause",
    "duration",
    "time-pos",
    "speed",
    "volume",
    "mute",
    "track-list",
    "chapter-list",
    "video-params",
    "eof-reached",
];

fn ok(code: c_int) -> Result<(), Error> {
    (code >= 0).then_some(()).ok_or(Error::Command)
}

fn string(s: &str) -> Result<CString, Error> {
    CString::new(s).map_err(|_| Error::Command)
}

// A built-in script thread can still be returning through libmpv after
// mpv_terminate_destroy. Keep the code mapped, but release every client and
// renderer normally so audio, files and callbacks are closed on time.
static API: LazyLock<Result<Api, Error>> =
    LazyLock::new(|| Api::load().map_err(|_| Error::Unavailable));

struct GlWakeup {
    ctx: egui::Context,
    pip_id: egui::ViewportId,
    pip_active: Arc<AtomicBool>,
}

enum Backend {
    Software {
        size: [usize; 2],
        surface: Arc<Mutex<Surface>>,
        notify: Box<mpsc::SyncSender<()>>,
        worker: Option<thread::JoinHandle<()>>,
        pip_active: Arc<AtomicBool>,
    },
    OpenGl {
        state: Arc<Mutex<GlState>>,
        wakeup: Box<GlWakeup>,
    },
}

pub(super) struct Client {
    api: &'static Api,
    handle: Handle,
    backend: Backend,
}

impl Client {
    pub fn open(ctx: &egui::Context) -> Result<Self, Error> {
        let api = API.as_ref().map_err(|&e| e)?;
        let handle = create_handle(api)?;
        let (tx, rx) = mpsc::sync_channel(1);
        let notify = Box::new(tx);
        let surface = Arc::default();
        let mut client = Self {
            api,
            handle,
            backend: Backend::Software {
                size: [0; 2],
                surface,
                notify,
                worker: None,
                pip_active: Arc::new(AtomicBool::new(false)),
            },
        };
        client.init_common(false)?;
        client.init_software(ctx.clone(), rx)?;
        Ok(client)
    }

    pub fn open_gl(
        ctx: &egui::Context,
        gl: &Arc<glow::Context>,
        get_proc_address: GetProcAddress,
    ) -> Result<Self, Error> {
        match Self::try_open_gl(ctx, gl, get_proc_address) {
            Ok(client) => Ok(client),
            Err(err) => Self::open(ctx).or(Err(err)),
        }
    }

    fn try_open_gl(
        ctx: &egui::Context,
        gl: &Arc<glow::Context>,
        get_proc_address: GetProcAddress,
    ) -> Result<Self, Error> {
        let api = API.as_ref().map_err(|&e| e)?;
        let handle = create_handle(api)?;
        let wakeup = Box::new(GlWakeup {
            ctx: ctx.clone(),
            pip_id: crate::chrome::pip_viewport_id(),
            pip_active: Arc::new(AtomicBool::new(false)),
        });
        let placeholder = Arc::new(Mutex::new(GlState::new(
            api,
            ptr::null_mut(),
            Box::new(get_proc_address.clone()),
        )));
        let mut client = Self {
            api,
            handle,
            backend: Backend::OpenGl {
                state: placeholder,
                wakeup,
            },
        };
        client.init_common(true)?;
        client.init_opengl(gl, get_proc_address)?;
        Ok(client)
    }

    #[cfg(test)]
    pub fn check_init_options(opengl: bool) -> Result<(), Error> {
        let api = API.as_ref().map_err(|&e| e)?;
        let handle = create_handle(api)?;
        let (tx, _rx) = mpsc::sync_channel(1);
        let client = Self {
            api,
            handle,
            backend: Backend::Software {
                size: [0; 2],
                surface: Arc::default(),
                notify: Box::new(tx),
                worker: None,
                pip_active: Arc::new(AtomicBool::new(false)),
            },
        };
        client.init_common(opengl)
    }

    fn init_common(&self, opengl: bool) -> Result<(), Error> {
        let lib = self.api;
        for (key, value) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("access-references", "no"),
            ("demuxer-lavf-o", "protocol_whitelist=file"),
            // Network overrides apply only to an explicit YouTube load.
            ("stream-lavf-o", "http_proxy="),
            ("vo", "libmpv"),
            // OpenGL honors metadata rotation ("0"); software rotates in the filter chain ("no").
            ("video-rotate", if opengl { "0" } else { "no" }),
            ("cache-pause-initial", "no"),
            ("cache-pause-wait", "0.5"),
            ("cache", "auto"),
            ("cache-secs", "60"),
            ("demuxer-readahead-secs", "60"),
            ("stream-buffer-size", "256KiB"),
            ("network-timeout", "15"),
            ("prefetch-playlist", "yes"),
            ("demuxer-max-bytes", "256MiB"),
            ("demuxer-max-back-bytes", "64MiB"),
            #[cfg(test)]
            ("ao", "null"),
            ("keep-open", "yes"),
            ("pause", "yes"),
            ("volume-max", "200"),
            ("osd-level", "0"),
        ] {
            // SAFETY: the temporary strings last through this call.
            ok(unsafe {
                (lib.mpv_set_option_string)(
                    self.handle,
                    string(key)?.as_ptr(),
                    string(value)?.as_ptr(),
                )
            })?;
        }
        // SAFETY: only called once, after setting all options.
        ok(unsafe { (lib.mpv_initialize)(self.handle) })?;
        for (id, name) in PROPERTIES.iter().enumerate() {
            // MPV_FORMAT_NONE only signals changes. Read the latest value on demand.
            ok(unsafe {
                (lib.mpv_observe_property)(self.handle, id as u64, string(name)?.as_ptr(), 0)
            })?;
        }
        Ok(())
    }

    fn init_software(&mut self, ctx: egui::Context, rx: mpsc::Receiver<()>) -> Result<(), Error> {
        // The software renderer needs frames in RAM. mpv falls back to CPU decoding if needed.
        let _ = self.set("hwdec", "auto-copy");
        let lib = self.api;
        let Backend::Software {
            surface,
            notify,
            worker,
            ..
        } = &mut self.backend
        else {
            return Err(Error::Unavailable);
        };
        let mut render = ptr::null_mut();
        let mut params = [
            Param(1, c"sw".as_ptr().cast_mut().cast()),
            Param(0, ptr::null_mut()),
        ];
        // SAFETY: API_TYPE is a NUL-terminated static string. Zero ends the list.
        ok(unsafe {
            (lib.mpv_render_context_create)(&mut render, self.handle, params.as_mut_ptr())
        })?;
        let renderer = Renderer { api: lib, render };
        let wake = ptr::from_ref(&**notify).cast_mut().cast();
        // SAFETY: callbacks only signal the bounded channel. Drop unregisters both.
        unsafe {
            (lib.mpv_set_wakeup_callback)(self.handle, Some(signal), wake);
            (lib.mpv_render_context_set_update_callback)(render, Some(signal), wake);
        }
        let surface = surface.clone();
        *worker = Some(
            thread::Builder::new()
                .name("yucha-video".into())
                .spawn(move || {
                    renderer.run(ctx, rx, surface);
                })
                .map_err(|_| Error::Unavailable)?,
        );
        Ok(())
    }

    fn init_opengl(
        &mut self,
        gl: &Arc<glow::Context>,
        get_proc_address: GetProcAddress,
    ) -> Result<(), Error> {
        // SAFETY: called during CreationContext when the shared GL context is current.
        let (vendor, renderer_name) = unsafe {
            (
                gl.get_parameter_string(glow::VENDOR),
                gl.get_parameter_string(glow::RENDERER),
            )
        };
        let (hwdec, interop) = super::gl::hardware_decoding(&vendor, &renderer_name);
        let _ = self.set("hwdec", hwdec);
        if self
            .get("mpv-version")
            .as_deref()
            .and_then(super::gl::parse_mpv_version)
            .is_none_or(|ver| ver >= (0, 40))
        {
            let _ = self.set("gpu-hwdec-interop", interop);
        }
        let lib = self.api;
        let proc_box = Box::new(get_proc_address);
        let proc_ptr = ptr::from_ref(&*proc_box).cast_mut().cast();
        let mut init = OpenGlInit {
            get_proc_address: gl_get_proc_address,
            get_proc_address_ctx: proc_ptr,
        };
        let mut render = ptr::null_mut();
        let mut params = [
            Param(1, c"opengl".as_ptr().cast_mut().cast()),
            Param(2, ptr::from_mut(&mut init).cast()),
            Param(0, ptr::null_mut()),
        ];
        // SAFETY: GL context is current; proc_box stays pinned inside GlState until render is freed.
        ok(unsafe {
            (lib.mpv_render_context_create)(&mut render, self.handle, params.as_mut_ptr())
        })?;
        let Backend::OpenGl { state, wakeup } = &mut self.backend else {
            return Err(Error::Unavailable);
        };
        let wake = ptr::from_ref(&**wakeup).cast_mut().cast();
        // SAFETY: wakeup stays alive until after render context and mpv handle are destroyed.
        unsafe {
            (lib.mpv_set_wakeup_callback)(self.handle, Some(gl_event_signal), wake);
            (lib.mpv_render_context_set_update_callback)(render, Some(gl_render_signal), wake);
        }
        *state = Arc::new(Mutex::new(GlState::new(lib, render, proc_box)));
        Ok(())
    }

    pub fn set_pip_active(&self, active: bool) {
        match &self.backend {
            Backend::OpenGl { wakeup, .. } => wakeup.pip_active.store(active, Ordering::Relaxed),
            Backend::Software { pip_active, .. } => pip_active.store(active, Ordering::Relaxed),
        }
    }

    pub fn is_opengl(&self) -> bool {
        matches!(self.backend, Backend::OpenGl { .. })
    }

    pub fn gl_state(&self) -> Option<Arc<Mutex<GlState>>> {
        match &self.backend {
            Backend::OpenGl { state, .. } => Some(state.clone()),
            Backend::Software { .. } => None,
        }
    }

    pub fn shutdown_gl(&mut self, gl: Option<&glow::Context>) {
        if let Backend::OpenGl { state, .. } = &self.backend
            && let Ok(mut guard) = state.lock()
        {
            guard.destroy(gl);
        }
    }

    pub fn frame(&mut self, size: [usize; 2]) -> Option<Result<ColorImage, Error>> {
        let Backend::Software {
            size: current,
            surface,
            notify,
            ..
        } = &mut self.backend
        else {
            return None;
        };
        let mut output = surface.lock().ok()?;
        if *current != size {
            *current = size;
            output.size = size;
            let _ = notify.try_send(());
        }
        output.latest.take()
    }

    pub fn set(&self, key: &str, value: &str) -> Result<(), Error> {
        // SAFETY: the strings are valid through the synchronous call.
        ok(unsafe {
            (self.api.mpv_set_property_string)(
                self.handle,
                string(key)?.as_ptr(),
                string(value)?.as_ptr(),
            )
        })
    }

    pub fn get(&self, key: &str) -> Option<String> {
        // SAFETY: a successful string result is allocated by libmpv and freed once.
        unsafe {
            let raw = (self.api.mpv_get_property_string)(self.handle, string(key).ok()?.as_ptr());
            if raw.is_null() {
                return None;
            }
            let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
            (self.api.mpv_free)(raw.cast());
            Some(text)
        }
    }

    pub fn command(&self, args: &[&str]) -> Result<(), Error> {
        let values = args
            .iter()
            .map(|arg| string(arg))
            .collect::<Result<Vec<_>, _>>()?;
        let mut argv: Vec<_> = values.iter().map(|arg| arg.as_ptr()).collect();
        argv.push(ptr::null());
        // SAFETY: argv is null-terminated and the values live until mpv_command returns.
        ok(unsafe { (self.api.mpv_command)(self.handle, argv.as_ptr()) })
    }

    pub fn next(&self) -> Option<Change> {
        loop {
            // SAFETY: events are borrowed only up to the next wait_event call.
            let event = unsafe { &*(self.api.mpv_wait_event)(self.handle, 0.) };
            match event.id {
                0 => return None,
                8 => return Some(Change::Loaded),
                7 if !event.data.is_null() => {
                    // mpv_event_end_file starts with the C enum mpv_end_file_reason.
                    match unsafe { *event.data.cast::<c_int>() } {
                        0 => return Some(Change::Ended),
                        4 => return Some(Change::Failed),
                        _ => (),
                    }
                }
                22 => return Some(Change::Property(PROPERTIES[event.userdata as usize])),
                _ => (),
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: stop client notifications before destroying their target.
        unsafe { (self.api.mpv_set_wakeup_callback)(self.handle, None, ptr::null_mut()) }
        match &mut self.backend {
            Backend::Software {
                surface,
                notify,
                worker,
                ..
            } => {
                if let Some(worker) = worker.take() {
                    surface.lock().unwrap_or_else(|e| e.into_inner()).stop = true;
                    let _ = notify.try_send(());
                    let _ = worker.join();
                }
            }
            Backend::OpenGl { state, .. } => {
                if let Ok(mut guard) = state.lock() {
                    guard.destroy(None);
                }
            }
        }
        // SAFETY: the renderer was destroyed or detached before the last client handle.
        unsafe { (self.api.mpv_terminate_destroy)(self.handle) }
    }
}

fn create_handle(api: &'static Api) -> Result<Handle, Error> {
    // SAFETY: the unique non-null handle is owned by Client immediately.
    let handle = unsafe { (api.mpv_create)() };
    if handle.is_null() {
        Err(Error::Unavailable)
    } else {
        Ok(handle)
    }
}

unsafe extern "C" fn signal(data: Handle) {
    // SAFETY: the boxed sender outlives both callbacks, including during shutdown.
    let tx = unsafe { &*data.cast::<mpsc::SyncSender<()>>() };
    let _ = tx.try_send(());
}

unsafe extern "C" fn gl_render_signal(data: Handle) {
    // SAFETY: the boxed wakeup outlives both callbacks, including during shutdown.
    let wake = unsafe { &*data.cast::<GlWakeup>() };
    if wake.pip_active.load(Ordering::Relaxed) {
        wake.ctx.request_repaint_of(wake.pip_id);
    } else {
        wake.ctx.request_repaint();
    }
}

unsafe extern "C" fn gl_event_signal(data: Handle) {
    // SAFETY: the boxed wakeup outlives both callbacks, including during shutdown.
    let wake = unsafe { &*data.cast::<GlWakeup>() };
    if wake.pip_active.load(Ordering::Relaxed) {
        // Avoid waking a minimized root at 60 Hz (eframe sleeps 10ms per minimized pass).
        wake.ctx
            .request_repaint_after_for(Duration::from_millis(120), egui::ViewportId::ROOT);
    } else {
        wake.ctx.request_repaint();
    }
}

unsafe extern "C" fn gl_get_proc_address(ctx: Handle, name: *const c_char) -> Handle {
    if ctx.is_null() || name.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: ctx points to a live Box<GetProcAddress> until mpv_render_context_free returns.
    let loader = unsafe { &*ctx.cast::<GetProcAddress>() };
    let cstr = unsafe { CStr::from_ptr(name) };
    loader(cstr).cast_mut()
}

#[derive(Default)]
struct Surface {
    size: [usize; 2],
    latest: Option<Result<ColorImage, Error>>,
    stop: bool,
}

struct Renderer {
    api: &'static Api,
    render: Handle,
}

// SAFETY: the software renderer transfers exclusively to a single worker. It
// never calls client APIs, which could deadlock the playback thread.
unsafe impl Send for Renderer {}

impl Drop for Renderer {
    fn drop(&mut self) {
        // SAFETY: this is the only owner of the rendering context.
        unsafe {
            (self.api.mpv_render_context_set_update_callback)(self.render, None, ptr::null_mut());
            (self.api.mpv_render_context_free)(self.render);
        }
    }
}

impl Renderer {
    fn run(self, ctx: egui::Context, signal: mpsc::Receiver<()>, output: Arc<Mutex<Surface>>) {
        let mut size = [0; 2];
        let mut pixels = Vec::new();
        while signal.recv().is_ok() {
            let target = {
                let Ok(surface) = output.lock() else { break };
                if surface.stop {
                    break;
                }
                surface.size
            };
            // SAFETY: update and render are called only from this worker.
            let pending = unsafe { (self.api.mpv_render_context_update)(self.render) } & 1 != 0;
            if !target.contains(&0) && (pending || size != target) {
                size = target;
                let image = self.draw(&mut pixels, size);
                let Ok(mut surface) = output.lock() else {
                    break;
                };
                // Slow windows consume only the latest frame.
                surface.latest = Some(image);
            }
            ctx.request_repaint();
            ctx.request_repaint_of(crate::chrome::pip_viewport_id());
        }
    }

    fn draw(&self, pixels: &mut Vec<u32>, [w, h]: [usize; 2]) -> Result<ColorImage, Error> {
        let mut size = [w as c_int, h as c_int];
        let mut stride = w * 4;
        pixels.resize(w * h, 0);
        let mut params = [
            Param(17, size.as_mut_ptr().cast()),
            Param(18, c"rgb0".as_ptr().cast_mut().cast()),
            Param(19, ptr::from_mut(&mut stride).cast()),
            Param(20, pixels.as_mut_ptr().cast()),
            Param(0, ptr::null_mut()),
        ];
        // SAFETY: the SW_SIZE, SW_FORMAT, SW_STRIDE and SW_POINTER arguments
        // describe a writable, 4-byte aligned w*h slice for this call only.
        ok(unsafe { (self.api.mpv_render_context_render)(self.render, params.as_mut_ptr()) })?;
        let colors = pixels
            .iter()
            .map(|pixel| {
                let [r, g, b, _] = pixel.to_ne_bytes();
                Color32::from_rgb(r, g, b)
            })
            .collect();
        Ok(ColorImage::new([w, h], colors))
    }
}
