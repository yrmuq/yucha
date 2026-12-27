// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later
//! Local, opt-in operations. Network events never call these functions.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Watched {
    /// UTC timestamp in the Syncplay YYYY-MM-DDTHH:MM:SSZ format.
    pub last_watched_at: String,
    #[serde(default, alias = "lastWatchedRoom")]
    pub last_room: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct History(BTreeMap<String, Watched>);

#[derive(Serialize, Deserialize)]
struct File {
    version: u8,
    watched: BTreeMap<String, Watched>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Syncplay watched history",
    )
}

fn leaf(name: &str) -> io::Result<&str> {
    let name = name.rsplit(['/', '\\']).next().ok_or_else(invalid)?;
    if matches!(name, "" | "." | "..") || name.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(name)
}

fn timestamp(value: &str) -> bool {
    value.len() == 20
        && value
            .bytes()
            .zip(b"0000-00-00T00:00:00Z")
            .all(|(byte, &expected)| {
                if expected == b'0' {
                    byte.is_ascii_digit()
                } else {
                    byte == expected
                }
            })
        && (1..=12).contains(&value[5..7].parse::<u8>().unwrap_or_default())
        && (1..=31).contains(&value[8..10].parse::<u8>().unwrap_or_default())
        && &value[11..13] < "24"
        && &value[14..16] < "60"
        && &value[17..19] < "60"
}

impl History {
    pub fn get(&self, filename: &str) -> Option<&Watched> {
        self.0.get(leaf(filename).ok()?)
    }

    pub fn mark(&mut self, filename: &str, room: &str, utc: &str) -> io::Result<()> {
        if !timestamp(utc) {
            return Err(invalid());
        }
        self.0.insert(
            leaf(filename)?.into(),
            Watched {
                last_watched_at: utc.into(),
                last_room: room.into(),
                extra: BTreeMap::new(),
            },
        );
        Ok(())
    }

    pub fn unmark(&mut self, filename: &str) -> io::Result<bool> {
        Ok(self.0.remove(leaf(filename)?).is_some())
    }

    /// Validate the complete import before changing any entries. Newer timestamps win.
    pub fn merge(&mut self, input: &[u8]) -> io::Result<usize> {
        let file: File = serde_json::from_slice(input)?;
        if file.version != 1
            || file
                .watched
                .iter()
                .any(|(name, item)| leaf(name).is_err() || !timestamp(&item.last_watched_at))
        {
            return Err(invalid());
        }
        let mut changed = 0;
        for (name, item) in file.watched {
            let name = leaf(&name)?;
            if self
                .get(name)
                .is_none_or(|old| old.last_watched_at < item.last_watched_at)
            {
                self.0.insert(name.into(), item);
                changed += 1;
            }
        }
        Ok(changed)
    }

    /// Export to the host's atomic settings writer, which owns channel-specific storage.
    pub fn export(&self) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec_pretty(&File {
            version: 1,
            watched: self.0.clone(),
        })?)
    }

    pub fn warnings(&self, files: &[String]) -> Vec<Warning> {
        let watched: BTreeSet<_> = self.0.keys().filter_map(|f| episode(f)).collect();
        let mut covered = watched.clone();
        let mut previous: BTreeMap<String, u16> = BTreeMap::new();
        let mut flagged = BTreeSet::new();
        let mut warnings = Vec::new();
        for (index, file) in files.iter().enumerate() {
            let Some((series, number)) = episode(file) else {
                continue;
            };
            if number >= 3
                && !covered.contains(&(series.clone(), number))
                && !covered.contains(&(series.clone(), number - 1))
                && watched.contains(&(series.clone(), number - 2))
            {
                warnings.push(Warning::Skipped {
                    index,
                    missing: number - 1,
                });
            }
            if let Some(last) = previous.insert(series.clone(), number)
                && Some(number) != last.checked_add(1)
                && flagged.insert(series.clone())
            {
                warnings.push(Warning::Order {
                    index,
                    previous: last,
                    number,
                });
            }
            covered.insert((series, number));
        }
        warnings
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Warning {
    Skipped {
        index: usize,
        missing: u16,
    },
    Order {
        index: usize,
        previous: u16,
        number: u16,
    },
}

/// Recognize season/episode, NxM, episode-word and numbered local filenames.
fn episode(filename: &str) -> Option<(String, u16)> {
    if filename.contains("://") {
        return None;
    }
    let stem = Path::new(leaf(filename).ok()?)
        .file_stem()?
        .to_str()?
        .to_lowercase();
    let mut prefix = Vec::new();
    for token in stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        let pair = token
            .strip_prefix('s')
            .and_then(|s| s.split_once('e'))
            .or_else(|| token.split_once('x'));
        if let Some((season, number)) = pair
            && let (Ok(season), Ok(number)) = (season.parse::<u8>(), number.parse::<u16>())
        {
            return Some((format!("{} s{season}", prefix.join(" ")), number));
        }
        let number = token
            .strip_prefix("episode")
            .or_else(|| token.strip_prefix("ep"))
            .or_else(|| token.strip_prefix('e'))
            .unwrap_or(token);
        if !prefix.is_empty()
            && number.len() <= 3
            && let Ok(n) = number.parse::<u16>()
        {
            return Some((prefix.join(" "), n));
        }
        if !matches!(token, "episode" | "ep" | "e") {
            prefix.push(token);
        }
    }
    None
}

/// Run only after an explicit local selection. Both directions stay in the selected directory.
/// Creating a hard link first guarantees that an existing destination cannot be overwritten.
pub fn move_selected(
    directory: &Path,
    filename: &str,
    folder: &str,
    watched: bool,
    create: bool,
) -> io::Result<PathBuf> {
    if leaf(filename)? != filename
        || leaf(folder)? != folder
        || !directory.symlink_metadata()?.is_dir()
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let subdir = directory.join(folder);
    if create && watched && !subdir.try_exists()? {
        fs::create_dir(&subdir)?;
    }
    if !subdir.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut src = directory.join(filename);
    let mut dest = subdir.join(filename);
    if !watched {
        std::mem::swap(&mut src, &mut dest);
    }
    if !src.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    fs::hard_link(&src, &dest)?;
    fs::remove_file(src)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_merge_is_atomic_and_uses_latest_entry() {
        let mut local = History::default();
        local
            .mark("series.S01E01.mkv", "r", "2026-01-02T00:00:00Z")
            .unwrap();
        let mut imported = History::default();
        assert_eq!(imported.merge(&local.export().unwrap()).unwrap(), 1);
        assert!(imported.merge(br#"{"version":2,"watched":{}}"#).is_err());
        assert_eq!(local, imported);
        assert_eq!(
            local.warnings(&["series.S01E03.mkv".into(), "series.S01E02.mkv".into()]),
            vec![
                Warning::Skipped {
                    index: 0,
                    missing: 2
                },
                Warning::Order {
                    index: 1,
                    previous: 3,
                    number: 2
                }
            ]
        );
    }
    #[test]
    fn selected_moves_reject_parent_paths_and_existing_destinations() {
        let dir = std::env::temp_dir().join(format!("yucha-watched-{:x}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("film"), "file").unwrap();
        assert!(move_selected(&dir, "../film", "Watched", true, true).is_err());
        let target = move_selected(&dir, "film", "Watched", true, true).unwrap();
        fs::write(dir.join("film"), "different").unwrap();
        assert!(move_selected(&dir, "film", "Watched", false, false).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "file");
        assert_eq!(fs::read_to_string(dir.join("film")).unwrap(), "different");
        fs::remove_dir_all(dir).unwrap();
    }
}
