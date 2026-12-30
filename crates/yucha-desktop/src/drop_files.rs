// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! winit 0.30 emits no Wayland drops and only understands text/uri-list on X11.
//! Keep its ordinary events, and accept file-manager and document portal offers.

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::{
    io::Read,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

const URI: &str = "text/uri-list";
const KDE: &str = "application/x-kde4-urilist";
const PORTAL: &str = "application/vnd.portal.filetransfer";
const LIMIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

fn preferred(has: impl Fn(&str) -> bool) -> Option<&'static str> {
    let order = if has(PORTAL) && std::path::Path::new("/.flatpak-info").exists() {
        [PORTAL, URI, KDE]
    } else {
        [URI, KDE, PORTAL]
    };
    order.into_iter().find(|mime| has(mime))
}

fn raw_local(text: &str) -> Option<PathBuf> {
    if text.contains('\0') {
        return None;
    }
    let path = if text.starts_with("file:") {
        let url = url::Url::parse(text).ok()?;
        if url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        url.to_file_path().ok()?
    } else {
        PathBuf::from(text)
    };
    (path.is_absolute() && path.to_str().is_some()).then_some(path)
}

#[cfg(test)]
fn local(text: &str) -> Option<PathBuf> {
    raw_local(text).filter(|p| p.is_file())
}

pub(super) struct DropBatch {
    pub files: Vec<PathBuf>,
    /// Unreadable paths dropped into a Flatpak sandbox, grouped by parent folder.
    pub sandbox_folders: Vec<(PathBuf, Vec<String>)>,
    pub choose_files: bool,
}

fn collect_paths(raw_list: impl IntoIterator<Item = PathBuf>) -> DropBatch {
    let sandbox = std::path::Path::new("/.flatpak-info").exists();
    let docs = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .map(|d| d.join("doc"));
    let mut files = Vec::new();
    let mut folders: std::collections::BTreeMap<PathBuf, Vec<String>> = Default::default();
    let mut choose_files = false;
    for path in raw_list {
        if path.is_file() {
            files.push(path);
        } else if sandbox
            && !docs.as_ref().is_some_and(|d| path.starts_with(d))
            && !path.starts_with("/run/flatpak/doc")
            && let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Some(name) = name.to_str()
            && !name.is_empty()
        {
            folders
                .entry(parent.to_path_buf())
                .or_default()
                .push(name.to_owned());
        } else {
            choose_files = true;
        }
    }
    DropBatch {
        files,
        sandbox_folders: folders.into_iter().collect(),
        choose_files,
    }
}

#[cfg(test)]
fn paths(data: &[u8]) -> Vec<PathBuf> {
    raw_paths(data)
        .into_iter()
        .filter(|p| p.is_file())
        .collect()
}

fn raw_paths(data: &[u8]) -> Vec<PathBuf> {
    data.split(|b| *b == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok())
        .filter_map(|s| raw_local(s.trim_end_matches(['\r', '\0'])))
        .collect()
}

async fn retrieve(key: &str) -> Option<Vec<String>> {
    let connection = zbus::Connection::session().await.ok()?;
    let options = std::collections::HashMap::<&str, zbus::Variant<'_>>::new();
    connection
        .call_method(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            Some("org.freedesktop.portal.FileTransfer"),
            "RetrieveFiles",
            &(key, options),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()
}

fn portal_paths(data: &[u8]) -> Option<Vec<PathBuf>> {
    let key = std::str::from_utf8(data).ok()?.trim_end_matches('\0');
    if key.is_empty() || key.len() > 4096 || key.chars().any(char::is_control) {
        return None;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let files = runtime.block_on(async {
        tokio::time::timeout(TIMEOUT, retrieve(key))
            .await
            .ok()
            .flatten()
    })?;
    Some(files.iter().filter_map(|file| raw_local(file)).collect())
}

enum Payload {
    Bytes(Vec<u8>),
    Pipe(UnixStream),
}

impl Payload {
    fn files(self, mime: &str) -> Vec<PathBuf> {
        let data = match self {
            Self::Bytes(data) => data,
            Self::Pipe(mut socket) => {
                let deadline = Instant::now() + TIMEOUT;
                let mut data = Vec::new();
                let mut buf = [0; 8192];
                loop {
                    if socket
                        .set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))
                        .is_err()
                    {
                        return Vec::new();
                    }
                    match socket.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) if data.len() + n <= LIMIT => data.extend_from_slice(&buf[..n]),
                        _ => return Vec::new(),
                    }
                }
                data
            }
        };
        if data.len() > LIMIT {
            return Vec::new();
        }
        match mime {
            PORTAL => portal_paths(&data).unwrap_or_default(),
            URI | KDE => raw_paths(&data),
            _ => Vec::new(),
        }
    }
}

