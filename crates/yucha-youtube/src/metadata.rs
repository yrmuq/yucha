// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Public watch metadata and chapter sources from yt-dlp 2026.12.12.

mod head;
pub(super) use head::supplement_page;

use serde_json::Value;
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoDetails {
    pub id: String,
    pub title: String,
    pub duration: Option<u64>,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub chapters: Vec<Chapter>,
    pub thumbnails: Vec<Thumbnail>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chapter {
    pub start_ms: u64,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

impl VideoDetails {
    fn duration(details: &Value, micro: &Value) -> Option<u64> {
        [details, micro]
            .into_iter()
            .filter_map(|d| number(&d["lengthSeconds"]))
            .find(|&n| n > 0 && n <= u64::MAX / 1000)
    }

    /// Metadata does not establish playability or authorization.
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
        let duration = Self::duration(details, micro);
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
            title,
            duration,
            channel_id,
            channel_name,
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
    // YouTube sometimes attaches invalid resize parameters to maxresdefault.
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
    // A deliberately empty original description takes precedence.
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

    fn player() -> Value {
        json!({"videoDetails":{"videoId":"abcdefghijk","title":"  Example\n video", "lengthSeconds":"4000",
            "shortDescription":"Outro 1:00:00\n0:00 - Intro\n0:00 Duplicate\n82:61 Invalid\n79:02 Beyond"}})
    }

    #[test]
    fn original_timeline_wins_over_other_sources() {
        let data = json!({"playerOverlays":{"playerOverlayRenderer":{"decoratedPlayerBarRenderer":
        {"decoratedPlayerBarRenderer":{"playerBar":{"chapteredPlayerBarRenderer":{"chapters":[
            {"chapterRenderer":{"timeRangeStartMillis":"1575","title":{"simpleText":"Marker"}}},
            {"chapterRenderer":{"timeRangeStartMillis":4000000,"title":"Outside"}}
        ]}}}}}}});
        let info = VideoDetails::parse(&player(), Some(&data)).unwrap();
        assert_eq!(info.title, "Example video");
        assert_eq!(
            info.chapters,
            [Chapter {
                start_ms: 1575,
                title: "Marker".into()
            }]
        );
    }

    #[test]
    fn panel_and_description_chapters_are_bounded_and_ordered() {
        let data = json!({"engagementPanels":[{"engagementPanelSectionListRenderer":{"content":
        {"macroMarkersListRenderer":{"contents":[{"macroMarkersListItemRenderer":{
            "timeDescription":{"simpleText":"01:09"},"title":{"runs":[{"text":"Part "},{"text":"two"}]}
        }}]}}}}]});
        let info = VideoDetails::parse(&player(), Some(&data)).unwrap();
        assert_eq!(
            info.chapters,
            [Chapter {
                start_ms: 69000,
                title: "Part two".into()
            }]
        );
        let info = VideoDetails::parse(&player(), None).unwrap();
        assert_eq!(
            info.chapters,
            [
                Chapter {
                    start_ms: 0,
                    title: "Intro".into()
                },
                Chapter {
                    start_ms: 3600000,
                    title: "Outro".into()
                }
            ]
        );
        assert!(clock_ms("18446744073709551615:00:00").is_none());
    }

    #[test]
    fn structured_description_fills_missing_title_and_chapters() {
        let data = json!({"engagementPanels":[{"engagementPanelSectionListRenderer":{"content":
          {"structuredDescriptionContentRenderer":{"items":[
            {"videoDescriptionHeaderRenderer":{"title":[{"text":"Part "},{"text":"two"}]}},
            {"expandableVideoDescriptionBodyRenderer":{"attributedDescriptionBodyText":{
               "content":"0:00: Intro!\n1:07 — Part two (live)\n7:00 Outside"}}}
          ]}}
        }}]});
        let mut player = json!({"videoDetails":{"videoId":"abcdefghijk","lengthSeconds":120}});
        let info = VideoDetails::parse(&player, Some(&data)).unwrap();
        assert_eq!(info.title, "Part two");
        assert_eq!(
            info.chapters,
            [
                Chapter {
                    start_ms: 0,
                    title: "Intro!".into()
                },
                Chapter {
                    start_ms: 67000,
                    title: "Part two (live)".into()
                },
            ]
        );
        player["microformat"] = json!({"playerMicroformatRenderer":{"description":{
            "simpleText":"", "runs":[{"text":"0:00 First\n"},{"text":"0:33 Second"}]
        }}});
        let info = VideoDetails::parse(&player, Some(&data)).unwrap();
        assert_eq!(info.chapters[1].start_ms, 33000);
        player["videoDetails"]["shortDescription"] = json!("");
        assert!(
            VideoDetails::parse(&player, Some(&data))
                .unwrap()
                .chapters
                .is_empty()
        );
    }

    #[test]
    fn malformed_structured_chapters_cannot_reorder_the_timeline() {
        let marker = |time| {
            json!({"macroMarkersListItemRenderer":{
                "timeDescription":{"runs":[{"text":time}]},"title":"Title"
            }})
        };
        let data = json!({"engagementPanels":[{"engagementPanelSectionListRenderer":{"content":
            {"macroMarkersListRenderer":{"contents":[marker("1:00"),marker("0:40"),marker("1:10")]}}
        }}]});
        let info = VideoDetails::parse(&player(), Some(&data)).unwrap();
        assert_eq!(
            info.chapters
                .iter()
                .map(|chapter| chapter.start_ms)
                .collect::<Vec<_>>(),
            [60000, 70000]
        );
    }

    #[test]
    fn only_deduplicated_thumbnails_for_the_exact_video() {
        let mut p = player();
        let image = json!({"url":"https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg","width":"480","height":360});
        p["videoDetails"]["thumbnail"] = json!({"thumbnails":[image,{"url":"https://i.ytimg.com/vi/otherVideo1/high.jpg"},
            {"url":"https://i.ytimg.com.invalid/vi/abcdefghijk/bad.jpg"},{"url":"http://127.0.0.1/image"}]});
        p["microformat"] = json!({"playerMicroformatRenderer":{"externalChannelId":"UC0123456789012345678901","ownerChannelName":"Owner","thumbnail":{"thumbnails":[image]}}});
        let info = VideoDetails::parse(&p, None).unwrap();
        assert_eq!(info.thumbnails.len(), 1);
        assert_eq!(info.thumbnails[0].width, Some(480));
        assert_eq!(info.channel_name.as_deref(), Some("Owner"));
        assert_eq!(info.channel_id.as_deref(), Some("UC0123456789012345678901"));
        p["videoDetails"]["videoId"] = json!("../");
        assert!(VideoDetails::parse(&p, None).is_none());
    }
}
