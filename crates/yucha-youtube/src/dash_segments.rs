// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Static and Dynamic (Live) DASH segmented manifest parser supporting MP4 and WebM.

use crate::segments::{Rendition, Resource, Segment, Timeline, Variant, media_url};
use roxmltree::{Document, Node, ParsingOptions};
use std::sync::Arc;
use url::Url;

const MAX_SEGMENTS: usize = 32_768;
const MAX_URL_BYTES: usize = 32_768;

fn unsupported(node: Node<'_, '_>) -> bool {
    matches!(
        node.tag_name().name(),
        "ContentProtection"
            | "ProtectionHeader"
            | "Encryption"
            | "pssh"
            | "Laurl"
            | "RepresentationIndex"
            | "SubRepresentation"
            | "BitstreamSwitching"
            | "EssentialProperty"
            | "Location"
            | "PatchLocation"
    ) || node.attributes().any(|a| {
        matches!(a.name(), "default_KID" | "encrypted" | "href")
            || a.namespace()
                .is_some_and(|ns| ns.starts_with("urn:mpeg:cenc:"))
            || (a.name() == "codecs"
                && a.value()
                    .split(',')
                    .any(|s| matches!(s.trim().split('.').next(), Some("encv" | "enca"))))
    })
}

fn child<'a, 'b>(node: Node<'a, 'b>, tag: &str) -> Option<Node<'a, 'b>> {
    node.children().find(|c| c.has_tag_name(tag))
}

fn duration_ms(raw: &str) -> Option<u64> {
    let mut time = raw.strip_prefix("PT")?;
    let mut secs = 0u64;
    for (unit, multiplier) in [('H', 3600), ('M', 60)] {
        if let Some((n, rest)) = time.split_once(unit) {
            secs = secs.checked_add(n.parse::<u64>().ok()?.checked_mul(multiplier)?)?;
            time = rest;
        }
    }
    let more = if time.is_empty() {
        0.0
    } else {
        time.strip_suffix('S')?.parse::<f64>().ok()?
    };
    if !(0.0..=604800.).contains(&more) || secs > 604800 || raw == "PT" {
        return None;
    }
    Some(secs * 1000 + (more * 1000.).round() as u64)
}

fn integer(node: Node<'_, '_>, key: &str, fallback: u64) -> Option<u64> {
    node.attribute(key)
        .map_or(Some(fallback), |s| s.parse().ok())
}

fn address(base: &Url, node: Node<'_, '_>) -> Option<Url> {
    let mut urls = node.children().filter(|n| n.has_tag_name("BaseURL"));
    let Some(url) = urls.next() else {
        return Some(base.clone());
    };
    if urls.next().is_some() || !url.children().all(|n| n.is_text()) {
        return None;
    }
    media_url(base, url.text()?.trim())
}

fn resource(base: &Url, path: &str, range: Option<&str>, budget: &mut usize) -> Option<Resource> {
    if path.len() > MAX_URL_BYTES || (path.is_empty() && range.is_none()) {
        return None;
    }
    let url = media_url(base, path)?;
    *budget = budget.checked_sub(url.as_str().len() + 192)?;
    let range = if let Some(s) = range {
        let (start, end) = s.split_once('-')?;
        let (start, end) = (start.parse::<u64>().ok()?, end.parse::<u64>().ok()?);
        if start > end || end == u64::MAX {
            return None;
        }
        Some((start, end))
    } else {
        None
    };
    Some(Resource { url, range })
}

