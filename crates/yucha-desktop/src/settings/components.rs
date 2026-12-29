// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::View;
use egui::{RichText, Ui};
use std::{path::Path, sync::OnceLock};

struct Component {
    name: &'static str,
    version: String,
    license: &'static str,
    url: &'static str,
}

const DUAL: &str = "MIT / Apache-2.0";
const RUST: &[(&str, &str, &str)] = &[
    ("egui", DUAL, "https://github.com/emilk/egui"),
    (
        "eframe",
        DUAL,
        "https://github.com/emilk/egui/tree/main/crates/eframe",
    ),
    (
        "winit",
        "Apache-2.0",
        "https://github.com/rust-windowing/winit",
    ),
    (
        "wayland-client",
        "MIT",
        "https://github.com/smithay/wayland-rs",
    ),
    (
        "wayland-protocols",
        "MIT",
        "https://github.com/smithay/wayland-rs",
    ),
    ("x11rb", DUAL, "https://github.com/psychon/x11rb"),
    ("fontique", DUAL, "https://github.com/linebender/parley"),
    (
        "material-colors",
        DUAL,
        "https://github.com/Aiving/material-colors",
    ),
    ("image", DUAL, "https://github.com/image-rs/image"),
    ("rfd", "MIT", "https://github.com/PolyMeilex/rfd"),
    (
        "cookie-scoop",
        "MIT",
        "https://github.com/jimmystridh/cookie-scoop",
    ),
    ("reqwest", DUAL, "https://github.com/seanmonstar/reqwest"),
    ("tokio", "MIT", "https://github.com/tokio-rs/tokio"),
    ("zbus", "MIT", "https://github.com/z-galaxy/zbus"),
    (
        "libloading",
        "ISC",
        "https://github.com/nagisa/rust_libloading",
    ),
    (
        "tokio-rustls",
        DUAL,
        "https://github.com/rustls/tokio-rustls",
    ),
    ("serde", DUAL, "https://github.com/serde-rs/serde"),
    ("serde_json", DUAL, "https://github.com/serde-rs/json"),
    ("url", DUAL, "https://github.com/servo/rust-url"),
];

fn version(packages: &str, source: &str) -> Option<String> {
    let ver = packages
        .lines()
        .filter_map(|s| s.split_once('\t')?.1.split_once(' '))
        .find(|(name, _)| *name == source)?
        .1;
    let upstream = ver.rsplit(':').next()?.split('-').next()?;
    Some(upstream.to_owned())
}

fn list(usr: &Path) -> Vec<Component> {
    let docs = usr.join("share/doc/yucha");
    let packages = std::fs::read_to_string(docs.join("ubuntu-packages.txt")).unwrap_or_default();
    let mut result = Vec::new();
    for (name, source, license, url) in [
        (
            "libmpv",
            "mpv",
            "GPL-2.0+",
            "https://github.com/mpv-player/mpv",
        ),
        (
            "FFmpeg",
            "ffmpeg",
            "LGPL-2.1+ / GPL-2.0+",
            "https://ffmpeg.org",
        ),
        (
            "libass",
            "libass",
            "ISC",
            "https://github.com/libass/libass",
        ),
        (
            "libplacebo",
            "libplacebo",
            "LGPL-2.1+",
            "https://code.videolan.org/videolan/libplacebo",
        ),
        ("Lua", "lua5.2", "MIT", "https://www.lua.org"),
    ] {
        if let Some(version) = version(&packages, source) {
            result.push(Component {
                name,
                version,
                license,
                url,
            });
        }
    }
    let tools = std::fs::read_to_string(docs.join("yt-dlp/versions.txt")).unwrap_or_default();
    for (name, license, url) in [
        ("yt-dlp", "Unlicense", "https://github.com/yt-dlp/yt-dlp"),
        ("QuickJS-NG", "MIT", "https://github.com/quickjs-ng/quickjs"),
        ("Python", "PSF-2.0", "https://www.python.org"),
    ] {
        if let Some((_, ver)) = tools
            .lines()
            .filter_map(|s| s.split_once(' '))
            .find(|(n, _)| *n == name)
        {
            result.push(Component {
                name,
                version: ver.to_owned(),
                license,
                url,
            });
        }
    }
    let manifest = concat!(
        include_str!("../../Cargo.toml"),
        "\n",
        include_str!("../../../syncplay-client/Cargo.toml")
    );
    for &(name, license, url) in RUST {
        let version = manifest
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(" = ")?;
                (key == name).then_some(())?;
                Some(value.split_once("\"=")?.1.split('"').next()?.to_owned())
            })
            .unwrap_or_default();
        result.push(Component {
            name,
            version,
            license,
            url,
        });
    }
    result
}

pub(super) fn show(view: &View<'_>, ui: &mut Ui) {
    static LIST: OnceLock<Vec<Component>> = OnceLock::new();
    let components = LIST.get_or_init(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        let usr = exe
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("/usr"));
        list(usr)
    });
    let row = |ui: &mut Ui, name: &str, version: &str, license: &str, url: &str| {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8., 3.);
                ui.horizontal_wrapped(|ui| {
                    ui.hyperlink_to(RichText::new(name).font(crate::sidebar::bold(14.)), url);
                    ui.label(version);
                    ui.colored_label(view.p.muted, license);
                });
            });
    };
    row(
        ui,
        &view.lang.tr(9610),
        syncplay_client::PROTOCOL_VERSION,
        "Apache-2.0",
        "https://github.com/Syncplay/syncplay",
    );
    for component in components {
        row(
            ui,
            component.name,
            &component.version,
            component.license,
            component.url,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn component_versions_follow_the_shipped_packages() {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("share/doc/yucha");
        std::fs::create_dir_all(docs.join("yt-dlp")).unwrap();
        std::fs::write(
            docs.join("ubuntu-packages.txt"),
            "libmpv2 0.41.0-1\tmpv 0.41.0-1\nlibavcodec62 7:8.0.1-2\tffmpeg 7:8.0.1-2\n",
        )
        .unwrap();
        std::fs::write(
            docs.join("yt-dlp/versions.txt"),
            "yt-dlp 2026.12.12\nQuickJS-NG 0.19.0\nPython 3.14\n",
        )
        .unwrap();
        let list = list(dir.path());
        assert_eq!(list.len(), RUST.len() + 5);
        assert_eq!(list[1].version, "8.0.1");
        assert!(list.iter().all(|c| !c.version.is_empty()
            && c.url.starts_with("https://")
            && !c.license.is_empty()));
    }
}
