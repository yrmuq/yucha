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

mod schedule;

#[derive(Default)]
pub(super) struct Desktop {
    pub dark: Option<bool>,
    pub wallpaper: Option<PathBuf>,
}

pub(super) struct Reader {
    bus: Option<(Runtime, Connection)>,
    config: Option<PathBuf>,
    state: Option<PathBuf>,
    data_dirs: Vec<PathBuf>,
    plasma: bool,
}

// In Flatpak these XDG variables describe the app's private directories.
// Only the existing read-only host mounts can supply the desktop settings.
fn xdg_home(name: &str, fallback: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|_| env::var_os("FLATPAK_ID").is_none())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(fallback)))
}

impl Reader {
    pub fn new() -> Self {
        let config = xdg_home("XDG_CONFIG_HOME", ".config");
        let plasma = env::var("XDG_CURRENT_DESKTOP").map_or_else(
            |_| {
                config
                    .as_ref()
                    .is_some_and(|p| p.join("kdeglobals").is_file() || p.join(APPLETS).is_file())
            },
            |v| {
                v.split(':')
                    .any(|s| s.eq_ignore_ascii_case("KDE") || s.eq_ignore_ascii_case("Plasma"))
            },
        ) || env::var_os("KDE_FULL_SESSION").is_some();
        let home = xdg_home("XDG_DATA_HOME", ".local/share");
        let system = env::var_os("XDG_DATA_DIRS")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        Self {
            bus: connect(),
            config,
            state: xdg_home("XDG_STATE_HOME", ".local/state"),
            data_dirs: home
                .into_iter()
                .chain(env::split_paths(&system).filter(|p| p.is_absolute()))
                .collect(),
            plasma,
        }
    }

    pub fn read(&self, image: bool) -> Desktop {
        let mut state = match &self.bus {
            Some((rt, bus)) => rt.block_on(portal(bus, image && !self.plasma)),
            None => Desktop::default(),
        };
        if !self.plasma {
            return state;
        }
        let globals = self.config_file("kdeglobals");
        state.dark = kde_dark(&globals).or(state.dark);
        if image {
            let current = self
                .bus
                .as_ref()
                .and_then(|(rt, bus)| rt.block_on(plasma_wallpaper(bus)));
            state.wallpaper =
                self.active_wallpaper(current.as_ref(), &globals, state.dark == Some(true));
        }
        state
    }

    fn config_file(&self, name: &str) -> String {
        self.config
            .as_deref()
            .map(|base| read(base, name))
            .unwrap_or_default()
    }

    fn active_wallpaper(&self, live: Option<&Dict>, globals: &str, dark: bool) -> Option<PathBuf> {
        // An authoritative but unreadable image must not select an old wallpaper.
        // Read applets only when the running shell could not report its selection.
        let applets;
        let source = if let Some(source) = live.and_then(shell_image) {
            source
        } else {
            let state = self
                .state
                .as_deref()
                .map(|dir| read(dir, "kactivitymanagerdstaterc"))
                .unwrap_or_default();
            let legacy = self.config_file("kactivitymanagerdrc");
            let current = key(&state, "main", "currentActivity")
                .or_else(|| key(&legacy, "main", "currentActivity"))
                .filter(|id| !id.is_empty());
            applets = self.config_file(APPLETS);
            plasma_image(&applets, current)
        };
        match source {
            Wallpaper::Image(uri, schedule) => self.wallpaper(uri, dark, schedule),
            Wallpaper::Default => self.default_wallpaper(globals, dark),
            Wallpaper::Other => None,
        }
    }

    fn default_wallpaper(&self, globals: &str, dark: bool) -> Option<PathBuf> {
        let theme = key(globals, "KDE", "LookAndFeelPackage")
            .filter(|name| package_name(name))
            .unwrap_or("org.kde.breeze.desktop");
        self.data_dirs
            .iter()
            .find_map(|dir| {
                let folder = dir.join("plasma/look-and-feel").join(theme);
                let defaults = read(&folder, "contents/defaults");
                self.wallpaper(key(&defaults, "Wallpaper", "Image")?, dark, None)
            })
            .or_else(|| self.wallpaper("Next", dark, None))
    }

