// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal Linux libmpv.so.2 bindings for the client and software render APIs.

use super::Error;
use egui::{Color32, ColorImage};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr,
    sync::{Arc, LazyLock, Mutex, mpsc},
    thread,
};

type Handle = *mut c_void;
type Callback = Option<unsafe extern "C" fn(Handle)>;

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: Handle,
}

#[repr(C)]
struct Param(c_int, Handle);

macro_rules! api {
    ($($name:ident($($arg:ty),*) $(-> $out:ty)?;)+) => {
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $out)?,)+
            _lib: Library,
        }

        impl Api {
            fn load() -> Result<Self, libloading::Error> {
                // SAFETY: signatures mirror libmpv v2 client.h and render.h.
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

pub(super) struct Client {
    api: &'static Api,
    handle: Handle,
    size: [usize; 2],
    surface: Arc<Mutex<Surface>>,
    // The address passed to libmpv stays stable until both callbacks are removed.
    notify: Box<mpsc::SyncSender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Client {
    pub fn open(ctx: &egui::Context) -> Result<Self, Error> {
        let api = API.as_ref().map_err(|&e| e)?;
        // SAFETY: the unique non-null handle is owned by Client immediately.
        let handle = unsafe { (api.mpv_create)() };
        if handle.is_null() {
            return Err(Error::Unavailable);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let mut client = Self {
            api,
            handle,
            size: [0; 2],
            surface: Arc::default(),
            notify: Box::new(tx),
            worker: None,
        };
        client.init(ctx.clone(), rx)?;
        Ok(client)
    }

    fn init(&mut self, ctx: egui::Context, rx: mpsc::Receiver<()>) -> Result<(), Error> {
        let lib = self.api;
        let hook = crate::youtube::mpv_options();
        for (key, value) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", if hook.is_some() { "yes" } else { "no" }),
            ("script-opts", hook.as_deref().unwrap_or("")),
            ("access-references", "no"),
            ("demuxer-lavf-o", "protocol_whitelist=file"),
            // Network overrides apply only to an explicit YouTube load.
            ("stream-lavf-o", "http_proxy="),
            ("vo", "libmpv"),
            // Software output cannot safely crop a rotated source. Rotate in the filter chain.
            ("video-rotate", "no"),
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
        // The software renderer needs frames in RAM. mpv falls back to CPU decoding if needed.
        let _ = self.set("hwdec", "auto-copy");
        for (id, name) in PROPERTIES.iter().enumerate() {
            // MPV_FORMAT_NONE only signals changes. Read the latest value on demand.
            ok(unsafe {
                (lib.mpv_observe_property)(self.handle, id as u64, string(name)?.as_ptr(), 0)
            })?;
        }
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
        let wake = ptr::from_ref(&*self.notify).cast_mut().cast();
        // SAFETY: callbacks only signal the bounded channel. Drop unregisters both.
        unsafe {
            (lib.mpv_set_wakeup_callback)(self.handle, Some(signal), wake);
            (lib.mpv_render_context_set_update_callback)(render, Some(signal), wake);
        }
        let surface = self.surface.clone();
        self.worker = Some(
            thread::Builder::new()
                .name("yucha-video".into())
                .spawn(move || {
                    renderer.run(ctx, rx, surface);
                })
                .map_err(|_| Error::Unavailable)?,
        );
        Ok(())
    }

    pub fn frame(&mut self, size: [usize; 2]) -> Option<Result<ColorImage, Error>> {
        let mut output = self.surface.lock().ok()?;
        if self.size != size {
            self.size = size;
            output.size = size;
            let _ = self.notify.try_send(());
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
        if let Some(worker) = self.worker.take() {
            self.surface.lock().unwrap_or_else(|e| e.into_inner()).stop = true;
            let _ = self.notify.try_send(());
            let _ = worker.join();
        }
        // SAFETY: the renderer was destroyed before the last client handle.
        unsafe { (self.api.mpv_terminate_destroy)(self.handle) }
    }
}

unsafe extern "C" fn signal(data: Handle) {
    // SAFETY: the boxed sender outlives both callbacks, including during shutdown.
    let tx = unsafe { &*data.cast::<mpsc::SyncSender<()>>() };
    let _ = tx.try_send(());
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
