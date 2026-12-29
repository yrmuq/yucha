// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! YoutubeIE._real_extract watch-page meta fallbacks.

use super::{VideoDetails, identifier, text, thumbnail};
use serde_json::{Value, json};
use std::collections::HashMap;

fn duration(s: &str) -> Option<u64> {
    let Some(mut time) = s.strip_prefix("PT") else {
        return s
            .parse()
            .ok()
            .or_else(|| super::clock_ms(s).map(|ms| ms / 1_000));
    };
    let mut total = 0u64;
    for (unit, scale) in [('H', 3600u64), ('M', 60), ('S', 1)] {
        if let Some((n, rest)) = time.split_once(unit) {
            if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            total = total.checked_add(n.parse::<u64>().ok()?.checked_mul(scale)?)?;
            time = rest;
        }
    }
    time.is_empty().then_some(total)
}

fn fields(mut html: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for _ in 0..2048 {
        let Some((_, tail)) = html.split_once('<') else {
            break;
        };
        if let Some(comment) = tail.strip_prefix("!--") {
            let Some((_, rest)) = comment.split_once("-->") else {
                break;
            };
            html = rest;
            continue;
        }
        let mut quote = None;
        let end = tail.bytes().position(|byte| {
            match quote {
                Some(q) if byte == q => quote = None,
                None if matches!(byte, b'\'' | b'"') => quote = Some(byte),
                None if byte == b'>' => return true,
                _ => (),
            }
            false
        });
        let Some(end) = end else { break };
        let tag = &tail[..end];
        html = &tail[end + 1..];
        let name = tag.split_ascii_whitespace().next().unwrap_or_default();
        if name.eq_ignore_ascii_case("/head") || name.eq_ignore_ascii_case("body") {
            break;
        }
        if ["script", "style", "title", "noscript", "template"]
            .iter()
            .any(|s| name.eq_ignore_ascii_case(s))
        {
            let close = format!("</{name}>");
            let Some((_, rest)) = html.split_once(&close) else {
                break;
            };
            html = rest;
            continue;
        }
        if !name.eq_ignore_ascii_case("meta") || tag.len() > 8192 {
            continue;
        }
        // XML parsing keeps quoted attributes intact and decodes numeric and escaped characters.
        let xml = format!(
            "<{}/>",
            tag.trim_end().trim_end_matches('/').replace("&nbsp;", " ")
        );
        let Ok(doc) = roxmltree::Document::parse(&xml) else {
            continue;
        };
        let element = doc.root_element();
        let Some(key) = ["itemprop", "property", "name"]
            .into_iter()
            .find_map(|k| element.attribute(k))
        else {
            continue;
        };
        if matches!(
            key,
            "videoId"
                | "title"
                | "og:title"
                | "twitter:title"
                | "duration"
                | "channelId"
                | "og:image"
                | "twitter:image"
        ) && let Some(content) = element
            .attribute("content")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            values
                .entry(key.to_owned())
                .or_insert_with(|| content.to_owned());
        }
    }
    values
}

