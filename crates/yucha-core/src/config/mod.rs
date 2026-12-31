// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read the same config.json as the Python client. Keep edit previews separate from committed data.

mod dev;
mod rooms;

use serde::Serialize;
use serde_json::{Map, Value};
use std::env;
use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

type Fields = Map<String, Value>;

pub const YOUTUBE_QUALITIES: [u16; 5] = [480, 720, 1080, 1440, 2160];
pub const DEFAULT_PORT: u16 = 8999;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Stable,
    Dev,
}

impl Channel {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Stable => "yucha",
            Self::Dev => "yucha dev",
        }
    }

    pub fn profile(self) -> &'static str {
        match self {
            Self::Stable => "yucha",
            Self::Dev => "yucha-dev",
        }
    }

    pub fn config_dir(self) -> io::Result<PathBuf> {
        let base = match env_path("XDG_CONFIG_HOME") {
            Some(dir) => dir,
            None => env_path("HOME")
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?
                .join(".config"),
        };
        private_dir(base.join(self.profile()))
    }

    pub fn runtime_dir(self) -> io::Result<PathBuf> {
        let base = match env_path("XDG_RUNTIME_DIR") {
            Some(dir) => dir,
            None => self.config_dir()?,
        };
        private_dir(base.join(self.profile()))
    }

    pub fn cache_dir(self) -> io::Result<PathBuf> {
        let base = match env_path("XDG_CACHE_HOME") {
            Some(dir) => dir,
            None => env_path("HOME")
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?
                .join(".cache"),
        };
        let target = if base.file_name().is_some_and(|name| name == self.profile()) {
            base
        } else {
            base.join(self.profile())
        };
        private_dir(target)
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn private_dir(path: PathBuf) -> io::Result<PathBuf> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)?;
    if !path.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    fs::set_permissions(&path, Permissions::from_mode(0o700))?;
    Ok(path)
}

#[derive(Clone, PartialEq, Serialize, Default)]
pub struct Settings {
    pub connection: Connection,
    #[serde(rename = "savedRooms", skip_serializing_if = "Vec::is_empty")]
    saved_rooms: Vec<Connection>,
    pub appearance: Appearance,
    #[serde(flatten)]
    extra: Fields,
}

#[derive(Clone, PartialEq, Serialize)]
pub struct Connection {
    pub host: String,
    pub port: u16,
    pub name: String,
    pub password: String,
    pub room: String,
    #[serde(flatten)]
    extra: Fields,
}

impl Default for Connection {
    fn default() -> Self {
        Self::from_fields(Fields::new())
    }
}

impl Connection {
    fn from_fields(mut fields: Fields) -> Self {
        let port = fields.remove("port").and_then(|value| match value {
            Value::String(s) => port_number(&s),
            Value::Number(n) => port_number(&n.to_string()),
            _ => None,
        });
        Self {
            host: text(fields.remove("host"), ""),
            port: port.unwrap_or(DEFAULT_PORT),
            name: text(fields.remove("name"), ""),
            password: text(fields.remove("password"), ""),
            room: text(fields.remove("room"), ""),
            extra: fields,
        }
    }

    pub fn configured(&self) -> bool {
        self.port != 0
            && [&self.host, &self.name, &self.room]
                .iter()
                .all(|s| !s.trim().is_empty())
    }
}

pub fn port_number(text: &str) -> Option<u16> {
    text.trim().parse::<u16>().ok().filter(|n| *n != 0)
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    pub theme: String,
    pub material_you: bool,
    pub animations: bool,
    /// An empty path follows the desktop wallpaper.
    pub material_image: String,
    pub chat_color: String,
    pub accent_color: String,
    pub accent_color2: String,
    pub chat_font_size: u16,
    pub ui_font_size: u16,
    pub check_updates: bool,
    pub autoplay_next: bool,
    pub fastforward_on_desync: bool,
    pub slow_on_desync: bool,
    pub volume_max: u16,
    pub volume_overlay: String,
    pub main_panel: String,
    pub language: String,
    pub youtube_quality: u16,
    pub sub_font: String,
    pub sub_font_size: u16,
    pub sub_color: String,
    pub panel_width: u16,
    pub panel_height: u16,
    pub dev_tab: bool,
    pub debug_mode: bool,
    dev: Fields,
    #[serde(flatten)]
    extra: Fields,
}

