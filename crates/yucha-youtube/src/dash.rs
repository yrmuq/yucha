// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Static DASH fallback for whole-file representations (MP4 and WebM).

use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Value, json};
use url::Url;

const MAX_XML: usize = 2 * 1024 * 1024;
const MAX_FORMATS: usize = 512;

fn unsupported(node: Node<'_, '_>) -> bool {
    matches!(
        node.tag_name().name(),
        "ContentProtection"
            | "ProtectionHeader"
            | "Encryption"
            | "pssh"
            | "Laurl"
            | "SegmentTemplate"
            | "SegmentList"
            | "SegmentTimeline"
            | "SegmentURL"
            | "RepresentationIndex"
            | "SubRepresentation"
    ) || node.attributes().any(|a| {
        matches!(a.name(), "default_KID" | "encrypted" | "href" | "sourceURL")
            || (a.name() == "codecs"
                && matches!(a.value().split('.').next(), Some("encv" | "enca")))
            || a.namespace()
                .is_some_and(|ns| ns.starts_with("urn:mpeg:cenc:"))
    })
}

fn media_url(raw: &str) -> Option<Url> {
    if raw.len() > 32768
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'\\' | b'$'))
    {
        return None;
    }
    let (host, rest) = raw.strip_prefix("https://")?.split_once('/')?;
    if host.len() > 253
        || host
            .split('.')
            .any(|label| label.is_empty() || label.len() > 63)
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || rest.split(['?', '/']).next() != Some("videoplayback")
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    crate::segments::is_media_url(&url).then_some(url)
}

fn rate(value: &str) -> Option<u32> {
    let (n, d) = value.split_once('/').unwrap_or((value, "1"));
    let n: u64 = n.parse::<u32>().ok()?.into();
    let d: u64 = d.parse::<u32>().ok()?.into();
    let rounded = (n + d / 2).checked_div(d)?;
    (1..=1000).contains(&rounded).then_some(rounded as u32)
}

fn representation(rep: Node<'_, '_>, group: Node<'_, '_>) -> Option<Value> {
    let mut bases = rep.children().filter(|n| n.has_tag_name("BaseURL"));
    let base = bases.next()?;
    if bases.next().is_some() || !base.children().all(|n| n.is_text()) {
        return None;
    }
    let raw = base.text()?.trim();
    let url = media_url(raw)?;
    let itag = rep
        .attribute("id")?
        .parse::<u32>()
        .ok()
        .filter(|&id| id > 0)?;
    let attr = |name: &str| rep.attribute(name).or_else(|| group.attribute(name));
    let mime = attr("mimeType").filter(|m| m.len() <= 32)?;
    let codecs = attr("codecs").unwrap_or("");
    if codecs.len() > 128
        || !codecs
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return None;
    }
    let mime_type = if codecs.is_empty() {
        mime.to_owned()
    } else {
        format!(r#"{mime}; codecs="{codecs}""#)
    };
    let mut item = json!({"itag":itag,"url":url.as_str(),"mimeType":mime_type});
    if let Some(size) = base.attributes().find(|a| a.name() == "contentLength") {
        item["contentLength"] = json!(size.value().parse::<u64>().ok().filter(|&n| n > 0)?);
    }
    if let Some(bitrate) = attr("bandwidth").and_then(|s| s.parse::<u64>().ok()) {
        item["bitrate"] = json!(bitrate);
    }
    match mime {
        "video/mp4" | "video/webm" => {
            item["height"] = json!(
                attr("height")?
                    .parse::<u16>()
                    .ok()
                    .filter(|n| (1..=16384).contains(n))?
            );
            if let Some(width) = attr("width").and_then(|s| s.parse::<u16>().ok()) {
                item["width"] = json!(width);
            }
            if let Some(fps) = attr("frameRate").and_then(rate) {
                item["fps"] = json!(fps);
            }
        }
        "audio/mp4" | "audio/webm" => {
            let child = |tag: &str| {
                rep.children()
                    .chain(group.children())
                    .find(|n| n.has_tag_name(tag))
            };
            if let Some(lang) = attr("lang") {
                if lang.is_empty()
                    || lang.len() > 35
                    || !lang.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return None;
                }
                let role = child("Role").and_then(|n| n.attribute("value"));
                let mut name: String = child("Label")
                    .and_then(|n| n.text())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(lang)
                    .chars()
                    .take(100)
                    .collect();
                if role == Some("description") {
                    name.push_str(" (descriptive)");
                }
                item["audioTrack"] =
                    json!({"id":lang,"displayName":name,"audioIsDefault":role==Some("main")});
            }
            if let Some(sample) = attr("audioSamplingRate").and_then(|s| s.parse::<u32>().ok()) {
                item["audioSampleRate"] = json!(sample);
            }
            if let Some(channels) = child("AudioChannelConfiguration")
                .and_then(|n| n.attribute("value"))
                .and_then(|s| s.parse::<u8>().ok())
                .filter(|n| (1..=32).contains(n))
            {
                item["audioChannels"] = json!(channels);
            }
        }
        _ => return None,
    }
    Some(item)
}

pub(crate) fn expand(player: &mut Value, xml: &str) -> bool {
    if xml.len() > MAX_XML {
        return false;
    }
    let options = ParsingOptions {
        nodes_limit: 16384,
        ..Default::default()
    };
    let Ok(doc) = Document::parse_with_options(xml, options) else {
        return false;
    };
    let root = doc.root_element();
    if !root.has_tag_name("MPD")
        || !matches!(
            root.tag_name().namespace(),
            None | Some("urn:mpeg:dash:schema:mpd:2011")
        )
        || !matches!(root.attribute("type"), None | Some("static"))
        || doc.descendants().filter(Node::is_element).any(unsupported)
    {
        return false;
    }
    let mut periods = root.children().filter(|n| n.has_tag_name("Period"));
    let Some(period) = periods.next() else {
        return false;
    };
    if periods.next().is_some() {
        return false;
    }
    let Some(data) = player
        .get_mut("streamingData")
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let used = match data.get("adaptiveFormats") {
        Some(Value::Array(v)) => v.len(),
        None => 0,
        _ => return false,
    };
    let mut tracks: Vec<Value> = Vec::new();
    for group in period
        .children()
        .filter(|n| n.has_tag_name("AdaptationSet"))
    {
        for rep in group
            .children()
            .filter(|n| n.has_tag_name("Representation"))
        {
            if let Some(item) = representation(rep, group) {
                if used + tracks.len() >= MAX_FORMATS {
                    return false;
                }
                tracks.push(item);
            }
        }
    }
    if tracks.is_empty() {
        return false;
    }
    if let Some(Value::Array(existing)) = data.get_mut("adaptiveFormats") {
        existing.extend(tracks);
    } else {
        data.insert("adaptiveFormats".into(), Value::Array(tracks));
    }
    true
}