fn expand(template: &str, rep: Node<'_, '_>, number: u64, time: u64) -> Option<String> {
    if template.len() > MAX_URL_BYTES {
        return None;
    }
    let (mut text, query) = template.split_at(template.find('?').unwrap_or(template.len()));
    if query.contains('$') {
        return None;
    }
    let mut output = String::new();
    while let Some((prefix, rest)) = text.split_once('$') {
        let (name, tail) = rest.split_once('$')?;
        output.push_str(prefix);
        match name {
            "" => output.push('$'),
            "RepresentationID" => {
                let id = rep.attribute("id")?;
                if id.is_empty()
                    || id.len() > 128
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    return None;
                }
                output.push_str(id);
            }
            _ => {
                let (key, width) = if let Some((key, pad)) = name.split_once("%0") {
                    (
                        key,
                        pad.strip_suffix('d')?
                            .parse::<usize>()
                            .ok()
                            .filter(|w| *w <= 20)?,
                    )
                } else {
                    (name, 0)
                };
                let value = match key {
                    "Number" => number,
                    "Time" => time,
                    "Bandwidth" => rep.attribute("bandwidth")?.parse().ok()?,
                    _ => return None,
                };
                output.push_str(&format!("{value:0width$}"));
            }
        }
        if output.len() > MAX_URL_BYTES {
            return None;
        }
        text = tail;
    }
    output.push_str(text);
    output.push_str(query);
    (output.len() <= MAX_URL_BYTES).then_some(output)
}

fn timings(
    plan: Node<'_, '_>,
    length_ms: Option<u64>,
    count: usize,
    is_live: bool,
) -> Option<Vec<(u64, u64)>> {
    let scale = integer(plan, "timescale", 1)?;
    if scale == 0 || scale > u64::from(u32::MAX) {
        return None;
    }
    let offset = integer(plan, "presentationTimeOffset", 0)?;
    let mut current = offset;
    let end = if is_live {
        None
    } else {
        match length_ms {
            Some(ms) => Some(offset.checked_add(ms.checked_mul(scale)?.div_ceil(1000))?),
            None => None,
        }
    };
    let stamp = |n: u64| Some(n.saturating_sub(offset).checked_mul(1000)?.div_ceil(scale));
    let mut out = Vec::new();
    let mut append = |start: u64, d: u64, n: u64| -> Option<u64> {
        if n == 0 || d == 0 || n > (MAX_SEGMENTS - out.len()) as u64 {
            return None;
        }
        let mut t = start;
        for _ in 0..n {
            let next = t.checked_add(d)?;
            let finish = next.min(end.unwrap_or(next));
            let ms = stamp(finish)?.checked_sub(stamp(t)?)?;
            if ms == 0 || ms > 3_600_000 {
                return None;
            }
            out.push((t, ms));
            t = next;
        }
        Some(t)
    };
    if let Some(timeline) = child(plan, "SegmentTimeline") {
        let mut rows = timeline.children().filter(Node::is_element).peekable();
        let mut first_row = true;
        while let Some(row) = rows.next() {
            if !row.has_tag_name("S") {
                return None;
            }
            if let Some(explicit_t) = row.attribute("t").and_then(|s| s.parse::<u64>().ok()) {
                if is_live && first_row {
                    current = explicit_t;
                } else if !is_live && explicit_t != current {
                    return None;
                } else {
                    current = explicit_t;
                }
            }
            first_row = false;
            let d = integer(row, "d", 0)?;
            let n = if row.attribute("r") == Some("-1") {
                let until = match rows.peek() {
                    Some(next) => next.attribute("t")?.parse::<u64>().ok()?,
                    None => end?,
                };
                if d == 0 {
                    return None;
                }
                until.checked_sub(current)?.div_ceil(d)
            } else {
                integer(row, "r", 0)?.checked_add(1)?
            };
            current = append(current, d, n)?;
        }
    } else {
        let d = integer(plan, "duration", 0)?;
        if d == 0 {
            return None;
        }
        let n = if count > 0 {
            count as u64
        } else {
            (end? - offset).div_ceil(d)
        };
        current = append(current, d, n)?;
    }
    if out.is_empty() || (!is_live && end.is_some_and(|e| current.saturating_add(scale / 100) < e))
    {
        return None;
    }
    Some(out)
}

