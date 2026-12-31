// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Local profile chooser. Discovery reads profile names only, never cookies.
use crate::CHANNEL;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

fn save_private(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(file)?;
    Ok(())
}

const SELECTION: &str = "youtube-browser.json";
const IMPORTED: &str = "youtube-cookies.txt";

struct Browser {
    name: &'static str,
    key: &'static str,
    folder: &'static str,
    flatpak: &'static str,
}

const BROWSERS: &[Browser] = &[
    Browser {
        name: "Firefox",
        key: "firefox",
        folder: "mozilla/firefox",
        flatpak: "org.mozilla.firefox",
    },
    Browser {
        name: "Chrome",
        key: "chrome",
        folder: "google-chrome",
        flatpak: "com.google.Chrome",
    },
    Browser {
        name: "Chromium",
        key: "chromium",
        folder: "chromium",
        flatpak: "org.chromium.Chromium",
    },
    Browser {
        name: "Brave",
        key: "brave",
        folder: "BraveSoftware/Brave-Browser",
        flatpak: "com.brave.Browser",
    },
    Browser {
        name: "Vivaldi",
        key: "vivaldi",
        folder: "vivaldi",
        flatpak: "com.vivaldi.Vivaldi",
    },
    Browser {
        name: "Edge",
        key: "edge",
        folder: "microsoft-edge",
        flatpak: "com.microsoft.Edge",
    },
    Browser {
        name: "Opera",
        key: "opera",
        folder: "opera",
        flatpak: "com.opera.Opera",
    },
];

#[derive(Clone, PartialEq, Eq)]
pub enum Session {
    Browser { key: &'static str, path: PathBuf },
    Imported(PathBuf),
}

impl Session {
    pub fn current() -> Option<Self> {
        let dir = CHANNEL.config_dir().ok()?;
        Self::playback(&dir)
    }

    pub fn selection() -> Option<Self> {
        Self::read(&CHANNEL.config_dir().ok()?)
    }

    fn playback(dir: &Path) -> Option<Self> {
        Self::load(dir, true)
    }

    pub(super) fn import(&self, jar: &str) -> io::Result<Self> {
        let dir = CHANNEL.config_dir()?;
        self.store(&dir, jar)
    }

    fn store(&self, dir: &Path, jar: &str) -> io::Result<Self> {
        let snapshot = dir.join(IMPORTED);
        if matches!(self, Self::Imported(_)) {
            // Save the filtered, verified bytes even if the source moved during import.
            save_private(&snapshot, jar.as_bytes())?;
            let saved = Self::Imported(snapshot);
            Self::write(dir, Some(&saved))?;
            return Ok(saved);
        }
        let Self::Browser { key, path } = self else {
            unreachable!()
        };
        if !valid_path(path) || !path.is_dir() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let data = json!({"browser": key, "profile": path, "snapshot": true});
        save_private(&snapshot, jar.as_bytes())?;
        save_private(&dir.join(SELECTION), data.to_string().as_bytes())?;
        Ok(Self::Imported(snapshot))
    }

    pub fn supported(&self) -> bool {
        matches!(
            self,
            Self::Imported(_)
                | Self::Browser {
                    key: "firefox" | "chrome" | "chromium" | "brave" | "vivaldi" | "edge" | "opera",
                    ..
                }
        )
    }

    /// Return the saved browser profile behind our private cookie snapshot, if any.
    pub fn refresh_source(&self) -> Option<Self> {
        let dir = CHANNEL.config_dir().ok()?;
        self.refresh_from(&dir)
    }

    fn refresh_from(&self, dir: &Path) -> Option<Self> {
        let Self::Imported(path) = self else {
            return None;
        };
        if *path != dir.join(IMPORTED) {
            return None;
        }
        let file = dir.join(SELECTION);
        let meta = file.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 32768 {
            return None;
        }
        let data: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
        if data["snapshot"] != true {
            return None;
        }
        let key = BROWSERS.iter().find(|b| b.key == data["browser"])?.key;
        let profile = PathBuf::from(data["profile"].as_str()?);
        if !valid_path(&profile) {
            return None;
        }
        let source = Self::Browser { key, path: profile };
        source.supported().then_some(source)
    }

    fn read(dir: &Path) -> Option<Self> {
        Self::load(dir, false)
    }

