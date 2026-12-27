// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read the current Plasma activity via D-Bus. Older shells expose only their KConfig files.

use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

use material_colors::color::Rgb;
use tokio::runtime::Runtime;
use url::Url;
use zbus::{Connection, OwnedVariant, connection::Builder};

#[derive(Default)]
pub(super) struct Desktop {
    pub dark: Option<bool>,
    pub accent: Option<Rgb>,
    pub wallpaper: Option<PathBuf>,
}

pub(super) struct Reader {
    bus: Option<(Runtime, Connection)>,
    config: Option<PathBuf>,
    plasma: bool,
}

impl Reader {
    pub fn new() -> Self {
        let config = env::var_os("XDG_CONFIG_HOME")
            .filter(|_| env::var_os("FLATPAK_ID").is_none())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")));
        let plasma = env::var("XDG_CURRENT_DESKTOP").map_or_else(
            |_| {
                config
                    .as_ref()
                    .is_some_and(|p| p.join("kdeglobals").is_file() || p.join(APPLETS).is_file())
            },
            |v| v.split(':').any(|s| s.eq_ignore_ascii_case("KDE")),
        ) || env::var_os("KDE_FULL_SESSION").is_some();
        Self {
            bus: connect(),
            config,
            plasma,
        }
    }

    pub fn read(&self, image: bool) -> Desktop {
        let mut state = match &self.bus {
            Some((rt, bus)) => rt.block_on(query(bus, self.plasma, image)),
            None => Desktop::default(),
        };
        if self.plasma
            && let Some(base) = &self.config
        {
            if state.dark.is_none() || (image && state.accent.is_none()) {
                state.merge_globals(&read(base, "kdeglobals"));
            }
            if image && state.wallpaper.is_none() {
                let activity = read(base, "kactivitymanagerdrc");
                let current = key(&activity, "main", "currentActivity");
                state.wallpaper = plasma_image(&read(base, APPLETS), current);
            }
        }
        if let Some(path) = state.wallpaper.as_ref().filter(|p| p.is_dir()) {
            state.wallpaper = package_image(path, state.dark == Some(true));
        }
        state
    }
}

fn connect() -> Option<(Runtime, Connection)> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let builder = Builder::session().method_timeout(Duration::from_millis(650));
    let bus = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(1), builder.build())
            .await
            .ok()?
            .ok()
    })?;
    Some((rt, bus))
}

type Dict = HashMap<String, OwnedVariant>;

async fn query(bus: &Connection, plasma: bool, image: bool) -> Desktop {
    let mut state = Desktop::default();
    let mut groups = vec!["org.freedesktop.appearance"];
    if image && !plasma {
        groups.push("org.gnome.desktop.background");
    }
    if let Ok(msg) = bus
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Settings"),
            "ReadAll",
            &(groups,),
        )
        .await
        && let Ok(mut settings) = msg.body().deserialize::<HashMap<String, Dict>>()
    {
        if let Some(mut style) = settings.remove("org.freedesktop.appearance") {
            state.dark = match style
                .remove("color-scheme")
                .and_then(|v| u32::try_from(v).ok())
            {
                Some(1) => Some(true),
                Some(2) => Some(false),
                _ => None,
            };
            state.accent = style
                .remove("accent-color")
                .and_then(|v| <(f64, f64, f64)>::try_from(v).ok())
                .and_then(|(r, g, b)| {
                    let channels = [r, g, b];
                    channels.iter().all(|c| (0.0..=1.0).contains(c)).then(|| {
                        let [r, g, b] = channels.map(|c| (c * 255.0).round() as u8);
                        Rgb::new(r, g, b)
                    })
                });
        }
        if let Some(bg) = settings.get("org.gnome.desktop.background") {
            let uri = |name| {
                bg.get(name)
                    .and_then(|v| <&str>::try_from(v).ok())
                    .and_then(local_image)
            };
            state.wallpaper = if state.dark == Some(true) {
                uri("picture-uri-dark")
            } else {
                None
            }
            .or_else(|| uri("picture-uri"));
        }
    }
    if image
        && plasma
        && let Ok(msg) = bus
            .call_method(
                Some("org.kde.plasmashell"),
                "/PlasmaShell",
                Some("org.kde.PlasmaShell"),
                "wallpaper",
                &(0_u32,),
            )
            .await
        && let Ok(config) = msg.body().deserialize::<Dict>()
    {
        state.wallpaper = config
            .get("Image")
            .and_then(|v| <&str>::try_from(v).ok())
            .and_then(local_image);
    }
    state
}

fn local_image(value: &str) -> Option<PathBuf> {
    if value.starts_with("file:") {
        return Url::parse(value).ok()?.to_file_path().ok();
    }
    if let Some(relative) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("$HOME/"))
    {
        return Some(PathBuf::from(env::var_os("HOME")?).join(relative));
    }
    Path::new(value).is_absolute().then(|| PathBuf::from(value))
}