    fn wallpaper(&self, value: &str, dark: bool, schedule: Option<&str>) -> Option<PathBuf> {
        // Plasma can pin the wallpaper to a different variant from the UI.
        // Split before percent-decoding so an encoded '#' remains in the filename.
        let (source, dark) = match value.rsplit_once('#') {
            Some((src, "dark")) => (src, true),
            Some((src, "light")) => (src, false),
            Some((src, "day-night")) => (src, schedule.and_then(schedule::night).unwrap_or(dark)),
            _ => (value, dark),
        };
        let path = if package_name(source) {
            self.data_dirs
                .iter()
                .map(|dir| dir.join("wallpapers").join(source))
                .find(|path| path.is_dir())?
        } else {
            local_image(source)?
        };
        if path.is_dir() {
            package_image(&path, dark)
        } else {
            path.is_file().then_some(path)
        }
    }
}

fn package_name(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', ':'])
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

async fn portal(bus: &Connection, image: bool) -> Desktop {
    let mut state = Desktop::default();
    let mut groups = vec!["org.freedesktop.appearance"];
    if image {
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
    state
}

async fn plasma_wallpaper(bus: &Connection) -> Option<Dict> {
    // Plasma orders screens with the primary first. Its wallpaper() method
    // resolves the current activity for that screen, including slideshow changes.
    let msg = bus
        .call_method(
            Some("org.kde.plasmashell"),
            "/PlasmaShell",
            Some("org.kde.PlasmaShell"),
            "wallpaper",
            &(0_u32,),
        )
        .await
        .ok()?;
    msg.body().deserialize::<Dict>().ok()
}

fn shell_image(config: &Dict) -> Option<Wallpaper<'_>> {
    let get = |key| config.get(key).and_then(|v| <&str>::try_from(v).ok());
    match (get("Image"), get("wallpaperPlugin")) {
        (Some(uri), _) if !uri.is_empty() => {
            Some(Wallpaper::Image(uri, get("DarkLightScheduleState")))
        }
        (Some(""), Some("org.kde.image")) => Some(Wallpaper::Default),
        (_, Some("org.kde.image" | "org.kde.slideshow") | None) => None,
        _ => Some(Wallpaper::Other),
    }
}

fn local_image(value: &str) -> Option<PathBuf> {
    if value.starts_with("file:") {
        return Url::parse(value).ok()?.to_file_path().ok();
    }
    if let Some(relative) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("$HOME/"))
        .or_else(|| value.strip_prefix("${HOME}/"))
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
    if let Some(hex) = text.strip_prefix('#') {
        return match hex.len() {
            8 if hex.is_ascii() && !hex.starts_with("00") => hex[2..].parse().ok(),
            6 => hex.parse().ok(),
            3 => hex
                .parse::<Rgb>()
                .ok()
                .map(|c| Rgb::new(c.red * 17, c.green * 17, c.blue * 17)),
            _ => None,
        };
    }
    let mut c = text.split(',');
    let mut component = || c.next()?.trim().parse::<u8>().ok();
    let rgb = Rgb::new(component()?, component()?, component()?);
    // Disregard a transparent background.
    (component() != Some(0)).then_some(rgb)
}

// KDE determines the desktop lightness and the automatic wallpaper variant.
// The Material You seed always comes from image pixels.
fn kde_dark(data: &str) -> Option<bool> {
    let scheme = key(data, "General", "ColorScheme")
        .unwrap_or_default()
        .to_ascii_lowercase();
    key(data, "Colors:Window", "BackgroundNormal")
        .and_then(rgb)
        // Same qGray threshold as xdg-desktop-portal-kde.
        .map(|c| (11 * c.red as u16 + 16 * c.green as u16 + 5 * c.blue as u16) / 32 < 192)
        .or_else(|| scheme.contains("dark").then_some(true))
        .or_else(|| scheme.contains("light").then_some(false))
}

enum Wallpaper<'a> {
    Image(&'a str, Option<&'a str>),
    Default,
    Other,
}

