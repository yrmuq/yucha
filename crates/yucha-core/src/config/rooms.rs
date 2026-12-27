// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! The original connection remains the startup room. Other rooms keep their own credentials.

use super::{Connection, Settings, Value, io};

impl Connection {
    pub fn same_server_login(&self, other: &Self) -> bool {
        self.host.trim().eq_ignore_ascii_case(other.host.trim())
            && self.port == other.port
            && self.name.trim() == other.name.trim()
            && self.password == other.password
    }

    fn same_profile(&self, other: &Self) -> bool {
        self.host.trim().eq_ignore_ascii_case(other.host.trim())
            && self.port == other.port
            && self.name.trim() == other.name.trim()
            && self.room.trim() == other.room.trim()
    }
}

pub(super) fn read(value: Option<Value>, active: &Connection) -> io::Result<Vec<Connection>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Value::Array(values) = value else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let mut rooms: Vec<Connection> = Vec::new();
    for row in values {
        let Value::Object(fields) = row else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let room = Connection::from_fields(fields);
        if !room.configured() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !room.same_profile(active) && !rooms.iter().any(|r| r.same_profile(&room)) {
            rooms.push(room);
        }
    }
    Ok(rooms)
}

impl Settings {
    /// The active profile comes first. Disconnecting preserves the profile and disables auto-join.
    pub fn rooms(&self) -> impl Iterator<Item = &Connection> {
        std::iter::once(&self.connection)
            .filter(|room| room.configured())
            .chain(&self.saved_rooms)
    }

    pub fn room_exists(&self, index: Option<usize>, entry: &Connection) -> bool {
        self.rooms()
            .enumerate()
            .any(|(i, r)| Some(i) != index && r.same_profile(entry))
    }

    pub fn disconnect_room(&mut self) {
        if self.connection.configured() {
            self.saved_rooms
                .insert(0, std::mem::take(&mut self.connection));
        }
    }

    pub fn remove_room(&mut self, index: usize) -> bool {
        if index == 0 && self.connection.configured() {
            self.connection = Connection::default();
            return true;
        }
        let offset = index - usize::from(self.connection.configured());
        if offset >= self.saved_rooms.len() {
            return false;
        }
        self.saved_rooms.remove(offset);
        true
    }

    /// Edit one specific profile. Never overwrite another room with the same name.
    pub fn put_room(&mut self, index: Option<usize>, entry: Connection, active: bool) -> bool {
        if !entry.configured() || self.room_exists(index, &entry) {
            return false;
        }
        if let Some(i) = index {
            if !active && (i != 0 || !self.connection.configured()) {
                let Some(slot) = self
                    .saved_rooms
                    .get_mut(i - usize::from(self.connection.configured()))
                else {
                    return false;
                };
                *slot = entry;
                return true;
            }
            if !self.remove_room(i) {
                return false;
            }
        }
        if active {
            self.disconnect_room();
            self.connection = entry;
        } else {
            self.saved_rooms.push(entry);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigStore;
    fn old() -> Settings {
        Settings::from_json(br#"{"connection":{"name":"Ana","room":"cinema","host":"a.test","password":" a ","future":7},"opaque":42}"#).unwrap()
    }
    #[test]
    fn old_profile_survives_switch_edit_reset_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut store = ConfigStore::open(path.clone()).unwrap();
        let mut config = old();
        assert_eq!(config.rooms().count(), 1);
        let mut other = config.connection.clone();
        other.host = "b.test".into();
        other.password = " b ".into();
        assert!(config.put_room(None, other.clone(), true));
        let mut original = config.rooms().nth(1).unwrap().clone();
        original.room = "renamed".into();
        assert!(config.put_room(Some(1), original.clone(), false));
        assert!(config.put_room(Some(1), original.clone(), true));
        store.save(&config).unwrap();
        store.reset_general().unwrap();
        store.reset_dev().unwrap();
        let mut saved = ConfigStore::open(path).unwrap().data().clone();
        assert!(saved.connection == original);
        assert!(saved.rooms().nth(1) == Some(&other));
        assert_eq!(saved.connection.password, " a ");
        assert_eq!(saved.connection.extra["future"], 7);
        assert_eq!(saved.extra["opaque"], 42);
        saved.disconnect_room();
        let mut saved = Settings::from_json(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(!saved.connection.configured());
        assert_eq!(saved.rooms().count(), 2);
        assert!(saved.remove_room(0));
        assert!(saved.rooms().next() == Some(&other));
        assert!(!saved.remove_room(4));
    }
    #[test]
    fn duplicates_and_stale_indices_cannot_replace_credentials() {
        let mut data = old();
        let mut next = data.connection.clone();
        next.host = "A.TEST".into();
        next.password = "wrong".into();
        assert!(!data.put_room(None, next.clone(), true));
        next.room = "other".into();
        assert!(!data.put_room(Some(7), next.clone(), false));
        assert!(data.put_room(None, next, false));
        assert_eq!(data.connection.password, " a ");
        assert_eq!(data.rooms().count(), 2);
    }
}