    fn load(dir: &Path, playback: bool) -> Option<Self> {
        let file = dir.join(SELECTION);
        if let Ok(meta) = file.symlink_metadata() {
            if !meta.is_file() || meta.len() > 32768 {
                return None;
            }
            let data: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
            if let Some(path) = data.get("file") {
                let path = PathBuf::from(path.as_str()?);
                return valid_path(&path).then_some(Self::Imported(path));
            }
            if playback && data["snapshot"] == true {
                return Some(Self::Imported(dir.join(IMPORTED)));
            }
            let key = BROWSERS.iter().find(|b| b.key == data["browser"])?.key;
            let path = PathBuf::from(data["profile"].as_str()?);
            return valid_path(&path).then_some(Self::Browser { key, path });
        }
        let previous = dir.join(IMPORTED);
        previous.is_file().then_some(Self::Imported(previous))
    }

    pub fn apply(selection: Option<&Self>) -> io::Result<()> {
        Self::write(&CHANNEL.config_dir()?, selection)
    }

    fn write(dir: &Path, selection: Option<&Self>) -> io::Result<()> {
        let file = dir.join(SELECTION);
        if let Some(Self::Browser { key, path }) = selection {
            if !valid_path(path) || !path.is_dir() {
                return Err(io::ErrorKind::NotFound.into());
            }
            let data = json!({"browser": key, "profile": path});
            return save_private(&file, data.to_string().as_bytes());
        }
        if let Some(Self::Imported(path)) = selection {
            if !valid_file(path) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            return save_private(&file, json!({"file": path}).to_string().as_bytes());
        }
        for file in [dir.join(IMPORTED), file] {
            match fs::remove_file(file) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                other => other?,
            }
        }
        Ok(())
    }
}

pub(super) const MAX_FILE: u64 = 8 * 1024 * 1024;

pub(super) fn valid_file(path: &Path) -> bool {
    valid_path(path)
        && path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE)
}

pub(super) fn valid_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|s| !s.contains("::") && !s.contains(char::is_control))
}

pub struct Source {
    pub name: String,
    pub profiles: Vec<(String, Session)>,
}

#[derive(Default)]
pub struct Discovery {
    pub sources: Vec<Source>,
}

// Directory names can include random prefixes. Use only display names from browser metadata.
fn names(root: &Path, firefox: bool) -> std::collections::HashMap<String, String> {
    let mut names = std::collections::HashMap::new();
    let file = root.join(if firefox {
        "profiles.ini"
    } else {
        "Local State"
    });
    if !file
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 4_000_000)
    {
        return names;
    }
    let Ok(data) = fs::read_to_string(file) else {
        return names;
    };
    let mut add = |path: &str, name: &str| {
        let name = name.trim();
        if !name.is_empty()
            && !name.contains(char::is_control)
            && name.len() <= 256
            && !matches!(
                name,
                "Default" | "default" | "default-release" | "default-esr"
            )
        {
            names.insert(path.to_owned(), name.to_owned());
        }
    };
    if firefox {
        for section in data.split('[').filter(|s| s.starts_with("Profile")) {
            let field = |key| {
                section
                    .lines()
                    .find_map(|line| line.trim().strip_prefix(key))
            };
            if let (Some(path), Some(name)) = (field("Path="), field("Name=")) {
                add(path, name);
            }
        }
    } else if let Ok(state) = serde_json::from_str::<Value>(&data)
        && let Some(profiles) = state["profile"]["info_cache"].as_object()
    {
        for (dir, profile) in profiles {
            if let Some(name) = profile["name"].as_str() {
                add(dir, name);
            }
        }
    }
    names
}

fn in_flatpak() -> bool {
    env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists()
}

// In Flatpak these XDG variables point to the app's private directory rather than host mounts.
fn host_dir(
    home: &Path,
    xdg: Option<std::ffi::OsString>,
    fallback: &str,
    flatpak: bool,
) -> PathBuf {
    xdg.filter(|_| !flatpak)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(fallback))
}