type Incoming = (Payload, &'static str);

enum Backend {
    X11(Box<x11::Target>),
    Wayland(Box<wayland::Target>),
}

impl Backend {
    fn new(frame: &eframe::Frame) -> Option<Self> {
        match frame.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(window) => x11::Target::new(window.window.try_into().ok()?)
                .ok()
                .map(Box::new)
                .map(Self::X11),
            RawWindowHandle::Xcb(window) => x11::Target::new(window.window.get())
                .ok()
                .map(Box::new)
                .map(Self::X11),
            RawWindowHandle::Wayland(window) => {
                let RawDisplayHandle::Wayland(display) = frame.display_handle().ok()?.as_raw()
                else {
                    return None;
                };
                // SAFETY: this is winit's live wl_display. The root eframe app
                // drops its Listener (joining the guest queue thread) before
                // winit drops the display. File readers never own Wayland objects.
                #[allow(unsafe_code)]
                let backend = unsafe {
                    wayland_client::backend::Backend::from_foreign_display(
                        display.display.as_ptr().cast(),
                    )
                };
                Some(Self::Wayland(Box::new(wayland::Target::new(
                    backend,
                    window.surface.as_ptr() as usize,
                ))))
            }
            _ => None,
        }
    }
}

// Neither the XdndProxy nor the guest Wayland queue wakes egui on its own.
// Service them without repainting a paused video or waiting for mouse input.
struct Listener {
    incoming: mpsc::Receiver<Incoming>,
    done: mpsc::Sender<Option<bool>>,
    task: Option<std::thread::JoinHandle<()>>,
}

impl Listener {
    fn start(mut backend: Backend, ctx: egui::Context) -> Option<Self> {
        let (send, incoming) = mpsc::channel();
        let (done, answers) = mpsc::channel();
        let task = std::thread::Builder::new()
            .name("yucha-dnd".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    answers.recv_timeout(Duration::from_millis(32))
                {
                    let packet = match &mut backend {
                        Backend::Wayland(target) => target.poll(),
                        Backend::X11(target) => target.poll(),
                    };
                    if let Some(packet) = packet {
                        if send.send(packet).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                        // Keep the offer alive until the portal has answered.
                        // Window teardown sends None even with a reader in flight.
                        let Ok(Some(accepted)) = answers.recv() else {
                            return;
                        };
                        match &mut backend {
                            Backend::Wayland(target) => target.finish(accepted),
                            Backend::X11(target) => target.finish(accepted),
                        }
                    }
                }
            })
            .ok()?;
        Some(Self {
            incoming,
            done,
            task: Some(task),
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.done.send(None);
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}

#[derive(Default)]
pub(super) struct Drops {
    listener: std::cell::OnceCell<Option<Listener>>,
    pending: Option<Pending>,
}

struct Pending {
    image: bool,
    mime: &'static str,
    receiver: mpsc::Receiver<Vec<PathBuf>>,
}

impl Drops {
    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        image: bool,
    ) -> Result<DropBatch, u32> {
        let events = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        let mut raw = events
            .iter()
            .filter_map(|f| f.path().to_str().and_then(raw_local))
            .collect::<Vec<_>>();
        if !events.is_empty() && raw.is_empty() {
            return Err(172);
        }
        let Some(listener) = self
            .listener
            .get_or_init(|| Listener::start(Backend::new(frame)?, ctx.clone()))
        else {
            return Ok(collect_paths(raw));
        };
        if let Ok((payload, mime)) = listener.incoming.try_recv() {
            let (sender, receiver) = mpsc::channel();
            let repaint = ctx.clone();
            let _ = std::thread::Builder::new()
                .name("yucha-drop".into())
                .spawn(move || {
                    let _ = sender.send(payload.files(mime));
                    repaint.request_repaint();
                });
            self.pending = Some(Pending {
                image,
                mime,
                receiver,
            });
        }
        if let Some(pending) = &self.pending {
            let mut received = match pending.receiver.try_recv() {
                Ok(batch) => batch,
                Err(mpsc::TryRecvError::Disconnected) => Vec::new(),
                Err(mpsc::TryRecvError::Empty) => return Ok(collect_paths(raw)),
            };
            let accepted = pending.image == image && !received.is_empty();
            let warning = if pending.mime == PORTAL { 171 } else { 172 };
            if accepted {
                raw.append(&mut received);
            }
            let _ = listener.done.send(Some(accepted));
            self.pending = None;
            if !accepted && raw.is_empty() {
                return Err(warning);
            }
        }
        Ok(collect_paths(raw))
    }
}

mod x11 {
    use super::{Incoming, Instant, KDE, LIMIT, Payload, TIMEOUT, URI, preferred};
    use x11rb::{
        connection::Connection,
        protocol::{
            Event,
            xproto::{
                Atom, AtomEnum, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask,
                Window, WindowClass,
            },
        },
        rust_connection::RustConnection,
        wrapper::ConnectionExt as _,
    };