impl Default for Appearance {
    fn default() -> Self {
        Self::from_fields(Fields::new())
    }
}

impl Appearance {
    fn from_fields(mut fields: Fields) -> Self {
        let theme = match fields.remove("theme") {
            None => "auto".into(),
            value => choice(
                value,
                &["auto", "dark", "light", "rose-black", "rose-white"],
                "dark",
            ),
        };
        let quality = fields
            .remove("youtubeQuality")
            .and_then(|v| v.as_u64())
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| YOUTUBE_QUALITIES.contains(n))
            .unwrap_or(720);
        Self {
            theme,
            animations: flag(fields.remove("animations"), true),
            material_you: flag(fields.remove("materialYou"), false),
            material_image: text(fields.remove("materialImage"), ""),
            chat_color: color(fields.remove("chatColor"), "#F4F1EA"),
            accent_color: color(fields.remove("accentColor"), "#9A3A52"),
            accent_color2: color(fields.remove("accentColor2"), "#1F6A8A"),
            chat_font_size: bounded(fields.remove("chatFontSize").as_ref(), 17, 14, 20),
            ui_font_size: bounded(fields.remove("uiFontSize").as_ref(), 13, 10, 16),
            check_updates: flag(fields.remove("checkUpdates"), true),
            autoplay_next: flag(fields.remove("autoplayNext"), false),
            fastforward_on_desync: flag(fields.remove("fastforwardOnDesync"), true),
            slow_on_desync: flag(fields.remove("slowOnDesync"), true),
            volume_max: bounded(fields.remove("volumeMax").as_ref(), 100, 100, 200),
            volume_overlay: choice(fields.remove("volumeOverlay"), &["vertical"], "horizontal"),
            main_panel: choice(fields.remove("mainPanel"), &["left"], "right"),
            language: text(fields.remove("language"), "System"),
            youtube_quality: quality,
            sub_font: font_name(&text(fields.remove("subFont"), "")),
            sub_font_size: bounded(fields.remove("subFontSize").as_ref(), 55, 52, 58),
            sub_color: color(fields.remove("subColor"), "#FFFFFF"),
            panel_width: bounded(fields.remove("panelWidth").as_ref(), 380, 240, 900),
            panel_height: bounded(fields.remove("panelHeight").as_ref(), 728, 220, 2160),
            dev_tab: flag(fields.remove("devTab"), false),
            debug_mode: flag(fields.remove("debugMode"), false),
            dev: dev::clean(&fields.remove("dev").unwrap_or_default()),
            extra: fields,
        }
    }

    pub fn volume_ceiling(&self) -> u16 {
        self.volume_max.clamp(100, 200) / 5 * 5
    }

    pub fn reset_dev(&mut self) {
        self.dev.clear();
        self.debug_mode = false;
        self.fastforward_on_desync = true;
        self.slow_on_desync = true;
    }
}

fn text(value: Option<Value>, default: &str) -> String {
    match value {
        Some(Value::String(s)) => s,
        _ => default.into(),
    }
}

fn choice(value: Option<Value>, choices: &[&str], fallback: &str) -> String {
    let value = text(value, fallback);
    if choices.contains(&value.as_str()) {
        value
    } else {
        fallback.into()
    }
}

fn flag(value: Option<Value>, default: bool) -> bool {
    match value {
        Some(Value::Bool(b)) => b,
        Some(Value::Number(n)) if n.as_u64() == Some(1) => true,
        Some(Value::Number(n)) if n.as_u64() == Some(0) => false,
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "yes" | "on" | "true" => true,
            "0" | "no" | "off" | "false" => false,
            _ => default,
        },
        _ => default,
    }
}

