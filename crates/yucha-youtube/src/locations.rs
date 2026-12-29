// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read the direct URL and form-encoded representations of a YouTube format.
use crate::{segments, tracks};
use serde_json::Value;
use url::{Url, form_urlencoded};

pub(super) fn media(item: &Value) -> Option<Url> {
    let url = match (
        item.get("url"),
        item.get("signatureCipher"),
        item.get("cipher"),
    ) {
        (Some(raw), None, None) => tracks::https(raw.as_str()?)?,
        (None, Some(fields), None) | (None, None, Some(fields)) => {
            let raw = fields.as_str()?;
            if raw.len() > 98304 {
                return None;
            }
            let (mut location, mut parameter, mut supplied) = (None, None, None);
            for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
                let slot = match key.as_ref() {
                    "url" => &mut location,
                    "sp" => &mut parameter,
                    "signature" | "sig" => &mut supplied,
                    "s" => return None,
                    _ => continue,
                };
                if slot.replace(value).is_some() {
                    return None;
                }
            }
            let mut url = tracks::https(&location?)?;
            // Only transfer an already supplied signature. Never replace a signed parameter.
            if let Some(signature) = supplied {
                let key = parameter.as_deref().unwrap_or("signature");
                if !matches!(key, "signature" | "sig" | "lsig")
                    || signature.is_empty()
                    || signature.len() > 2048
                    || !signature
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.=".contains(&b))
                    || url.query_pairs().any(|(k, _)| k == key)
                {
                    return None;
                }
                url.query_pairs_mut().append_pair(key, &signature);
            } else if parameter.is_some() {
                return None;
            }
            url
        }
        _ => return None,
    };
    if !segments::is_media_url(&url) {
        return None;
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn read_form_envelopes_once_and_keep_supplied_location_bytes() {
        let path = "https://cdn.googlevideo.com/videoplayback?name=a%2Bb&expire=123";
        let form = form_urlencoded::Serializer::new(String::new())
            .append_pair("url", path)
            .finish();
        for field in ["cipher", "signatureCipher"] {
            assert_eq!(media(&json!({field:form})).unwrap().as_str(), path);
            assert_eq!(
                media(&json!({field:format!("{form}&sp=sig&sig=ready")}))
                    .unwrap()
                    .as_str(),
                format!("{path}&sig=ready")
            );
            for extra in [
                "&s=unresolved",
                "&sp=expire&signature=0",
                "&url=other",
                "&sp=signature",
                "&sig=1&sig=2",
            ] {
                assert!(media(&json!({field:format!("{form}{extra}")})).is_none());
            }
        }
        assert!(
            media(&json!({"cipher":"url=https%3A%2F%2Fother.invalid%2Fvideoplayback"})).is_none()
        );
        assert!(media(&json!({"cipher":form,"url":path})).is_none());
    }
}
