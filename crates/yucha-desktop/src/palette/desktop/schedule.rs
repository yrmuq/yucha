// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Plasma's #day-night wallpapers follow KNightTime independently of the UI theme.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::STANDARD};

pub(super) fn night(state: &str) -> Option<bool> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    night_at(state, now.as_millis().try_into().ok()?)
}

fn night_at(state: &str, now: u64) -> Option<bool> {
    // KDarkLightSchedule::toState v1 serializes a big-endian QDataStream.
    // Each cycle has noon and two (type, start, end) records in Unix milliseconds.
    if state.len() > 4096 {
        return None;
    }
    let bytes = STANDARD.decode(state).ok()?;
    let (version, rest) = bytes.split_first_chunk::<4>()?;
    let (count, cycles) = rest.split_first_chunk::<4>()?;
    let (cycles, tail) = cycles.as_chunks::<48>();
    if u32::from_be_bytes(*version) != 1
        || !tail.is_empty()
        || cycles.len() != u32::from_be_bytes(*count) as usize
    {
        return None;
    }
    let timestamp = |v: &[u8]| v.first_chunk().copied().map(u64::from_be_bytes);
    let (distance, cycle) = cycles
        .iter()
        .filter_map(|day| Some((now.abs_diff(timestamp(day)?), day)))
        .min_by_key(|(distance, _)| *distance)?;
    if distance > 13 * 60 * 60 * 1000
        || cycle[8..12] != 0_u32.to_be_bytes()
        || cycle[28..32] != 1_u32.to_be_bytes()
    {
        return None;
    }
    // During a crossfade use the image that occupies most of the transition.
    let morning = timestamp(&cycle[12..])?.midpoint(timestamp(&cycle[20..])?);
    let evening = timestamp(&cycle[32..])?.midpoint(timestamp(&cycle[40..])?);
    (morning < evening).then_some(!(morning..evening).contains(&now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_follows_the_nearest_cycle_and_ignores_stale_or_invalid_data() {
        let hour = 3_600_000_u64;
        let mut bytes = vec![0, 0, 0, 1, 0, 0, 0, 2];
        for day in [0, 24] {
            bytes.extend(((day + 12) * hour).to_be_bytes());
            for (kind, start) in [(0_u32, 6), (1_u32, 18)] {
                bytes.extend(kind.to_be_bytes());
                bytes.extend(((day + start) * hour).to_be_bytes());
                bytes.extend(((day + start + 1) * hour).to_be_bytes());
            }
        }
        let schedule = STANDARD.encode(&bytes);
        for (time, night) in [(6, true), (7, false), (18, false), (19, true), (37, false)] {
            assert_eq!(night_at(&schedule, time * hour), Some(night));
        }
        assert_eq!(night_at(&schedule, 72 * hour), None);
        assert_eq!(night_at(&STANDARD.encode(&bytes[..22]), 12 * hour), None);
        assert_eq!(night_at("invalid", 0), None);
    }
}
