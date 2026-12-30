// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Rich YouTube video metadata, live status, and chapter extraction adapted from yt-dlp 2026.12.12.

mod head;
pub(crate) use head::supplement_page;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveStatus {
    #[default]
    NotLive,
    IsLive,
    IsUpcoming,
    WasLive,
    PostLive,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoDetails {
    pub id: String,
    pub webpage_url: String,
    pub title: String,
    pub description: Option<String>,
    pub duration: Option<u64>,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub uploader_id: Option<String>,
    pub upload_date: Option<String>,
    pub publish_date: Option<String>,
    pub view_count: Option<u64>,
    pub like_count: Option<u64>,
    pub age_limit: u8,
    pub is_live: bool,
    pub live_status: LiveStatus,
    pub release_timestamp: Option<String>,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    pub chapters: Vec<Chapter>,
    pub thumbnails: Vec<Thumbnail>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chapter {
    pub start_ms: u64,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thumbnail {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten().take(512)
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn rich(value: &Value, limit: usize) -> Option<String> {
    let plain = [value, &value["simpleText"], &value["content"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty());
    let raw = match plain {
        Some(s) => s.chars().take(limit).collect::<String>(),
        None => items(if value.is_array() {
            value
        } else {
            &value["runs"]
        })
        .filter_map(|run| run["text"].as_str())
        .flat_map(str::chars)
        .take(limit)
        .collect(),
    };
    (!raw.trim().is_empty()).then_some(raw)
}

fn text(value: &Value) -> Option<String> {
    Some(
        rich(value, 400)?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn channel(id: &str) -> bool {
    id.starts_with("UC") && identifier(id, 24)
}

fn first_collaborator(owner: &Value) -> Option<String> {
    items(&owner["attributedTitle"]["commandRuns"]).find_map(|run| {
        let list = run.pointer(concat!(
            "/onTap/innertubeCommand/showDialogCommand/panelLoadingStrategy",
            "/inlineContent/dialogViewModel/customContent/listViewModel/listItems"
        ))?;
        items(list).find_map(|row| text(&row["listItemViewModel"]["title"]))
    })
}

fn identifier(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(crate) fn compute_live_status(player: &Value) -> LiveStatus {
    let details = &player["videoDetails"];
    let micro = &player["microformat"]["playerMicroformatRenderer"];
    let broadcast = &micro["liveBroadcastDetails"];
    let post_live = details["isPostLiveDvr"].as_bool() == Some(true);
    let is_live =
        details["isLive"].as_bool() == Some(true) || broadcast["isLiveNow"].as_bool() == Some(true);
    let is_upcoming = details["isUpcoming"].as_bool() == Some(true)
        || player
            .pointer("/playabilityStatus/status")
            .and_then(Value::as_str)
            == Some("LIVE_STREAM_OFFLINE");
    let live_content = details["isLiveContent"].as_bool() == Some(true);
    if post_live {
        LiveStatus::PostLive
    } else if is_live {
        LiveStatus::IsLive
    } else if is_upcoming {
        LiveStatus::IsUpcoming
    } else if live_content {
        LiveStatus::WasLive
    } else {
        LiveStatus::NotLive
    }
}

fn parse_like_count(data: &Value) -> Option<u64> {
    let contents = &data["contents"]["twoColumnWatchNextResults"]["results"]["results"]["contents"];
    for row in items(contents) {
        let Some(buttons) = row
            .pointer("/videoPrimaryInfoRenderer/videoActions/menuRenderer/topLevelButtons")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for btn in buttons {
            if let Some(n) = btn
                .pointer("/segmentedLikeDislikeButtonViewModel/likeButtonViewModel/likeButtonViewModel/toggleButtonViewModel/toggleButtonViewModel/defaultButtonViewModel/buttonViewModel/accessibilityText")
                .and_then(Value::as_str)
                .and_then(digits_in_text)
            {
                return Some(n);
            }
            if let Some(n) = btn
                .pointer("/segmentedLikeDislikeButtonRenderer/likeCount")
                .and_then(number)
            {
                return Some(n);
            }
        }
    }
    None
}

fn digits_in_text(s: &str) -> Option<u64> {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 15 {
        return None;
    }
    digits.parse().ok()
}

fn normalize_date(raw: &str) -> Option<String> {
    let date_part = raw.split('T').next()?.trim();
    let cleaned: String = date_part.chars().filter(|c| c.is_ascii_digit()).collect();
    (cleaned.len() == 8).then_some(cleaned)
}

impl VideoDetails {
    fn duration(details: &Value, micro: &Value) -> Option<u64> {
        [details, micro]
            .into_iter()
            .filter_map(|d| number(&d["lengthSeconds"]))
            .find(|&n| n > 0 && n <= u64::MAX / 1000)
    }

    /// Parse public video metadata from a player response and optional `ytInitialData`.
    pub fn parse(player: &Value, initial_data: Option<&Value>) -> Option<Self> {
        let details = &player["videoDetails"];
        let id = details["videoId"].as_str().filter(|s| identifier(s, 11))?;
        let micro = &player["microformat"]["playerMicroformatRenderer"];
        let data = initial_data.unwrap_or(&Value::Null);
        let overlay = &data["playerOverlays"]["playerOverlayRenderer"];
        let contents =
            &data["contents"]["twoColumnWatchNextResults"]["results"]["results"]["contents"];
        let owner = items(contents)
            .find_map(|r| r.pointer("/videoSecondaryInfoRenderer/owner/videoOwnerRenderer"))
            .unwrap_or(&Value::Null);
        let title = text(&details["title"])
            .or_else(|| text(&micro["title"]))
            .or_else(|| {
                description_items(data)
                    .find_map(|i| text(&i["videoDescriptionHeaderRenderer"]["title"]))
            })
            .or_else(|| {
                text(&overlay["videoDetails"]["playerOverlayVideoDetailsRenderer"]["title"])
            })
            .or_else(|| items(contents).find_map(|i| text(&i["videoPrimaryInfoRenderer"]["title"])))
            .unwrap_or_default();
        let description = details["shortDescription"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(65536).collect::<String>())
            .or_else(|| rich(&micro["description"], 65536))
            .or_else(|| {
                description_items(data).find_map(|i| {
                    rich(
                        &i["expandableVideoDescriptionBodyRenderer"]["attributedDescriptionBodyText"],
                        65536,
                    )
                })
            });
        let live_status = compute_live_status(player);
        let is_live = live_status == LiveStatus::IsLive;
        let duration = if is_live {
            None
        } else {
            Self::duration(details, micro)
        };
        let channel_id = [
            &details["channelId"],
            &micro["externalChannelId"],
            &owner["navigationEndpoint"]["browseEndpoint"]["browseId"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| channel(s))
        .map(str::to_owned);
        let channel_name = text(&owner["title"])
            .or_else(|| first_collaborator(owner))
            .or_else(|| text(&details["author"]))
            .or_else(|| text(&micro["ownerChannelName"]));
        let uploader_id = micro["ownerProfileUrl"]
            .as_str()
            .and_then(|u| u.rsplit('/').next())
            .filter(|s| s.starts_with('@') && s.len() <= 128)
            .map(str::to_owned)
            .or_else(|| {
                owner
                    .pointer("/navigationEndpoint/browseEndpoint/canonicalBaseUrl")
                    .and_then(Value::as_str)
                    .and_then(|s| s.strip_prefix('/'))
                    .filter(|s| s.starts_with('@') && s.len() <= 128)
                    .map(str::to_owned)
            });
        let upload_date = micro["uploadDate"].as_str().and_then(normalize_date);
        let publish_date = micro["publishDate"].as_str().and_then(normalize_date);
        let view_count = number(&details["viewCount"]).or_else(|| number(&micro["viewCount"]));
        let like_count = number(&micro["likeCount"]).or_else(|| parse_like_count(data));
        let age_limit = if micro["isFamilySafe"].as_bool() == Some(false)
            || player
                .pointer("/playabilityStatus/desktopLegacyAgeGateReason")
                .is_some()
        {
            18
        } else {
            0
        };
        let release_timestamp = micro
            .pointer("/liveBroadcastDetails/startTimestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let categories = micro["category"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(|s| vec![s.to_owned()])
            .unwrap_or_default();
        let tags = details["keywords"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .take(100)
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let chapters = duration
            .map(|n| chapters(overlay, data, n * 1000, details, micro))
            .unwrap_or_default();
        let mut thumbnails: Vec<Thumbnail> = Vec::new();
        for source in [details, micro] {
            for item in items(&source["thumbnail"]["thumbnails"]).take(32) {
                let Some(thumb) = thumbnail(item, id) else {
                    continue;
                };
                if let Some(previous) = thumbnails.iter_mut().find(|t| t.url == thumb.url) {
                    previous.width = previous.width.or(thumb.width);
                    previous.height = previous.height.or(thumb.height);
                } else {
                    thumbnails.push(thumb);
                }
            }
        }
        thumbnails.sort_by_key(|t| {
            u64::from(t.width.unwrap_or_default()) * u64::from(t.height.unwrap_or_default())
        });
        Some(Self {
            id: id.to_owned(),
            webpage_url: format!("https://www.youtube.com/watch?v={id}"),
            title,
            description,
            duration,
            channel_id,
            channel_name,
            uploader_id,
            upload_date,
            publish_date,
            view_count,
            like_count,
            age_limit,
            is_live,
            live_status,
            release_timestamp,
            categories,
            tags,
            chapters,
            thumbnails,
        })
    }
}

fn thumbnail(item: &Value, id: &str) -> Option<Thumbnail> {
    let raw = item["url"].as_str().filter(|s| s.len() <= 4096)?;
    let mut url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    let mut path = url.path_segments()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !(host.ends_with(".ytimg.com") || host == "img.youtube.com")
        || !matches!(path.next()?, "vi" | "vi_webp" | "an_webp")
        || path.next()? != id
        || path.next()?.is_empty()
    {
        return None;
    }
    if url.path().contains("/maxresdefault.") {
        url.set_query(None);
    }
    let size = |name: &str| u32::try_from(number(&item[name])?).ok().filter(|n| *n > 0);
    Some(Thumbnail {
        url: url.into(),
        width: size("width"),
        height: size("height"),
    })
}

fn panels(data: &Value) -> impl Iterator<Item = &Value> {
    items(&data["engagementPanels"])
        .take(32)
        .filter_map(|p| p.pointer("/engagementPanelSectionListRenderer/content"))
}

fn description_items(data: &Value) -> impl Iterator<Item = &Value> {
    panels(data).flat_map(|p| items(&p["structuredDescriptionContentRenderer"]["items"]))
}

fn clock_ms(value: &str) -> Option<u64> {
    let mut parts = value.rsplit(':');
    let seconds = parts.next()?;
    let minutes = parts.next()?;
    let hours = parts.next();
    if parts.next().is_some() || seconds.len() != 2 || minutes.len() > 2 {
        return None;
    }
    let digits = |s: &str| {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<u64>().ok()
        } else {
            None
        }
    };
    let sec = digits(seconds)?;
    let min = digits(minutes)?;
    if sec >= 60 || (hours.is_some() && min >= 60) {
        return None;
    }
    digits(hours.unwrap_or("0"))?
        .checked_mul(3600)?
        .checked_add(min * 60 + sec)?
        .checked_mul(1000)
}

fn chapters(
    overlay: &Value,
    data: &Value,
    end: u64,
    details: &Value,
    micro: &Value,
) -> Vec<Chapter> {
    let mut chapters = Vec::new();
    let bar = &overlay["decoratedPlayerBarRenderer"]["decoratedPlayerBarRenderer"]["playerBar"]["chapteredPlayerBarRenderer"];
    for item in items(&bar["chapters"]) {
        let entry = &item["chapterRenderer"];
        if let (Some(start_ms), Some(title)) = (
            number(&entry["timeRangeStartMillis"]),
            text(&entry["title"]),
        ) && start_ms < end
            && chapters
                .last()
                .is_none_or(|last: &Chapter| last.start_ms < start_ms)
        {
            chapters.push(Chapter { start_ms, title });
        }
    }
    for panel in panels(data) {
        if !chapters.is_empty() {
            break;
        }
        for item in items(&panel["macroMarkersListRenderer"]["contents"]) {
            let entry = &item["macroMarkersListItemRenderer"];
            if let Some(start_ms) = text(&entry["timeDescription"]).and_then(|s| clock_ms(&s))
                && start_ms < end
                && chapters.last().is_none_or(|last| last.start_ms < start_ms)
                && let Some(title) = text(&entry["title"])
            {
                chapters.push(Chapter { start_ms, title });
            }
        }
    }
    if !chapters.is_empty() {
        return chapters;
    }
    if let Some(raw) = details["shortDescription"].as_str() {
        return description_chapters(raw, end);
    }
    let description = rich(&micro["description"], 65536).or_else(|| {
        description_items(data).find_map(|i| {
            let body = &i["expandableVideoDescriptionBodyRenderer"];
            rich(&body["attributedDescriptionBodyText"], 65536)
        })
    });
    description_chapters(description.as_deref().unwrap_or_default(), end)
}

fn description_chapters(description: &str, end: u64) -> Vec<Chapter> {
    let mut chapters = Vec::new();
    for line in description.lines().take(512) {
        let line = line.trim();
        let pair = line
            .split_once(char::is_whitespace)
            .and_then(|(stamp, title)| {
                Some((
                    clock_ms(stamp.trim_end_matches(separator))?,
                    title.trim_start_matches(separator),
                ))
            })
            .or_else(|| {
                let (title, stamp) = line.rsplit_once(char::is_whitespace)?;
                Some((clock_ms(stamp)?, title.trim_end_matches(separator)))
            });
        if let Some((start_ms, title)) = pair
            && start_ms < end
        {
            let title: String = title.chars().take(400).collect();
            if !title.is_empty() {
                chapters.push(Chapter { start_ms, title });
            }
        }
    }
    chapters.sort_by_key(|c| c.start_ms);
    chapters.dedup_by_key(|c| c.start_ms);
    chapters
}

fn separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '–' | '—' | '|' | ':' | '.' | '•' | ')')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_rich_metadata_and_live_status() {
        let p = json!({
            "videoDetails": {
                "videoId": "abcdefghijk",
                "title": "Live Concert",
                "author": "Artist",
                "channelId": "UC0123456789012345678901",
                "viewCount": "123456",
                "isLive": true,
                "isLiveContent": true,
                "keywords": ["music", "live"],
                "shortDescription": "Live stream description"
            },
            "microformat": {
                "playerMicroformatRenderer": {
                    "uploadDate": "2026-12-01T00:00:00-08:00",
                    "publishDate": "2026-12-01",
                    "category": "Music",
                    "ownerProfileUrl": "http://www.youtube.com/@artist",
                    "liveBroadcastDetails": {
                        "isLiveNow": true,
                        "startTimestamp": "2026-12-01T10:00:00+00:00"
                    }
                }
            }
        });
        let info = VideoDetails::parse(&p, None).unwrap();
        assert_eq!(info.title, "Live Concert");
        assert!(info.is_live);
        assert_eq!(info.live_status, LiveStatus::IsLive);
        assert_eq!(info.duration, None);
        assert_eq!(info.view_count, Some(123456));
        assert_eq!(info.upload_date.as_deref(), Some("20261201"));
        assert_eq!(info.uploader_id.as_deref(), Some("@artist"));
        assert_eq!(info.categories, vec!["Music"]);
        assert_eq!(info.tags, vec!["music", "live"]);
    }
}