// Select a landscape sample in a KDE wallpaper package, preferring the active desktop variant.
fn package_image(root: &Path, dark: bool) -> Option<PathBuf> {
    let folders = if dark {
        ["images_dark", "images"]
    } else {
        ["images", "images_dark"]
    };
    folders.into_iter().find_map(|folder| {
        fs::read_dir(root.join("contents").join(folder))
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| {
                p.is_file() && image::ImageFormat::from_path(p).is_ok_and(|f| f.reading_enabled())
            })
            .min_by_key(|p| {
                let dimensions = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.split_once('x'));
                let (w, h) = dimensions
                    .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
                    .unwrap_or_default();
                (w < h, w.abs_diff(1920), h.abs_diff(1080))
            })
    })
}

const APPLETS: &str = "plasma-org.kde.plasma.desktop-appletsrc";

fn read(base: &Path, file: &str) -> String {
    let path = base.join(file);
    if fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 4 * 1024 * 1024) {
        return fs::read_to_string(path).unwrap_or_default();
    }
    String::new()
}

fn entries(data: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut group = "";
    data.lines().map(str::trim).filter_map(move |line| {
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            group = name;
            return None;
        }
        let (key, value) = line.split_once('=')?;
        Some((group, key.trim().split('[').next()?, value.trim()))
    })
}

fn key<'a>(data: &'a str, group: &str, name: &str) -> Option<&'a str> {
    entries(data)
        .find(|(g, k, _)| *g == group && *k == name)
        .map(|(_, _, v)| v)
}

fn rgb(text: &str) -> Option<Rgb> {
    if text.starts_with('#') {
        return text.parse().ok();
    }
    let mut c = text.split(',');
    let mut component = || c.next()?.trim().parse::<u8>().ok();
    Some(Rgb::new(component()?, component()?, component()?))
}

impl Desktop {
    fn merge_globals(&mut self, data: &str) {
        self.dark = self.dark.or_else(|| {
            key(data, "Colors:Window", "BackgroundNormal")
                .and_then(rgb)
                .map(|c| c.as_lstar() < 50.0)
                .or_else(|| {
                    key(data, "General", "ColorScheme")
                        .map(|s| s.to_ascii_lowercase().contains("dark"))
                })
        });
        self.accent = self.accent.or_else(|| {
            key(data, "General", "AccentColor")
                .and_then(rgb)
                .or_else(|| key(data, "Colors:Selection", "BackgroundNormal").and_then(rgb))
        });
    }
}

fn plasma_image(data: &str, activity: Option<&str>) -> Option<PathBuf> {
    entries(data).find_map(|(group, kind, value)| {
        let (parent, plugin) = group.split_once("][Wallpaper][")?;
        let plugin = plugin.strip_suffix("][General")?;
        if kind != "Image"
            || !parent.starts_with("Containments][")
            || parent.contains("][Applets][")
        {
            return None;
        }
        if key(data, parent, "wallpaperplugin").is_some_and(|p| p != plugin)
            || key(data, parent, "lastScreen").is_some_and(|s| s != "0")
            || activity.is_some_and(|id| {
                key(data, parent, "activityId").is_some_and(|v| !v.is_empty() && v != id)
            })
        {
            return None;
        }
        local_image(value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plasma_uses_active_plugin_primary_monitor_and_current_activity() {
        let config = "[Containments][9]
lastScreen=1
[Containments][9][Wallpaper][org.kde.image][General]
Image=file:///second.png
[Containments][10]
activityId=wrong
[Containments][10][Wallpaper][org.kde.image][General]
Image=/inactive.png
[Containments][11]
lastScreen=0
activityId=current
wallpaperplugin=org.kde.image
[Containments][11][Wallpaper][org.kde.slideshow][General]
Image=/unused.png
[Containments][11][Wallpaper][org.kde.image][General]
Image[$e]=file:///home/user/my%20photo%231.png";
        assert_eq!(
            plasma_image(config, Some("current")),
            Some(PathBuf::from("/home/user/my photo#1.png"))
        );
        assert!(local_image("file://remote.invalid/file").is_none());
        assert!(local_image("https://example.org/picture.jpg").is_none());
    }

    #[test]
    fn kde_settings_and_wallpaper_packages_track_the_desktop_lightness() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let reader = Reader {
            bus: None,
            config: Some(base.to_path_buf()),
            plasma: true,
        };
        let package = |folder| base.join("contents").join(folder).join("1920x1080.png");
        for folder in ["images", "images_dark"] {
            fs::create_dir_all(package(folder).parent().unwrap()).unwrap();
            fs::write(package(folder), []).unwrap();
        }
        let applets = format!(
            "[Containments][1][Wallpaper][org.kde.image][General]\nImage={}\n",
            base.display()
        );
        fs::write(base.join(APPLETS), applets).unwrap();
        for (background, dark) in [("20,21,22", true), ("232,233,234", false)] {
            let config = format!(
                "[Colors:Window]\nBackgroundNormal={background}\n[General]\nAccentColor=51,127,231\n"
            );
            fs::write(base.join("kdeglobals"), config).unwrap();
            let state = reader.read(true);
            assert_eq!(state.dark, Some(dark));
            assert_eq!(state.accent, Some(Rgb::new(51, 127, 231)));
            assert_eq!(
                state.wallpaper,
                Some(package(if dark { "images_dark" } else { "images" }))
            );
            assert!(reader.read(false).wallpaper.is_none());
        }
    }
}
