// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! winit 0.30 ignores the window icon on Wayland. A standalone AppImage
//! may not have an installed desktop entry that a taskbar can look up.

use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use std::{
    io::Write,
    os::fd::AsFd,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_registry,
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::xdg::{
    shell::client::xdg_toplevel::XdgToplevel,
    toplevel_icon::v1::client::{
        xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1,
        xdg_toplevel_icon_v1::XdgToplevelIconV1,
    },
};
use winit::{platform::wayland::WindowExtWayland, window::Window};

// Gear Lever names the installed desktop file after the display name.
// Keep the packaged IDs for standalone AppImages, Flatpak and local builds.
pub fn app_id() -> &'static str {
    static ID: OnceLock<&str> = OnceLock::new();
    ID.get_or_init(|| {
        let Some(image) = std::env::var_os("APPIMAGE") else {
            return crate::APP_ID;
        };
        let source = std::env::var_os("GIO_LAUNCHED_DESKTOP_FILE");
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")));
        launcher(
            Path::new(&image),
            source.as_deref().map(Path::new),
            data.as_deref(),
        )
        .unwrap_or(crate::APP_ID)
    })
}

fn launcher(image: &Path, source: Option<&Path>, data: Option<&Path>) -> Option<&'static str> {
    let name = if cfg!(feature = "stable") {
        "yucha"
    } else {
        "yucha_dev"
    };
    if image.file_name()?.to_str()? != format!("{name}.appimage") {
        return None;
    }
    let desktop = format!("{name}.desktop");
    if let Some(path) = source {
        return (path.file_name()?.to_str()? == desktop).then_some(name);
    }
    // Some desktop launchers don't set GIO_LAUNCHED_DESKTOP_FILE.
    data?
        .join("applications")
        .join(desktop)
        .symlink_metadata()
        .ok()?
        .is_file()
        .then_some(name)
}

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore XdgToplevelIconManagerV1);
delegate_noop!(State: XdgToplevelIconV1);

// wl_shm ARGB8888 uses native-endian words with premultiplied color channels.
fn argb([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    let a = u32::from(a);
    let premultiply = |v: u8| (u32::from(v) * a + 127) / 255;
    ((a << 24) | (premultiply(r) << 16) | (premultiply(g) << 8) | premultiply(b)).to_ne_bytes()
}

pub fn set(window: &Window, image: &image::RgbaImage) -> Option<()> {
    let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
        return None;
    };
    let toplevel = window.xdg_toplevel()?;
    // SAFETY: winit owns both objects. The guest connection and all proxies
    // are dropped within this call while the borrowed window remains alive.
    #[allow(unsafe_code)]
    let (backend, id) = unsafe {
        (
            Backend::from_foreign_display(display.display.as_ptr().cast()),
            ObjectId::from_ptr(XdgToplevel::interface(), toplevel.as_ptr().cast()).ok()?,
        )
    };
    let conn = Connection::from_backend(backend);
    let window = XdgToplevel::from_id(&conn, id).ok()?;
    let (globals, queue) = registry_queue_init::<State>(&conn).ok()?;
    let qh = queue.handle();
    let manager = globals.bind::<XdgToplevelIconManagerV1, _, _>(&qh, 1..=1, ());
    let Ok(manager) = manager else {
        globals.destroy();
        return None;
    };
    let shm = globals.bind::<WlShm, _, _>(&qh, 1..=2, ());
    globals.destroy();
    let shm = shm.ok()?;

    let width = i32::try_from(image.width()).ok()?;
    if width == 0 || image.width() != image.height() {
        return None;
    }
    let pixels: Vec<_> = image.pixels().flat_map(|pixel| argb(pixel.0)).collect();
    let mut file = tempfile::tempfile().ok()?;
    file.write_all(&pixels).ok()?;
    let pool = shm.create_pool(file.as_fd(), pixels.len().try_into().ok()?, &qh, ());
    let buffer = pool.create_buffer(0, width, width, width * 4, Format::Argb8888, &qh, ());
    let icon = manager.create_icon(&qh, ());
    icon.set_name(crate::APP_ID.to_owned());
    icon.add_buffer(&buffer, 1);
    manager.set_icon(&window, Some(&icon));
    icon.destroy();
    buffer.destroy();
    pool.destroy();
    if shm.version() >= 2 {
        shm.release();
    }
    manager.destroy();
    conn.flush().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_installed_launcher_overrides_the_app_id() {
        let data = tempfile::tempdir().unwrap();
        let applications = data.path().join("applications");
        std::fs::create_dir(&applications).unwrap();
        let (name, other) = if cfg!(feature = "stable") {
            ("yucha", "yucha_dev")
        } else {
            ("yucha_dev", "yucha")
        };
        let image = PathBuf::from(format!("/apps/{name}.appimage"));
        assert_eq!(launcher(&image, None, Some(data.path())), None);
        let source = applications.join(format!("{name}.desktop"));
        assert_eq!(launcher(&image, Some(&source), None), Some(name));
        assert_eq!(
            launcher(&image, Some(Path::new("other.desktop")), None),
            None
        );
        for id in [name, other] {
            std::fs::write(applications.join(format!("{id}.desktop")), "").unwrap();
        }
        assert_eq!(launcher(&image, None, Some(data.path())), Some(name));
        assert_eq!(
            launcher(
                Path::new(&format!("/apps/{other}.appimage")),
                None,
                Some(data.path())
            ),
            None
        );
        assert_eq!(
            launcher(
                Path::new("/apps/Yucha-x86_64.AppImage"),
                None,
                Some(data.path())
            ),
            None
        );
    }

    #[test]
    fn icon_pixels_preserve_the_channels_and_premultiply_transparency() {
        assert_eq!(u32::from_ne_bytes(argb([1, 2, 3, 255])), 0xff010203);
        assert_eq!(u32::from_ne_bytes(argb([255, 128, 64, 128])), 0x80804020);
        assert_eq!(u32::from_ne_bytes(argb([20, 200, 30, 0])), 0);
    }
}
