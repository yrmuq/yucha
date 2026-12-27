// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

#![forbid(unsafe_code)]

use url::Url;

/// Return only permanent YouTube watch URLs. Never use a resolved stream as a room identity.
pub fn video_url(text: &str) -> Option<String> {
    if text.len() > 4096 {
        return None;
    }
    let text = text.trim();
    let (scheme, rest) = text.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    // Check the original authority before URL normalization can discard credentials or a port.
    let (host, rest) = rest.split_once('/')?;
    let path = rest.split(['?', '#']).next()?.trim_matches('/');
    let id = match host.to_ascii_lowercase().as_str() {
        "youtu.be" => path.to_owned(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            if path == "watch" {
                Url::parse(text)
                    .ok()?
                    .query_pairs()
                    .find(|(key, value)| key == "v" && !value.is_empty())?
                    .1
                    .into_owned()
            } else {
                let (kind, id) = path.split_once('/')?;
                if !matches!(kind, "shorts" | "embed" | "live") {
                    return None;
                }
                id.to_owned()
            }
        }
        _ => return None,
    };
    (id.len() == 11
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
            "file:///tmp/aqz-KE-bpKQ",
        ] {
            assert_eq!(video_url(link), None);
        }
    }
}
