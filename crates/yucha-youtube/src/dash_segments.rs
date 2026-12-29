// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Static single-period DASH playlists for the in-process VOD relay.

use crate::segments::{Rendition, Resource, Segment, Timeline, Variant, media_url};
use roxmltree::{Document, Node, ParsingOptions};
use std::sync::Arc;
use url::Url;

const MAX_SEGMENTS: usize = 16_384;
const MAX_URL_BYTES: usize = 32_768;

fn unsupported(node: Node<'_, '_>) -> bool {
    matches!(
        node.tag_name().name(),
        "ContentProtection"
            | "ProtectionHeader"
            | "Encryption"
            | "pssh"
            | "Laurl"
            | "SegmentBase"
            | "RepresentationIndex"
            | "SubRepresentation"
            | "BitstreamSwitching"
            | "EssentialProperty"
            | "Location"
            | "PatchLocation"
    ) || node.attributes().any(|a| {
        matches!(
            a.name(),
            "default_KID"
                | "encrypted"
                | "href"
                | "index"
                | "indexRange"
                | "availabilityTimeOffset"
                | "availabilityTimeComplete"
        ) || a
            .namespace()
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

// Expand only DASH path placeholders. Preserve query parameters exactly.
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

fn timings(plan: Node<'_, '_>, length_ms: Option<u64>, count: usize) -> Option<Vec<(u64, u64)>> {
    let scale = integer(plan, "timescale", 1)?;
    if scale == 0 || scale > u64::from(u32::MAX) {
        return None;
    }
    let offset = integer(plan, "presentationTimeOffset", 0)?;
    let mut current = offset;
    let end = match length_ms {
        Some(ms) => Some(offset.checked_add(ms.checked_mul(scale)?.div_ceil(1000))?),
        None => None,
    };
    let stamp = |n: u64| Some(n.checked_sub(offset)?.checked_mul(1000)?.div_ceil(scale));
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
        while let Some(row) = rows.next() {
            if !row.has_tag_name("S") || integer(row, "t", current)? != current {
                return None;
            }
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
    if out.is_empty() || end.is_some_and(|e| current.saturating_add(scale / 100) < e) {
        return None;
    }
    Some(out)
}

fn timeline(
    base: &Url,
    rep: Node<'_, '_>,
    length_ms: Option<u64>,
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
    let entries = timings(plan, length_ms, count)?;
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
        _ => return None,
    };
    let mut segments = Vec::new();
    for (index, (time, duration_ms)) in entries.into_iter().enumerate() {
        let file = if template {
            let path = expand(
                plan.attribute("media")?,
                rep,
                start.checked_add(index as u64)?,
                time,
            )?;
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
        });
    }
    Some(Timeline { init, segments })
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

fn parse_static(base: &Url, xml: &str) -> Option<Vec<Variant>> {
    if xml.len() > 2 * 1024 * 1024 {
        return None;
    }
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: 32768,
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
        || !matches!(root.attribute("type"), None | Some("static"))
        || doc.descendants().filter(Node::is_element).any(unsupported)
    {
        return None;
    }
    let mut periods = root.children().filter(|n| n.has_tag_name("Period"));
    let period = periods.next()?;
    if periods.next().is_some()
        || period
            .attribute("start")
            .is_some_and(|t| duration_ms(t) != Some(0))
    {
        return None;
    }
    let duration = match period
        .attribute("duration")
        .or_else(|| root.attribute("mediaPresentationDuration"))
    {
        Some(raw) => Some(duration_ms(raw)?),
        None => None,
    };
    let base = address(&address(base, root)?, period)?;
    let mut videos = Vec::new();
    let mut audio = Vec::new();
    let mut budget = 24 * 1024 * 1024;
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
            match attr("mimeType") {
                Some("video/mp4") => {
                    let Some(height) = attr("height")
                        .and_then(|s| s.parse::<u16>().ok())
                        .filter(|n| (1..=16384).contains(n))
                    else {
                        continue;
                    };
                    let fps = attr("frameRate").and_then(fps).unwrap_or_default();
                    if let Some(video) = timeline(&base, rep, duration, &mut budget) {
                        videos.push(Variant {
                            height,
                            fps,
                            bitrate,
                            video,
                            audio: Vec::new(),
                        });
                    }
                }
                Some("audio/mp4") => {
                    let lang = attr("lang").unwrap_or("und");
                    if lang.is_empty()
                        || lang.len() > 35
                        || !lang.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    {
                        continue;
                    }
                    let Some(stream) = timeline(&base, rep, duration, &mut budget) else {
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
            if duration.abs_diff(*ms) <= 1000 && !v.audio.iter().any(|b| b.language == a.language) {
                v.audio.push(a.clone());
            }
        }
    }
    videos.retain(|v| !v.audio.is_empty());
    Some(videos)
}

pub fn parse(base: &Url, xml: &str) -> Vec<Variant> {
    parse_static(base, xml).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    const MPD: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT5.5S">
    <Period>
        <AdaptationSet mimeType="video/mp4" frameRate="30000/1001">
            <Representation id="137" height="1080" bandwidth="2000000">
                <BaseURL>https://v.googlevideo.com/videoplayback?id=sample</BaseURL>
                <SegmentList timescale="1000" duration="3000">
                    <Initialization range="0-99"/>
                    <SegmentURL mediaRange="100-2000"/>
                    <SegmentURL mediaRange="2001-5000"/>
                </SegmentList>
            </Representation>
        </AdaptationSet>
        <AdaptationSet mimeType="audio/mp4" lang="ru">
            <Label>Русский</Label><Role schemeIdUri="urn:mpeg:dash:role:2011" value="main"/>
            <SegmentTemplate timescale="1000" startNumber="3"
                initialization="https://a.googlevideo.com/videoplayback/itag/$RepresentationID$/sq/0"
                media="https://a.googlevideo.com/videoplayback/itag/$RepresentationID$/sq/$Number%03d$/t/$Time$">
                <SegmentTimeline><S t="0" d="2000" r="-1"/></SegmentTimeline>
            </SegmentTemplate>
            <Representation id="140" bandwidth="128000"/>
        </AdaptationSet>
    </Period>
    </MPD>"#;
    fn read(xml: &str) -> Vec<Variant> {
        parse(
            &Url::parse("https://manifest.googlevideo.com/api/manifest/dash/id/sample").unwrap(),
            xml,
        )
    }
    #[test]
    fn pairs_file_ranges_and_timed_audio_templates() {
        let mut variants = read(MPD);
        assert_eq!(variants.len(), 1);
        let v = variants.remove(0);
        assert_eq!((v.height, v.fps), (1080, 30));
        assert_eq!(v.video.init.unwrap().range, Some((0, 99)));
        assert_eq!(v.video.segments[0].file.url.query(), Some("id=sample"));
        assert_eq!(v.video.segments[1].file.range, Some((2001, 5000)));
        assert_eq!(v.video.segments[1].duration_ms, 2500);
        let a = &v.audio[0];
        assert!(a.default);
        assert_eq!(a.language, "ru");
        assert_eq!(a.audio.segments.len(), 3);
        assert_eq!(a.audio.segments[2].duration_ms, 1500);
        assert_eq!(
            a.audio.segments[2].file.url.path(),
            "/videoplayback/itag/140/sq/005/t/4000"
        );
    }
    #[test]
    fn resolves_relative_segment_lists_and_finite_timeline_repeats() {
        let xml = MPD
            .replace("videoplayback?id=sample", "videoplayback/itag/137/")
            .replace("range=\"0-99\"", "sourceURL=\"sq/0\"")
            .replace("mediaRange=\"100-2000\"", "media=\"sq/1\"")
            .replace("mediaRange=\"2001-5000\"", "media=\"sq/2\"")
            .replace(
                "d=\"2000\" r=\"-1\"",
                "d=\"2000\" r=\"1\"/><S t=\"4000\" d=\"1500\"",
            );
        let v = read(&xml).remove(0);
        assert_eq!(
            v.video.init.unwrap().url.path(),
            "/videoplayback/itag/137/sq/0"
        );
        assert_eq!(
            v.video.segments[1].file.url.path(),
            "/videoplayback/itag/137/sq/2"
        );
        assert_eq!(v.audio[0].audio.segments[2].duration_ms, 1500);
    }

    #[test]
    fn rejects_incomplete_encrypted_live_and_unbounded_lists() {
        for xml in [
            MPD.replace("static", "dynamic"),
            MPD.replace("<Period>", "<Period/><Period>"),
            MPD.replace("<Period>", "<Period><ContentProtection/>"),
            MPD.replace("audio/mp4", "audio/webm"),
            MPD.replace("audio/mp4\"", "audio/mp4\" codecs=\"enca\""),
            MPD.replace("2001-5000", "9999-1"),
            MPD.replace("a.googlevideo.com", "other.invalid"),
            MPD.replace("r=\"-1\"", "r=\"18446744073709551615\""),
            MPD.replace("d=\"2000\"", "d=\"0\""),
            MPD.replace("$RepresentationID$", "$Unknown$"),
            MPD.replace("startNumber=\"3\"", "startNumber=\"18446744073709551615\""),
            MPD.replace("timescale=\"1000\"", "timescale=\"0\""),
            MPD.replace("duration=\"3000\"", "duration=\"1000\""),
        ] {
            assert!(read(&xml).is_empty());
        }
    }
}
