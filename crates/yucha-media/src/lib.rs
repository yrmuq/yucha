// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

#![forbid(unsafe_code)]

use url::form_urlencoded;

/// The manual link field can accept a bare ID. Never interpret a room filename as one.
pub fn video_input(text: &str) -> Option<String> {
    if text.len() > 4096 {
        return None;
    }
    let text = text.trim();
    if text.starts_with("//") {
        video_url(&format!("https:{text}"))
    } else {
        watch(text).or_else(|| video_url(text))
    }
}

/// Return only permanent YouTube watch URLs. Never use a resolved stream as a room identity.
pub fn video_url(text: &str) -> Option<String> {
    if text.len() > 4096 {
        return None;
    }
    let text = text.trim();
    let (scheme, rest) = text.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || rest.bytes().any(|b| b.is_ascii_control() || b == b'\\')
    {
        return None;
    }
    // Check the original authority before URL normalization can discard credentials or a port.
    let (host, rest) = rest.split_once('/')?;
    let rest = rest.strip_prefix("#/").unwrap_or(rest);
    let path = rest.split(['?', '#']).next()?.trim_end_matches('/');
    match host.to_ascii_lowercase().as_str() {
        "youtu.be" => watch(path),
        "youtube-nocookie.com" | "www.youtube-nocookie.com" => watch(path.strip_prefix("embed/")?),
        "youtube.googleapis.com" => embedded(path),
        "youtube.com"
        | "www.youtube.com"
        | "m.youtube.com"
        | "music.youtube.com"
        | "gaming.youtube.com"
        | "youtubekids.com"
        | "www.youtubekids.com" => {
            if path.contains('/') {
                return embedded(path);
            }
            if !path.is_empty()
                && !matches!(
                    path.strip_suffix(".php").unwrap_or(path),
                    "watch" | "watch_popup" | "movie" | "movie_popup"
                )
            {
                return None;
            }
            let (_, params) = rest.split_once(['?', '#'])?;
            let params = params
                .strip_prefix('!')
                .unwrap_or(params)
                .split('#')
                .next()?;
            // Older watch links use semicolons or HTML-escaped separators.
            let params = params.replace(';', "&");
            let mut ids = form_urlencoded::parse(params.as_bytes())
                .filter(|(key, value)| key == "v" && !value.is_empty())
                .map(|(_, value)| value);
            let id = ids.next()?;
            if ids.any(|other| other != id) {
                return None;
            }
            watch(&id)
        }
        _ => None,
    }
}

fn embedded(path: &str) -> Option<String> {
    let (kind, id) = path.split_once('/')?;
    if !matches!(kind, "shorts" | "live" | "embed" | "v" | "e") {
        return None;
    }
    watch(id)
}

fn watch(id: &str) -> Option<String> {
    (id.len() == 11
        && !matches!(id, "videoseries" | "live_stream")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then(|| format!("https://www.youtube.com/watch?v={id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_video_id_is_ever_shared() {
        let expected = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
        for link in [
            "https://youtu.be/aqz-KE-bpKQ?si=private",
            "https://youtube.com/watch?list=foo&v=aqz-KE-bpKQ&t=120",
            "http://m.youtube.com/shorts/aqz-KE-bpKQ#fragment",
            "https://www.youtube.com/embed/aqz-KE-bpKQ",
            "https://music.youtube.com/live/aqz-KE-bpKQ",
        ] {
            assert_eq!(video_url(link).as_deref(), Some(expected));
        }
    }

    #[test]
    fn legacy_and_embedded_links_keep_only_the_selected_video() {
        let expected = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
        for link in [
            "https://www.youtube-nocookie.com/embed/aqz-KE-bpKQ?rel=0",
            "https://youtube.googleapis.com/v/aqz-KE-bpKQ?version=3",
            "https://www.youtube.com/e/aqz-KE-bpKQ#foo",
            "https://m.youtube.com/#/watch?v=aqz-KE-bpKQ",
            "https://www.youtube.com/watch#!v=aqz-KE-bpKQ",
            "https://www.youtube.com/watch_popup.php?list=PL&amp;v=aqz-KE-bpKQ",
            "https://youtube.com/movie?feature=share;v=aqz-KE-bpKQ",
            "https://youtube.com/?v=aqz-KE-bpKQ",
            "https://www.youtubekids.com/watch?v=aqz-KE-bpKQ",
            "HTTPS://GAMING.YOUTUBE.COM/watch?v=aqz-KE-bpKQ",
        ] {
            assert_eq!(video_url(link).as_deref(), Some(expected), "{link}");
        }
    }

    #[test]
    fn only_explicit_user_input_accepts_shortcuts() {
        let expected = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
        for input in ["aqz-KE-bpKQ", "//youtu.be/aqz-KE-bpKQ"] {
            assert_eq!(video_input(input).as_deref(), Some(expected));
            assert_eq!(video_url(input), None);
        }
        assert_eq!(video_input(expected).as_deref(), Some(expected));
        assert_eq!(video_input("//example.org/embed/aqz-KE-bpKQ"), None);
    }

    #[test]
    fn rejects_credentials_ports_and_non_video_links() {
        for link in [
            "https://@youtu.be/aqz-KE-bpKQ",
            "https://somebody@youtu.be/aqz-KE-bpKQ",
            "https://youtu.be:443/aqz-KE-bpKQ",
            "https://www.youtube.com.example.org/watch?v=aqz-KE-bpKQ",
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ%0a",
            "https://www.youtube.com/playlist?list=aqz-KE-bpKQ",
            "https://media.googlevideo.com/videoplayback?id=aqz-KE-bpKQ",
            "http://127.0.0.1/s/aqz-KE-bpKQ",
            "https://www.youtube-nocookie.com.example.org/embed/aqz-KE-bpKQ",
            "https://www.youtube-nocookie.com:443/embed/aqz-KE-bpKQ",
            "https://youtube.googleapis.com@www.youtube.com/v/aqz-KE-bpKQ",
            "https://youtube.com/embed/videoseries?list=PL",
            "https://youtube.com/embed/live_stream?channel=abc",
            "https://youtube.com/watch?v=aqz-KE-bpKQ&v=abcdefghijk",
            "https://youtube.com/redirect?q=https://youtube.com/watch?v=aqz-KE-bpKQ",
            "https://youtube.com/playlist?list=PL&v=aqz-KE-bpKQ",
            "https://youtube.com/v/aqz-KE-bpKQ/extra",
            "https://www.youtube.com/watch?v=aqz-KE-\nbpKQ",
            "https://m.youtube.com/attribution_link?u=/watch?v=aqz-KE-bpKQ",
            "file:///tmp/aqz-KE-bpKQ",
        ] {
            assert_eq!(video_url(link), None);
        }
    }
}
