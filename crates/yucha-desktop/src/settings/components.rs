// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::View;
use egui::Ui;
use std::{path::Path, sync::OnceLock};

struct Component {
    label: u32,
    name: &'static str,
    version: String,
    license: &'static str,
    url: &'static str,
}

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
    let rust = std::fs::read_to_string(docs.join("rust/packages.txt")).unwrap_or_default();
    let tools = std::fs::read_to_string(docs.join("yt-dlp/versions.txt")).unwrap_or_default();
    let tool = |name| {
        tools
            .lines()
            .filter_map(|s| s.split_once(' '))
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.to_owned())
    };
    let egui = rust
        .lines()
        .filter_map(|line| line.split_once('\t')?.0.strip_prefix("egui-"))
        .find(|v| v.starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_owned);
    [
        (
            78,
            "egui",
            egui,
            "MIT / Apache-2.0",
            "https://github.com/emilk/egui",
        ),
        (
            150,
            "libmpv",
            version(&packages, "mpv"),
            "GPL-2.0+",
            "https://github.com/mpv-player/mpv",
        ),
        (
            151,
            "Syncplay",
            Some(syncplay_client::PROTOCOL_VERSION.to_owned()),
            "Apache-2.0",
            "https://github.com/Syncplay/syncplay",
        ),
        (
            9613,
            "FFmpeg",
            version(&packages, "ffmpeg"),
            "LGPL-2.1+ / GPL-2.0+",
            "https://ffmpeg.org",
        ),
        (
            9614,
            "yt-dlp",
            tool("yt-dlp"),
            "Unlicense",
            "https://github.com/yt-dlp/yt-dlp",
        ),
        (
            9615,
            "QuickJS-NG",
            tool("QuickJS-NG"),
            "MIT",
            "https://github.com/quickjs-ng/quickjs",
        ),
    ]
    .into_iter()
    .map(|(label, name, version, license, url)| Component {
        label,
        name,
        version: version.unwrap_or_default(),
        license,
        url,
    })
    .collect()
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
    for part in components {
        view.row(ui, part.label, 100., |ui| {
            let label = egui::RichText::new(part.name).color(view.p.text);
            ui.hyperlink_to(label, part.url)
                .on_hover_text(format!("{} {}\n{}", part.name, part.version, part.license));
        });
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
        std::fs::create_dir_all(docs.join("rust")).unwrap();
        std::fs::write(
            docs.join("rust/packages.txt"),
            "egui-winit-9.9.9\tMIT\negui-0.38.1\tMIT\n",
        )
        .unwrap();
        let list = list(dir.path());
        assert_eq!(
            list.iter().map(|c| c.name).collect::<Vec<_>>(),
            [
                "egui",
                "libmpv",
                "Syncplay",
                "FFmpeg",
                "yt-dlp",
                "QuickJS-NG"
            ]
        );
        assert_eq!(list[0].version, "0.38.1");
        assert_eq!(list[3].version, "8.0.1");
        assert!(list.iter().all(|c| !c.version.is_empty()
            && c.url.starts_with("https://")
            && !c.license.is_empty()));
    }
}