pub(crate) fn supplement_page(player: &mut Value, page: &str) {
    let details = &player["videoDetails"];
    let Some(id) = details["videoId"].as_str().filter(|s| identifier(s, 11)) else {
        return;
    };
    let values = fields(page);
    if values.is_empty() || values.get("videoId").is_some_and(|other| other != id) {
        return;
    }
    let get = |key| values.get(key).map(String::as_str);
    let meta = &player["microformat"]["playerMicroformatRenderer"];
    let title = ["og:title", "twitter:title", "title"]
        .into_iter()
        .find_map(get)
        .filter(|_| {
            [details, meta]
                .iter()
                .all(|source| text(&source["title"]).is_none())
        });
    let seconds = get("duration").and_then(duration).filter(|&n| {
        n > 0 && n <= u64::MAX / 1000 && VideoDetails::duration(details, meta).is_none()
    });
    let channel = get("channelId").filter(|s| super::channel(s));
    let image = ["og:image", "twitter:image"]
        .into_iter()
        .filter_map(get)
        .find_map(|raw| thumbnail(&json!({"url":raw}), id));
    let other_id = meta["externalChannelId"]
        .as_str()
        .is_some_and(super::channel);
    let details = &mut player["videoDetails"];
    if let Some(title) = title {
        details["title"] = title.into();
    }
    if let Some(n) = seconds {
        details["lengthSeconds"] = n.into();
    }
    if let Some(channel) = channel
        && !other_id
        && !details["channelId"].as_str().is_some_and(super::channel)
    {
        details["channelId"] = channel.into();
    }
    if let Some(image) = image {
        let item = json!({"url":image.url});
        if let Some(list) = details
            .pointer_mut("/thumbnail/thumbnails")
            .and_then(Value::as_array_mut)
        {
            if list.len() < 32 && !list.iter().any(|i| i["url"] == item["url"]) {
                list.push(item);
            }
        } else {
            details["thumbnail"] = json!({"thumbnails":[item]});
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_fallbacks_ignore_script_data_and_prefer_og_title() {
        let mut player = json!({"videoDetails":{"videoId":"abcdefghijk"}});
        let page = r#"<html><head>
            <!-- <meta property="og:title" content="comment"> -->
            <script>let html = '<meta property="og:title" content="script">';</script>
            <meta name="twitter:title" content="second">
            <meta content="Fish &amp; Chips &#x1F3A5;" property="og:title">
            <meta content="PT1H53M35S" itemprop="duration"/>
            <meta itemprop="channelId" content="UC0123456789012345678901">
            <meta property="og:image" content="https://i.ytimg.com/vi/abcdefghijk/maxresdefault.jpg?x=broken">
            </head><body><meta itemprop="videoId" content="otherVideo1"></body></html>"#;
        supplement_page(&mut player, page);
        let info = VideoDetails::parse(&player, None).unwrap();
        assert_eq!(info.title, "Fish & Chips 🎥");
        assert_eq!(info.duration, Some(6815));
        assert_eq!(info.channel_id.as_deref(), Some("UC0123456789012345678901"));
        assert_eq!(
            info.thumbnails[0].url,
            "https://i.ytimg.com/vi/abcdefghijk/maxresdefault.jpg"
        );
    }

    #[test]
    fn head_does_not_replace_player_metadata_or_hide_thumbnail_dimensions() {
        let mut player = json!({
            "videoDetails":{"videoId":"abcdefghijk"},
            "microformat":{"playerMicroformatRenderer":{
                "title":{"simpleText":"Translated title"},
                "lengthSeconds":"52",
                "thumbnail":{"thumbnails":[{
                    "url":"https://i.ytimg.com/vi/abcdefghijk/maxresdefault.jpg",
                    "width":1280, "height":720
                }]}
            }}
        });
        supplement_page(
            &mut player,
            r#"
          <meta name="title" content="fallback">
          <meta itemprop="duration" content="PT2H">
          <meta property="og:image" content="https://i.ytimg.com/vi/abcdefghijk/maxresdefault.jpg">
        "#,
        );
        let info = VideoDetails::parse(&player, None).unwrap();
        assert_eq!(info.title, "Translated title");
        assert_eq!(info.duration, Some(52));
        assert_eq!(info.thumbnails.len(), 1);
        assert_eq!(info.thumbnails[0].height, Some(720));
    }

    #[test]
    fn mismatched_metadata_and_invalid_durations_are_ignored() {
        let mut player = json!({"videoDetails":{"videoId":"abcdefghijk"}});
        let original = player.clone();
        supplement_page(
            &mut player,
            r#"<meta name="title" content="wrong"><meta itemprop="videoId" content="otherVideo1">"#,
        );
        assert_eq!(player, original);
        for bad in ["PT18446744073709551615H", "PT10Z", "PT1M2M", "PT-2S"] {
            assert!(duration(bad).is_none());
        }
        assert_eq!(duration("PT113M35S"), Some(6815));
    }
}