    x11rb::atom_manager! {
        Atoms: AtomsCookie {
            XdndAware, XdndProxy, XdndEnter, XdndLeave, XdndPosition, XdndDrop, XdndStatus,
            XdndFinished, XdndTypeList, XdndSelection, XdndActionCopy, YUCHA_DROP,
            Uri: b"text/uri-list",
            Kde: b"application/x-kde4-urilist",
            Portal: b"application/vnd.portal.filetransfer",
        }
    }

    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

    pub(super) struct Target {
        conn: RustConnection,
        window: Window,
        proxy: Window,
        atoms: Atoms,
        source: Window,
        format: Option<(&'static str, Atom)>,
        requested: Option<Instant>,
    }

    impl Target {
        pub fn new(window: Window) -> Result<Self> {
            let (conn, _) = x11rb::connect(None)?;
            let atoms = Atoms::new(&conn)?.reply()?;
            let proxy = conn.generate_id()?;
            conn.create_window(
                0,
                proxy,
                window,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new(),
            )?
            .check()?;
            conn.change_property32(
                x11rb::protocol::xproto::PropMode::REPLACE,
                proxy,
                atoms.XdndAware,
                AtomEnum::ATOM,
                &[5],
            )?
            .check()?;
            // Xdnd requires a self-referencing proxy. Sources that don't use
            // XdndProxy still reach the window's normal winit handler.
            for target in [proxy, window] {
                conn.change_property32(
                    x11rb::protocol::xproto::PropMode::REPLACE,
                    target,
                    atoms.XdndProxy,
                    AtomEnum::WINDOW,
                    &[proxy],
                )?
                .check()?;
            }
            Ok(Self {
                conn,
                window,
                proxy,
                atoms,
                source: 0,
                format: None,
                requested: None,
            })
        }

        fn reply(&self, kind: Atom, accepted: bool) {
            let action = if accepted {
                self.atoms.XdndActionCopy
            } else {
                0
            };
            let data = if kind == self.atoms.XdndStatus {
                [self.window, u32::from(accepted), 0, 0, action]
            } else {
                [self.window, u32::from(accepted), action, 0, 0]
            };
            let message = ClientMessageEvent::new(32, self.source, kind, data);
            let _ = self
                .conn
                .send_event(false, self.source, EventMask::NO_EVENT, message);
            let _ = self.conn.flush();
        }

        pub fn finish(&mut self, accepted: bool) {
            if self.source != 0 {
                self.reply(self.atoms.XdndFinished, accepted);
            }
            self.requested = None;
            self.source = 0;
            self.format = None;
        }