fn plasma_image<'a>(data: &'a str, activity: Option<&str>) -> Wallpaper<'a> {
    #[derive(Default)]
    struct Containment<'a> {
        activity: Option<&'a str>,
        screen: Option<&'a str>,
        plugin: Option<&'a str>,
        images: HashMap<&'a str, &'a str>,
        schedules: HashMap<&'a str, &'a str>,
    }

    // A containment retains configuration for previously used plugins. Resolve
    // the activity and primary screen before considering any saved Image key.
    let mut desktops = std::collections::BTreeMap::<_, Containment>::new();
    for (group, kind, value) in entries(data) {
        let Some(group) = group.strip_prefix("Containments][") else {
            continue;
        };
        let (id, suffix) = group.split_once("][").unwrap_or((group, ""));
        let desktop = desktops.entry(id).or_default();
        match (suffix, kind) {
            ("", "activityId") if !value.is_empty() => desktop.activity = Some(value),
            ("", "lastScreen") => desktop.screen = Some(value),
            ("", "wallpaperplugin") => desktop.plugin = Some(value),
            (group, "Image" | "DarkLightScheduleState") => {
                if let Some(plugin) = group
                    .strip_prefix("Wallpaper][")
                    .and_then(|s| s.strip_suffix("][General"))
                {
                    if kind == "Image" {
                        desktop.images.insert(plugin, value);
                    } else {
                        desktop.schedules.insert(plugin, value);
                    }
                }
            }
            _ => {}
        }
    }
    let implicit_default = desktops
        .values()
        .all(|d| d.plugin.is_none() && d.images.is_empty());
    let current = desktops
        .into_values()
        .filter(|d| d.plugin.is_some() || !d.images.is_empty())
        .filter(|d| d.screen.is_none_or(|s| s == "0"))
        .filter(|d| d.activity.zip(activity).is_none_or(|(a, b)| a == b))
        .max_by_key(|d| {
            (
                activity.is_some() && d.activity == activity,
                d.screen == Some("0"),
            )
        });
    let Some(current) = current else {
        return if implicit_default {
            Wallpaper::Default
        } else {
            Wallpaper::Other
        };
    };
    let plugin = current.plugin.unwrap_or("org.kde.image");
    match current.images.get(plugin).copied() {
        Some(value) if !value.is_empty() => {
            Wallpaper::Image(value, current.schedules.get(plugin).copied())
        }
        _ if plugin == "org.kde.image" => Wallpaper::Default,
        _ => Wallpaper::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{Cache, ThemeError};

    fn plasma(base: &Path) -> Reader {
        Reader {
            bus: None,
            config: Some(base.to_path_buf()),
            state: Some(base.to_path_buf()),
            data_dirs: vec![base.to_path_buf()],
            plasma: true,
        }
    }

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
[Containments][1][Wallpaper][org.kde.image][General]
Image=/stale.png
[Containments][11]
lastScreen=0
activityId=current
wallpaperplugin=org.kde.image
[Containments][11][Wallpaper][org.kde.slideshow][General]
Image=/unused.png
[Containments][11][Wallpaper][org.kde.image][General]
Image[$e]=file:///home/user/my%20photo%231.png";
        let Wallpaper::Image(uri, _) = plasma_image(config, Some("current")) else {
            panic!("no active wallpaper")
        };
        assert_eq!(
            local_image(uri),
            Some(PathBuf::from("/home/user/my photo#1.png"))
        );
        assert!(local_image("file://remote.invalid/file").is_none());
        assert!(local_image("https://example.org/picture.jpg").is_none());
    }

    #[test]
    fn wallpaper_pixels_win_over_kde_accents_and_manual_file_wins_over_wallpaper() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let reader = plasma(base);
        let path = base.join("manual.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([7, 45, 202]))
            .save(&path)
            .unwrap();
        let wallpaper = base.join("wallpaper.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([209, 11, 12]))
            .save(&wallpaper)
            .unwrap();
        fs::write(
            base.join(APPLETS),
            format!(
                "[Containments][8][Wallpaper][org.kde.image][General]\nImage={}\n",
                wallpaper.display()
            ),
        )
        .unwrap();
        let mut cache = Cache::default();
        let manual = cache
            .read(path.to_str(), reader.read(true))
            .material
            .unwrap()
            .unwrap();
        let expected = cache
            .read(wallpaper.to_str(), reader.read(false))
            .material
            .unwrap()
            .unwrap();
        assert_ne!(expected, manual);
        for (settings, dark) in [
            (
                "ColorScheme=MaterialYouDark2\nAccentColor=0,0,0,0\n[Colors:Selection]\nBackgroundNormal=218,130,84",
                true,
            ),
            (
                "ColorScheme=MaterialYouLight\n[Colors:Selection]\nBackgroundNormal=#226048",
                false,
            ),
            (
                "ColorScheme=BreezeDark\naccentColorFromWallpaper=true\nAccentColor=237,40,78",
                true,
            ),
        ] {
            let globals = format!("[General]\n{settings}\n");
            fs::write(base.join("kdeglobals"), globals).unwrap();
            let state = cache.read(Some(""), reader.read(true));
            assert_eq!(state.dark, Some(dark));
            assert_eq!(state.material, Some(Ok(expected)));
            assert_eq!(
                cache.read(path.to_str(), reader.read(false)).material,
                Some(Ok(manual))
            );
        }
        fs::remove_file(&wallpaper).unwrap();
        assert_eq!(
            cache.read(Some(""), reader.read(true)).material,
            Some(Err(ThemeError::Desktop))
        );
        fs::copy(&path, &wallpaper).unwrap();
        assert_eq!(
            cache.read(Some(""), reader.read(true)).material,
            Some(Ok(manual))
        );
    }

    #[test]
    fn live_plasma_selection_takes_precedence_over_a_stale_applets_file() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let reader = plasma(base);
        let saved = base.join("last.png");
        let active = base.join("current #1.webp");
        fs::write(&saved, []).unwrap();
        fs::write(&active, []).unwrap();
        fs::write(
            base.join(APPLETS),
            format!(
                "[Containments][2][Wallpaper][org.kde.image][General]\nImage={}\n",
                saved.display()
            ),
        )
        .unwrap();
        let live = Dict::from([
            (
                "wallpaperPlugin".into(),
                OwnedVariant::from(zbus::Str::from("org.kde.slideshow")),
            ),
            (
                "Image".into(),
                OwnedVariant::from(zbus::Str::from(
                    Url::from_file_path(&active).unwrap().to_string(),
                )),
            ),
        ]);
        assert_eq!(
            reader.active_wallpaper(Some(&live), "", false).as_ref(),
            Some(&active)
        );
        fs::remove_file(&active).unwrap();
        assert_eq!(reader.active_wallpaper(Some(&live), "", false), None);
        assert_eq!(reader.active_wallpaper(None, "", false), Some(saved));
        assert!(matches!(
            plasma_image(
                "[Containments][3]\nlastScreen=1\n[Containments][3][Wallpaper][org.kde.image][General]\nImage=/secondary.png",
                None
            ),
            Wallpaper::Other
        ));
    }

    #[test]
    fn plasma_uses_current_activity_and_pinned_package_variant() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let reader = plasma(base);
        let package = base.join("wallpapers/Forest");
        let make = |name| {
            let file = package.join("contents").join(name).join("1920x1080.png");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, []).unwrap();
            file
        };
        let day = make("images");
        let night = make("images_dark");
        let defaults = base.join("plasma/look-and-feel/test/contents");
        fs::create_dir_all(&defaults).unwrap();
        fs::write(defaults.join("defaults"), "[Wallpaper]\nImage=Forest\n").unwrap();
        fs::write(
            base.join("kdeglobals"),
            "[KDE]\nLookAndFeelPackage=test\n[General]\nColorScheme=BreezeLight\n",
        )
        .unwrap();
        assert_eq!(reader.read(true).wallpaper.as_ref(), Some(&day));
        let applets = format!(
            "[Containments][1]
lastScreen=0
activityId=work
[Containments][1][Wallpaper][org.kde.image][General]
Image=Forest#dark
[Containments][2]
lastScreen=0
activityId=home
wallpaperplugin=org.kde.slideshow
[Containments][2][Wallpaper][org.kde.slideshow][General]
Image={}#light",
            Url::from_directory_path(&package).unwrap()
        );
        fs::write(base.join(APPLETS), applets).unwrap();
        fs::write(
            base.join("kactivitymanagerdrc"),
            "[main]\ncurrentActivity=work\n",
        )
        .unwrap();
        assert_eq!(reader.read(true).wallpaper, Some(night));
        fs::write(
            base.join("kdeglobals"),
            "[General]\nColorScheme=BreezeDark\n",
        )
        .unwrap();
        fs::write(
            base.join("kactivitymanagerdstaterc"),
            "[main]\ncurrentActivity=home\n",
        )
        .unwrap();
        let state = reader.read(true);
        assert_eq!(state.wallpaper, Some(day));
        assert_eq!(state.dark, Some(true));
        assert!(
            reader
                .wallpaper("../wallpapers/Forest", false, None)
                .is_none()
        );
    }

    #[test]
    fn kde_settings_and_wallpaper_packages_track_the_desktop_lightness() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let reader = plasma(base);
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
            assert_eq!(
                state.wallpaper,
                Some(package(if dark { "images_dark" } else { "images" }))
            );
            assert!(reader.read(false).wallpaper.is_none());
        }
    }
}