impl Discovery {
    pub fn scan(selected: Option<&Session>) -> Self {
        let mut found = Self::default();
        let Some(home) = env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        else {
            return found;
        };
        let flatpak = in_flatpak();
        let config = host_dir(&home, env::var_os("XDG_CONFIG_HOME"), ".config", flatpak);
        found.installed(&home, &config);
        found.appimages(Path::new("/opt"));
        let data = host_dir(&home, env::var_os("XDG_DATA_HOME"), ".local/share", flatpak);
        found.launchers(&data.join("applications"));
        if let Some(Session::Browser { path, .. }) = selected {
            for ancestor in path.ancestors() {
                if let Some(s) = ancestor.to_str()
                    && let Some(base) = s
                        .strip_suffix(".home")
                        .or_else(|| s.strip_suffix(".config"))
                    && base.to_ascii_lowercase().ends_with(".appimage")
                {
                    found.portable(Path::new(base));
                    break;
                }
            }
        }
        found
    }

    fn installed(&mut self, home: &Path, config: &Path) {
        for b in BROWSERS {
            self.add(b, "RPM / DEB", &config.join(b.folder));
            let flat = home.join(".var/app").join(b.flatpak);
            self.add(b, "Flatpak", &flat.join("config").join(b.folder));
            match b.key {
                "firefox" => {
                    self.add(b, "RPM / DEB", &home.join(".mozilla/firefox"));
                    self.add(b, "Flatpak", &flat.join(".mozilla/firefox"));
                    self.add(
                        b,
                        "Snap",
                        &home.join("snap/firefox/common/.mozilla/firefox"),
                    );
                    self.add(
                        b,
                        "Snap",
                        &home.join("snap/firefox/common/.config/mozilla/firefox"),
                    );
                }
                "chromium" => {
                    self.add(b, "Snap", &home.join("snap/chromium/common/chromium"));
                }
                "brave" => {
                    self.add(
                        b,
                        "Snap",
                        &home.join("snap/brave/common/BraveSoftware/Brave-Browser"),
                    );
                    self.add(
                        b,
                        "Snap",
                        &home.join("snap/brave/common/.config/BraveSoftware/Brave-Browser"),
                    );
                }
                "opera" => {
                    self.add(b, "Snap", &home.join("snap/opera/common/.config/opera"));
                    self.add(b, "Snap", &home.join("snap/opera/common/opera"));
                }
                _ => (),
            }
        }
        // No recursive search through the home directory, no execution of AppImages.
        for root in [
            "",
            "Applications",
            "AppImages",
            "Downloads",
            "Загрузки",
            "Desktop",
            "Рабочий стол",
            ".local/bin",
        ] {
            self.appimages(&home.join(root));
        }
    }