fn timeline(
    base: &Url,
    rep: Node<'_, '_>,
    length_ms: Option<u64>,
    is_live: bool,
    budget: &mut usize,
) -> Option<Timeline> {
    let group = rep.parent_element()?;
    let mut plans = rep
        .children()
        .chain(group.children())
        .filter(|c| c.has_tag_name("SegmentList") || c.has_tag_name("SegmentTemplate"));
    let plan = plans.next()?;
    if plans.next().is_some() {
        return None;
    }
    let base = address(base, rep)?;
    let files = || plan.children().filter(|n| n.has_tag_name("SegmentURL"));
    let count = files().count();
    let mut files = files();
    let template = plan.has_tag_name("SegmentTemplate");
    if (count == 0) != template {
        return None;
    }
    let entries = timings(plan, length_ms, count, is_live)?;
    if !template && count != entries.len() {
        return None;
    }
    let start = integer(plan, "startNumber", 1)?;
    let init = match (
        plan.attribute("initialization"),
        child(plan, "Initialization"),
    ) {
        (Some(t), None) if template => Some(resource(
            &base,
            &expand(t, rep, start, entries[0].0)?,
            None,
            budget,
        )?),
        (None, Some(node)) => Some(resource(
            &base,
            node.attribute("sourceURL").unwrap_or(""),
            node.attribute("range"),
            budget,
        )?),
        _ => None,
    };
    let mut segments = Vec::new();
    for (index, (time, duration_ms)) in entries.into_iter().enumerate() {
        let seq = start.checked_add(index as u64)?;
        let file = if template {
            let path = expand(plan.attribute("media")?, rep, seq, time)?;
            resource(&base, &path, None, budget)?
        } else {
            let node = files.next()?;
            resource(
                &base,
                node.attribute("media").unwrap_or(""),
                node.attribute("mediaRange"),
                budget,
            )?
        };
        if segments.last().is_some_and(|last: &Segment| {
            last.file.url == file.url && last.file.range == file.range
        }) {
            return None;
        }
        segments.push(Segment {
            file,
            duration_ms,
            discontinuity: false,
            sequence: Some(seq),
        });
    }
    let target_duration_sec = segments.iter().map(|s| s.duration_ms.div_ceil(1000)).max();
    Some(Timeline {
        init,
        segments,
        is_live,
        media_sequence: start,
        target_duration_sec,
    })
}

fn fps(rate: &str) -> Option<u16> {
    let (n, d) = rate.split_once('/').unwrap_or((rate, "1"));
    let (n, d) = (n.parse::<u32>().ok()? as u64, d.parse::<u32>().ok()? as u64);
    let value = (n + d / 2).checked_div(d)?;
    (1..=1000).contains(&value).then_some(value as u16)
}

fn length(t: &Timeline) -> u64 {
    t.segments.iter().map(|s| s.duration_ms).sum()
}