        pub fn poll(&mut self) -> Option<Incoming> {
            if self
                .requested
                .is_some_and(|start| start.elapsed() >= TIMEOUT)
            {
                self.finish(false);
            }
            let a = &self.atoms;
            for _ in 0..64 {
                match self.conn.poll_for_event().ok()?? {
                    Event::ClientMessage(event)
                        if event.format == 32
                            && self.requested.is_none()
                            && (event.window == self.window || event.window == self.proxy) =>
                    {
                        let data = event.data.as_data32();
                        let source = data[0];
                        if event.type_ == a.XdndEnter {
                            self.source = source;
                            self.format = None;
                            let offered = if data[1] & 1 == 0 {
                                data[2..].to_vec()
                            } else {
                                self.conn
                                    .get_property(
                                        false,
                                        source,
                                        a.XdndTypeList,
                                        AtomEnum::ATOM,
                                        0,
                                        256,
                                    )
                                    .ok()?
                                    .reply()
                                    .ok()?
                                    .value32()?
                                    .collect()
                            };
                            let atom = |t: &str| match t {
                                URI => a.Uri,
                                KDE => a.Kde,
                                _ => a.Portal,
                            };
                            self.format =
                                preferred(|t| offered.contains(&atom(t))).map(|t| (t, atom(t)));
                        } else if source != self.source {
                            continue;
                        } else if event.type_ == a.XdndPosition {
                            self.reply(a.XdndStatus, self.format.is_some());
                        } else if event.type_ == a.XdndLeave {
                            self.source = 0;
                            self.format = None;
                        } else if event.type_ == a.XdndDrop {
                            let Some((_, target)) = self.format else {
                                self.finish(false);
                                return None;
                            };
                            if self
                                .conn
                                .get_selection_owner(a.XdndSelection)
                                .ok()?
                                .reply()
                                .ok()?
                                .owner
                                != source
                            {
                                self.finish(false);
                                return None;
                            }
                            self.conn
                                .convert_selection(
                                    self.proxy,
                                    a.XdndSelection,
                                    target,
                                    a.YUCHA_DROP,
                                    data[2],
                                )
                                .ok()?;
                            self.conn.flush().ok()?;
                            self.requested = Some(Instant::now());
                        }
                    }
                    Event::SelectionNotify(event)
                        if self.requested.is_some()
                            && event.requestor == self.proxy
                            && event.selection == a.XdndSelection =>
                    {
                        let (mime, atom) = self.format?;
                        if event.property != a.YUCHA_DROP || event.target != atom {
                            self.finish(false);
                            return None;
                        }
                        let response = self
                            .conn
                            .get_property(
                                true,
                                self.proxy,
                                a.YUCHA_DROP,
                                AtomEnum::ANY,
                                0,
                                (LIMIT / 4) as u32,
                            )
                            .ok()?
                            .reply()
                            .ok()?;
                        if response.bytes_after != 0 || response.format != 8 {
                            self.finish(false);
                            return None;
                        }
                        return Some((Payload::Bytes(response.value), mime));
                    }
                    _ => (),
                }
            }
            None
        }
    }
}

mod wayland {
    use super::{Incoming, KDE, PORTAL, Payload, URI, UnixStream, preferred};
    use std::{os::fd::AsFd, sync::Mutex};
    use wayland_client::{
        Connection, Dispatch, EventQueue, Proxy, QueueHandle,
        backend::Backend,
        delegate_noop, event_created_child,
        protocol::{
            wl_data_device::{self, WlDataDevice},
            wl_data_device_manager::{DndAction, WlDataDeviceManager},
            wl_data_offer::{self, WlDataOffer},
            wl_registry::{self, WlRegistry},
            wl_seat::WlSeat,
        },
    };

    type Types = Mutex<Vec<String>>;

    pub(super) struct Target {
        queue: EventQueue<State>,
        state: State,
    }

    #[derive(Default)]
    struct State {
        surface: usize,
        manager: Option<WlDataDeviceManager>,
        seats: Vec<(u32, WlSeat, Option<WlDataDevice>)>,
        drag: Option<(WlDataOffer, &'static str)>,
        receiving: Option<WlDataOffer>,
        incoming: Option<Incoming>,
    }

    impl Target {
        pub fn new(backend: Backend, surface: usize) -> Self {
            let conn = Connection::from_backend(backend);
            let queue = conn.new_event_queue();
            conn.display().get_registry(&queue.handle(), ());
            let _ = queue.flush();
            Self {
                queue,
                state: State {
                    surface,
                    ..Default::default()
                },
            }
        }

        pub fn poll(&mut self) -> Option<Incoming> {
            // winit reads the display socket. Dispatch only this guest queue.
            self.queue.dispatch_pending(&mut self.state).ok()?;
            self.queue.flush().ok()?;
            self.state.incoming.take()
        }

        pub fn finish(&mut self, accepted: bool) {
            if let Some(offer) = self.state.receiving.take() {
                if accepted && offer.version() >= 3 {
                    offer.finish();
                }
                offer.destroy();
                let _ = self.queue.flush();
            }
        }
    }

    impl Dispatch<WlRegistry, ()> for State {
        fn event(
            s: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            match event {
                wl_registry::Event::Global {
                    name,
                    interface,
                    version,
                } => {
                    match interface.as_str() {
                        "wl_seat" => {
                            s.seats
                                .push((name, registry.bind(name, version.min(5), qh, ()), None))
                        }
                        "wl_data_device_manager" => {
                            s.manager = Some(registry.bind(name, version.min(3), qh, ()))
                        }
                        _ => return,
                    }
                    if let Some(manager) = &s.manager {
                        for (_, seat, device) in &mut s.seats {
                            device.get_or_insert_with(|| manager.get_data_device(seat, qh, ()));
                        }
                    }
                }
                wl_registry::Event::GlobalRemove { name } => {
                    if let Some(index) = s.seats.iter().position(|(id, _, _)| *id == name) {
                        let (_, seat, device) = s.seats.swap_remove(index);
                        if let Some(device) = device
                            && device.version() >= 2
                        {
                            device.release();
                        }
                        if seat.version() >= 5 {
                            seat.release();
                        }
                    }
                }
                _ => (),
            }
        }
    }