    fn appimages(&mut self, root: &Path) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        let mut images: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"))
                    && p.is_file()
            })
            .collect();
        images.sort();
        for path in images {
            self.portable(&path);
        }
    }

    fn launchers(&mut self, root: &Path) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "desktop")
                || !entry
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= 65536)
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(path) else {
                continue;
            };
            // Only recognize a direct absolute launcher target. Never interpret shell syntax.
            let Some(exec) = text.lines().find_map(|line| line.strip_prefix("Exec=")) else {
                continue;
            };
            let target = match exec.strip_prefix('"') {
                Some(quoted) => quoted.split_once('"').map(|(target, _)| target),
                None => exec.split_whitespace().next(),
            };
            if let Some(image) = target.map(Path::new)
                && image.is_absolute()
                && image
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"))
                && image.is_file()
            {
                self.portable(image);
            }
        }
    }

    fn portable(&mut self, image: &Path) -> Option<usize> {
        let file = image.file_name()?.to_str()?;
        let stem = image.file_stem()?.to_str()?;
        let home = image.with_file_name(format!("{file}.home"));
        let config = image.with_file_name(format!("{file}.config"));
        let has_portable_dirs = home.is_dir() || config.is_dir();
        for b in BROWSERS {
            if !has_portable_dirs {
                // AppImages without a portable directory share the usual Linux profile.
                if stem.to_ascii_lowercase().contains(b.key)
                    && let Some(i) = self.sources.iter().position(|s| {
                        s.name == format!("{} (RPM / DEB)", b.name)
                            || s.name == format!("{} (RPM / DEB + AppImage)", b.name)
                    })
                {
                    self.sources[i].name = format!("{} (RPM / DEB + AppImage)", b.name);
                    return Some(i);
                }
                continue;
            }
            let label = if stem.eq_ignore_ascii_case(b.name) {
                "AppImage"
            } else {
                file
            };
            self.add(b, label, &config.join(b.folder));
            self.add(b, label, &home.join(".config").join(b.folder));
            if b.key == "firefox" {
                self.add(b, label, &home.join(".mozilla/firefox"));
            }
            if let Some(i) = self
                .sources
                .iter()
                .position(|s| s.name == format!("{} ({label})", b.name))
            {
                return Some(i);
            }
        }
        None
    }

    fn add(&mut self, browser: &Browser, origin: &str, root: &Path) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        let name = format!("{} ({origin})", browser.name);
        let mut profiles = Vec::new();
        let labels = names(root, browser.key == "firefox");
        for entry in entries.flatten() {
            let Ok(label) = entry.file_name().into_string() else {
                continue;
            };
            let path = entry.path();
            let is_profile = match browser.key {
                "firefox" => path.join("prefs.js").is_file() || path.join("times.json").is_file(),
                _ => {
                    label == "Default"
                        || label
                            .strip_prefix("Profile ")
                            .is_some_and(|n| n.parse::<u32>().is_ok())
                }
            };
            if is_profile && valid_path(&path) && entry.file_type().is_ok_and(|t| t.is_dir()) {
                profiles.push((
                    label,
                    Session::Browser {
                        key: browser.key,
                        path,
                    },
                ));
            }
        }
        if profiles.is_empty()
            && browser.key == "opera"
            && root.join("Preferences").is_file()
            && valid_path(root)
        {
            profiles.push((
                "Opera".into(),
                Session::Browser {
                    key: browser.key,
                    path: root.to_owned(),
                },
            ));
        }
        if profiles.is_empty() {
            return;
        }
        profiles.sort_by(|a, b| a.0.cmp(&b.0));
        for (folder, _) in &mut profiles {
            *folder = labels.get(folder).cloned().unwrap_or_default();
        }
        if let Some(source) = self.sources.iter_mut().find(|s| s.name == name) {
            profiles.retain(|p| !source.profiles.iter().any(|other| other.1 == p.1));
            source.profiles.extend(profiles);
        } else {
            self.sources.push(Source { name, profiles });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn profile(parent: &Path, b: &Browser) -> PathBuf {
        let path = parent.join(b.folder).join(if b.key == "firefox" {
            "demo.default"
        } else {
            "Default"
        });
        fs::create_dir_all(&path).unwrap();
        if b.key == "firefox" {
            fs::write(path.join("prefs.js"), "").unwrap();
        }
        path
    }

    #[test]
    fn uses_only_friendly_profile_names_and_keeps_real_paths() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let firefox = profile(base, &BROWSERS[0]);
        fs::write(
            firefox.parent().unwrap().join("profiles.ini"),
            "[Profile0]\nName=Кино\nPath=demo.default\n",
        )
        .unwrap();
        let chrome = profile(base, &BROWSERS[1]);
        fs::write(
            chrome.parent().unwrap().join("Local State"),
            r#"{"profile":{"info_cache":{"Default":{"name":"Personal"}}}}"#,
        )
        .unwrap();
        let mut found = Discovery::default();
        for (index, (path, expected)) in [(firefox, "Кино"), (chrome, "Personal")]
            .into_iter()
            .enumerate()
        {
            found.add(&BROWSERS[index], "Local", path.parent().unwrap());
            let (name, session) = &found.sources[index].profiles[0];
            assert_eq!(name, expected);
            assert!(matches!(session, Session::Browser {path:p,..} if p==&path));
        }
    }

    #[test]
    fn separates_system_flatpak_and_portable_profiles_without_opening_a_browser() {
        let home = tempdir().unwrap();
        let base = home.path();
        let config = base.join(".config");
        for browser in BROWSERS {
            profile(&config, browser);
            profile(
                &base.join(".var/app").join(browser.flatpak).join("config"),
                browser,
            );
            let image = base
                .join("Applications")
                .join(format!("{}.AppImage", browser.name));
            profile(&image.with_extension("AppImage.config"), browser);
            fs::write(image, "").unwrap();
        }
        fs::create_dir_all(config.join("google-chrome/Profile 4")).unwrap();
        fs::create_dir_all(config.join("google-chrome/Guest Profile")).unwrap();
        let mut found = Discovery::default();
        found.installed(base, &config);
        assert_eq!(found.sources.len(), BROWSERS.len() * 3);
        for b in BROWSERS {
            for origin in ["RPM / DEB", "Flatpak", "AppImage"] {
                let name = format!("{} ({origin})", b.name);
                let source = found.sources.iter().find(|s| s.name == name).unwrap();
                assert_eq!(
                    source.profiles.len(),
                    if name == "Chrome (RPM / DEB)" { 2 } else { 1 }
                );
            }
        }
        let i = found
            .portable(&base.join("Applications/Brave.AppImage"))
            .unwrap();
        assert_eq!(found.sources[i].profiles.len(), 1);
    }

    #[test]
    fn recognizes_a_registered_appimage_outside_default_folders() {
        let dir = tempdir().unwrap();
        let image = dir.path().join("Custom Location/Browser.AppImage");
        profile(
            &image.with_extension("AppImage.home").join(".config"),
            &BROWSERS[1],
        );
        fs::write(&image, "").unwrap();
        fs::write(
            dir.path().join("app.desktop"),
            format!("[Desktop Entry]\nExec=\"{}\" %U\n", image.display()),
        )
        .unwrap();
        let mut found = Discovery::default();
        found.launchers(dir.path());
        assert_eq!(found.sources[0].name, "Chrome (Browser.AppImage)");
    }

    #[test]
    fn firefox_legacy_home_and_shared_appimage_profile() {
        let home = tempdir().unwrap();
        let base = home.path();
        let dir = base.join(".mozilla/firefox/test");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("prefs.js"), "").unwrap();
        let mut found = Discovery::default();
        found.installed(base, &base.join(".config"));
        let i = found.portable(&base.join("Firefox.AppImage")).unwrap();
        assert!(found.sources[i].name.contains("AppImage"));
        assert_eq!(found.sources[i].profiles.len(), 1);
        let portable = base.join("other.AppImage.home/.mozilla/firefox/Personal");
        fs::create_dir_all(&portable).unwrap();
        fs::write(portable.join("times.json"), "{}").unwrap();
        let j = found.portable(&base.join("other.AppImage")).unwrap();
        assert_ne!(i, j);
    }

    #[test]
    fn browser_import_is_private_reusable_and_scoped_to_the_chosen_account() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let profile = Session::Browser {
            key: "firefox",
            path: dir.path().to_owned(),
        };
        let saved = profile.store(dir.path(), "test snapshot").unwrap();
        assert!(Session::playback(dir.path()).unwrap() == saved);
        assert!(Session::read(dir.path()).unwrap() == profile);
        assert!(saved.refresh_from(dir.path()).as_ref() == Some(&profile));
        let path = dir.path().join(IMPORTED);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        let other = dir.path().join("export.txt");
        fs::write(&other, "external").unwrap();
        let file = Session::Imported(other.clone());
        let imported = file.store(dir.path(), "youtube session").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "youtube session");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        assert!(Session::playback(dir.path()).unwrap() == imported);
        assert!(imported.refresh_from(dir.path()).is_none());
        assert!(imported != file);
        Session::write(dir.path(), None).unwrap();
        assert_eq!(fs::read_to_string(other).unwrap(), "external");
    }

    #[test]
    fn file_import_survives_source_removal_and_clear_deletes_only_our_copy() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let external = base.join("desktop.txt");
        fs::write(&external, "original").unwrap();
        let selected = Session::Imported(external.clone());
        let jar = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tfixture\n";
        let saved = selected.store(base, jar).unwrap();
        assert_eq!(fs::read_to_string(&external).unwrap(), "original");
        fs::remove_file(external).unwrap();
        assert!(Session::playback(base) == Some(saved));
        assert_eq!(fs::read_to_string(base.join(IMPORTED)).unwrap(), jar);
        Session::write(base, None).unwrap();
        assert!(Session::playback(base).is_none());
        assert!(!base.join(IMPORTED).exists());
    }

    #[test]
    fn legacy_file_references_never_delete_user_exports() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let export = base.join("my cookies.txt");
        fs::write(&export, "fixture").unwrap();
        let choice = Session::Imported(export.clone());
        Session::write(base, Some(&choice)).unwrap();
        assert!(Session::read(base).as_ref() == Some(&choice));
        let stored: Value =
            serde_json::from_slice(&fs::read(base.join(SELECTION)).unwrap()).unwrap();
        assert_eq!(stored, json!({"file": export}));
        let absent = Session::Imported(base.join("missing"));
        assert!(Session::write(base, Some(&absent)).is_err());
        assert!(Session::read(base).as_ref() == Some(&choice));
        Session::write(base, None).unwrap();
        assert!(Session::read(base).is_none());
        assert_eq!(fs::read_to_string(export).unwrap(), "fixture");
    }

    #[test]
    fn only_the_explicit_choice_is_saved_and_missing_profiles_never_switch_automatically() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let profile = profile(base, &BROWSERS[0]);
        let choice = Session::Browser {
            key: "firefox",
            path: profile.clone(),
        };
        assert!(Session::read(base).is_none());
        let old = base.join(IMPORTED);
        fs::write(&old, "# prior format").unwrap();
        assert!(matches!(Session::read(base), Some(Session::Imported(_))));
        Session::write(base, Some(&choice)).unwrap();
        assert!(Session::read(base).as_ref() == Some(&choice));
        let path = base.join(SELECTION);
        let data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(data, json!({"browser": "firefox", "profile": profile}));
        fs::rename(&profile, base.join("moved")).unwrap();
        assert!(Session::write(base, Some(&choice)).is_err());
        assert!(Session::read(base).as_ref() == Some(&choice));
        fs::write(&path, r#"{"browser":"unknown","profile":"/tmp"}"#).unwrap();
        assert!(Session::read(base).is_none());
        Session::write(base, None).unwrap();
        assert!(!path.exists() && !old.exists());
    }

    #[test]
    fn flatpak_discovery_ignores_sandboxed_xdg_directories() {
        let home = Path::new("/home/tester");
        let sandbox_cfg = std::ffi::OsString::from("/home/tester/.var/app/org.yqhome.yucha/config");
        let sandbox_data = std::ffi::OsString::from("/home/tester/.var/app/org.yqhome.yucha/data");
        assert_eq!(
            host_dir(home, Some(sandbox_cfg.clone()), ".config", true),
            home.join(".config")
        );
        assert_eq!(
            host_dir(home, Some(sandbox_data.clone()), ".local/share", true),
            home.join(".local/share")
        );
        assert_eq!(
            host_dir(home, Some(sandbox_cfg.clone()), ".config", false),
            PathBuf::from(sandbox_cfg)
        );
        assert_eq!(
            host_dir(home, Some(sandbox_data.clone()), ".local/share", false),
            PathBuf::from(sandbox_data)
        );
    }

    #[test]
    fn snap_profiles_and_all_discovered_browsers_are_supported() {
        let home = tempdir().unwrap();
        let base = home.path();
        let ff_xdg = base.join("snap/firefox/common/.config/mozilla/firefox/a.default");
        fs::create_dir_all(&ff_xdg).unwrap();
        fs::write(ff_xdg.join("prefs.js"), "").unwrap();
        fs::create_dir_all(base.join("snap/chromium/common/chromium/Default")).unwrap();
        fs::create_dir_all(base.join("snap/brave/common/BraveSoftware/Brave-Browser/Default"))
            .unwrap();
        let opera = base.join("snap/opera/common/.config/opera");
        fs::create_dir_all(&opera).unwrap();
        fs::write(opera.join("Preferences"), "{}").unwrap();
        let mut found = Discovery::default();
        found.installed(base, &base.join(".config"));
        for expected in [
            "Firefox (Snap)",
            "Chromium (Snap)",
            "Brave (Snap)",
            "Opera (Snap)",
        ] {
            let source = found
                .sources
                .iter()
                .find(|s| s.name == expected)
                .unwrap_or_else(|| panic!("missing {expected}"));
            assert!(source.profiles.iter().all(|(_, s)| s.supported()));
        }
        for b in BROWSERS {
            let session = Session::Browser {
                key: b.key,
                path: base.to_owned(),
            };
            assert!(session.supported(), "{} should be supported", b.key);
        }
    }
}