fn parse_mpd(base: &Url, xml: &str) -> Option<Vec<Variant>> {
    if xml.len() > 4 * 1024 * 1024 {
        return None;
    }
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: 65536,
            ..Default::default()
        },
    )
    .ok()?;
    let root = doc.root_element();
    if !root.has_tag_name("MPD")
        || !matches!(
            root.tag_name().namespace(),
            None | Some("urn:mpeg:dash:schema:mpd:2011")
        )
        || doc.descendants().filter(Node::is_element).any(unsupported)
    {
        return None;
    }
    let is_live = match root.attribute("type") {
        None | Some("static") => false,
        Some("dynamic") => true,
        _ => return None,
    };
    let mut periods = root.children().filter(|n| n.has_tag_name("Period"));
    let period = periods.next()?;
    if periods.next().is_some()
        || (!is_live
            && period
                .attribute("start")
                .is_some_and(|t| duration_ms(t) != Some(0)))
    {
        return None;
    }
    let duration = if is_live {
        None
    } else {
        match period
            .attribute("duration")
            .or_else(|| root.attribute("mediaPresentationDuration"))
        {
            Some(raw) => Some(duration_ms(raw)?),
            None => None,
        }
    };
    let base = address(&address(base, root)?, period)?;
    let mut videos = Vec::new();
    let mut audio = Vec::new();
    let mut budget = 32 * 1024 * 1024;
    let mut tracks = 0;
    for group in period
        .children()
        .filter(|n| n.has_tag_name("AdaptationSet"))
    {
        let Some(base) = address(&base, group) else {
            continue;
        };
        for rep in group
            .children()
            .filter(|n| n.has_tag_name("Representation"))
        {
            tracks += 1;
            if tracks > 128 {
                return None;
            }
            let attr = |name: &str| rep.attribute(name).or_else(|| group.attribute(name));
            let bitrate = integer(rep, "bandwidth", 0).unwrap_or_default();
            let codecs = attr("codecs").map(str::to_owned);
            match attr("mimeType") {
                Some(mime @ ("video/mp4" | "video/webm")) => {
                    let Some(height) = attr("height")
                        .and_then(|s| s.parse::<u16>().ok())
                        .filter(|n| (1..=16384).contains(n))
                    else {
                        continue;
                    };
                    let fps = attr("frameRate").and_then(fps).unwrap_or_default();
                    if let Some(video) = timeline(&base, rep, duration, is_live, &mut budget) {
                        videos.push(Variant {
                            height,
                            fps,
                            bitrate,
                            mime: mime.to_owned(),
                            codecs,
                            video,
                            audio: Vec::new(),
                        });
                    }
                }
                Some("audio/mp4" | "audio/webm") => {
                    let lang = attr("lang").unwrap_or("und");
                    if lang.is_empty()
                        || lang.len() > 35
                        || !lang.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    {
                        continue;
                    }
                    let Some(stream) = timeline(&base, rep, duration, is_live, &mut budget) else {
                        continue;
                    };
                    let tag = |key: &str| child(rep, key).or_else(|| child(group, key));
                    let role = tag("Role").and_then(|r| r.attribute("value"));
                    let mut language = lang.to_owned();
                    let mut name = tag("Label")
                        .and_then(|l| l.text())
                        .unwrap_or(lang)
                        .chars()
                        .take(100)
                        .collect::<String>();
                    if role == Some("description") {
                        language.push_str("-desc");
                        name.push_str(" (descriptive)");
                    }
                    audio.push((
                        bitrate,
                        length(&stream),
                        Rendition {
                            language,
                            name,
                            default: role == Some("main"),
                            audio: Arc::new(stream),
                        },
                    ));
                }
                _ => (),
            }
        }
    }
    audio.sort_by_key(|(rate, _, a)| std::cmp::Reverse((a.default, *rate)));
    for v in &mut videos {
        let duration = length(&v.video);
        for (_, ms, a) in &audio {
            if (is_live || duration.abs_diff(*ms) <= 1500)
                && !v.audio.iter().any(|b| b.language == a.language)
            {
                v.audio.push(a.clone());
            }
        }
    }
    videos.retain(|v| !v.audio.is_empty() || is_live);
    Some(videos)
}

pub fn parse(base: &Url, xml: &str) -> Vec<Variant> {
    parse_mpd(base, xml).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dynamic_live_dash_and_webm_tracks() {
        let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="dynamic">
        <Period>
            <AdaptationSet mimeType="video/webm" frameRate="30">
                <SegmentTemplate timescale="1000" startNumber="100"
                    initialization="https://v.googlevideo.com/videoplayback/itag/$RepresentationID$/sq/0"
                    media="https://v.googlevideo.com/videoplayback/itag/$RepresentationID$/sq/$Number$">
                    <SegmentTimeline><S t="500000" d="5000" r="1"/></SegmentTimeline>
                </SegmentTemplate>
                <Representation id="248" height="1080" codecs="vp9" bandwidth="2500000"/>
            </AdaptationSet>
            <AdaptationSet mimeType="audio/webm" lang="en">
                <SegmentTemplate timescale="1000" startNumber="100"
                    initialization="https://a.googlevideo.com/videoplayback/itag/$RepresentationID$/sq/0"
                    media="https://a.googlevideo.com/videoplayback/itag/$RepresentationID$/sq/$Number$">
                    <SegmentTimeline><S t="500000" d="5000" r="1"/></SegmentTimeline>
                </SegmentTemplate>
                <Representation id="251" codecs="opus" bandwidth="128000"/>
            </AdaptationSet>
        </Period></MPD>"#;
        let base =
            Url::parse("https://manifest.googlevideo.com/api/manifest/dash/id/live").unwrap();
        let variants = parse(&base, xml);
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].mime, "video/webm");
        assert!(variants[0].video.is_live);
        assert_eq!(variants[0].video.segments.len(), 2);
        assert_eq!(variants[0].audio[0].language, "en");
    }
}