    delegate_noop!(State: ignore WlSeat);
    delegate_noop!(State: ignore WlDataDeviceManager);

    impl Dispatch<WlDataOffer, Types> for State {
        fn event(
            _: &mut Self,
            _: &WlDataOffer,
            event: wl_data_offer::Event,
            types: &Types,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_data_offer::Event::Offer { mime_type } = event
                && matches!(mime_type.as_str(), URI | KDE | PORTAL)
                && let Ok(mut list) = types.lock()
                && !list.contains(&mime_type)
            {
                list.push(mime_type);
            }
        }
    }

    impl Dispatch<WlDataDevice, ()> for State {
        event_created_child!(State, WlDataDevice, [0 => (WlDataOffer, Types::default())]);
        fn event(
            s: &mut Self,
            _: &WlDataDevice,
            event: wl_data_device::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use wl_data_device::Event;
            match event {
                Event::Selection { id: Some(offer) } => offer.destroy(),
                Event::Enter {
                    serial,
                    surface,
                    id: Some(offer),
                    ..
                } => {
                    let mime = offer.data::<Types>().and_then(|types| {
                        let list = types.lock().ok()?;
                        preferred(|t| list.iter().any(|v| v == t))
                    });
                    if let Some(mime) = mime
                        && s.receiving.is_none()
                        && surface.id().as_ptr() as usize == s.surface
                    {
                        if offer.version() >= 3 {
                            offer.set_actions(DndAction::Copy, DndAction::Copy);
                        }
                        offer.accept(serial, Some(mime.into()));
                        s.drag = Some((offer, mime));
                    } else {
                        offer.accept(serial, None);
                        offer.destroy();
                    }
                }
                Event::Leave => {
                    if let Some((offer, _)) = s.drag.take() {
                        offer.destroy();
                    }
                }
                Event::Drop => {
                    if let Some((offer, mime)) = s.drag.take() {
                        let Ok((read, write)) = UnixStream::pair() else {
                            offer.destroy();
                            return;
                        };
                        offer.receive(mime.into(), write.as_fd());
                        s.receiving = Some(offer);
                        s.incoming = Some((Payload::Pipe(read), mime));
                    }
                }
                _ => (),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_file_list_decodes_each_local_uri_once() {
        let temp = tempfile::tempdir().unwrap();
        let docs = temp.path().join("doc/a4bf");
        std::fs::create_dir_all(&docs).unwrap();
        let first = docs.join("Видео 2 #50% %2F.mkv");
        let second = docs.join("Фото для темы.jpg");
        std::fs::write(&first, []).unwrap();
        std::fs::write(&second, []).unwrap();
        let uri = url::Url::from_file_path(&first).unwrap();
        let other = url::Url::from_file_path(&second).unwrap();
        let offer = format!(
            "#ignore\r\n{uri}\r\nfile://remote{}\nhttps://host/name.mkv\nfile://localhost{}\n\0",
            uri.path(),
            other.path()
        );
        assert_eq!(paths(offer.as_bytes()), [first, second]);
        assert_eq!(local(docs.to_str().unwrap()), None);
        assert!(local("movie.mkv").is_none());
        assert!(local("file:///bad%00path").is_none());
        assert!(local("file:///does/not/exist").is_none());
    }

    #[test]
    fn offers_only_accept_known_file_types_and_bounded_data() {
        assert_eq!(preferred(|t| t == KDE), Some(KDE));
        assert_eq!(preferred(|t| t == PORTAL), Some(PORTAL));
        assert_eq!(preferred(|t| t == "text/plain"), None);
        assert!(portal_paths(b"").is_none());
        assert!(portal_paths(b"invalid\nkey").is_none());
        assert!(Payload::Bytes(vec![0; LIMIT + 1]).files(URI).is_empty());
    }

    #[test]
    fn collect_paths_separates_readable_files_from_unreadable_entries() {
        let temp = tempfile::tempdir().unwrap();
        let existing = temp.path().join("clip.mkv");
        std::fs::write(&existing, []).unwrap();
        let missing = temp.path().join("missing.mkv");
        let batch = collect_paths([existing.clone(), missing]);
        assert_eq!(batch.files, vec![existing]);
        assert!(batch.choose_files || !batch.sandbox_folders.is_empty());
    }
}