fn bounded(value: Option<&Value>, default: u16, low: u16, high: u16) -> u16 {
    let n = match value {
        Some(Value::Number(n)) => n.as_f64().map(|n| n as i64),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        Some(Value::Bool(b)) => Some(i64::from(*b)),
        _ => None,
    };
    n.map(|n| n.clamp(low.into(), high.into()) as u16)
        .unwrap_or(default)
}

pub fn hex_color(text: &str) -> Option<String> {
    let text = text.trim();
    let digits = text.strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| text.to_ascii_uppercase())
}

fn color(value: Option<Value>, default: &str) -> String {
    hex_color(&text(value, "")).unwrap_or_else(|| default.to_owned())
}

pub fn font_name(text: &str) -> String {
    let name = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 80 {
        "sans-serif".into()
    } else {
        name
    }
}

impl Settings {
    pub fn from_json(bytes: &[u8]) -> io::Result<Self> {
        let Value::Object(mut root) = serde_json::from_slice(bytes)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let mut section = |name: &str| match root.remove(name) {
            Some(Value::Object(map)) => map,
            _ => Fields::new(),
        };
        let connection = Connection::from_fields(section("connection"));
        let appearance = Appearance::from_fields(section("appearance"));
        let saved_rooms = rooms::read(root.remove("savedRooms"), &connection)?;
        Ok(Self {
            connection,
            saved_rooms,
            appearance,
            extra: root,
        })
    }
}

/// A settings dialog edits a clone of data(). Only successful writes replace the committed state.
pub struct ConfigStore {
    path: PathBuf,
    data: Settings,
}

impl ConfigStore {
    pub fn for_channel(channel: Channel) -> io::Result<Self> {
        Self::open(channel.config_dir()?.join("config.json"))
    }

    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let data = match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => Settings::from_json(&fs::read(&path)?)?,
            Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Settings::default(),
            Err(e) => return Err(e),
        };
        Ok(Self { path, data })
    }

    pub fn data(&self) -> &Settings {
        &self.data
    }

    pub fn save(&mut self, draft: &Settings) -> io::Result<()> {
        let data = Settings::from_json(&serde_json::to_vec(draft)?)?;
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.as_file()
            .set_permissions(Permissions::from_mode(0o600))?;
        serde_json::to_writer_pretty(&mut file, &data)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|e| e.error)?;
        self.data = data;
        Ok(())
    }

    pub fn reset_general(&mut self) -> io::Result<()> {
        let mut saved = self.data.clone();
        saved.appearance = Appearance::default();
        self.save(&saved)
    }

    pub fn reset_dev(&mut self) -> io::Result<()> {
        let mut saved = self.data.clone();
        saved.appearance.reset_dev();
        self.save(&saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn dev_writes_do_not_touch_stable_settings_and_symlinked_profiles_are_rejected() {
        let home = tempfile::tempdir().unwrap();
        let profile = |channel: Channel| home.path().join(channel.profile());
        let stable = private_dir(profile(Channel::Stable)).unwrap();
        let dev = private_dir(profile(Channel::Dev)).unwrap();
        for dir in [&stable, &dev] {
            assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        }
        let stable_path = stable.join("config.json");
        let draft_path = dev.join("config.json");
        let mut settings = Settings::default();
        settings.connection.password = "stable fixture".into();
        ConfigStore::open(&stable_path)
            .unwrap()
            .save(&settings)
            .unwrap();
        let saved = fs::read(&stable_path).unwrap();
        let mut draft = ConfigStore::open(draft_path).unwrap();
        assert!(draft.data().connection.password.is_empty());
        draft.reset_general().unwrap();
        assert_eq!(fs::read(&stable_path).unwrap(), saved);
        let link = home.path().join("linked");
        symlink(stable, &link).unwrap();
        assert!(private_dir(link).is_err());
    }
}
