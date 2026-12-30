// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Parse direct URLs and `signatureCipher` / `cipher` envelopes, collect `s` and `n`
//! challenges, and rewrite media/manifest URLs without disturbing signed query parameters.

use crate::{challenge::SolvedChallenges, segments, tracks};
use serde_json::Value;
use url::{Url, form_urlencoded};

#[derive(Clone, Debug)]
pub(crate) struct RawLocation {
    pub(crate) url: Url,
    pub(crate) sig_param: String,
    pub(crate) encrypted_sig: Option<String>,
    pub(crate) n_param: Option<String>,
}

/// Extract a media location from `url`, `signatureCipher`, or `cipher`.
/// Supports BOTH ready URLs and encrypted `s` signatures that require JS solving.
pub(crate) fn extract(item: &Value) -> Option<RawLocation> {
    let (url, sig_param, encrypted_sig) = match (
        item.get("url"),
        item.get("signatureCipher"),
        item.get("cipher"),
    ) {
        (Some(raw), None, None) => (tracks::https(raw.as_str()?)?, "signature".to_owned(), None),
        (None, Some(fields), None) | (None, None, Some(fields)) => {
            let raw = fields.as_str()?;
            if raw.len() > 98304 {
                return None;
            }
            let (mut location, mut parameter, mut supplied, mut encrypted) =
                (None, None, None, None);
            for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
                let slot = match key.as_ref() {
                    "url" => &mut location,
                    "sp" => &mut parameter,
                    "signature" | "sig" => &mut supplied,
                    "s" => &mut encrypted,
                    _ => continue,
                };
                if slot.replace(value).is_some() {
                    return None;
                }
            }
            let mut url = tracks::https(&location?)?;
            let key = parameter.as_deref().unwrap_or("signature").to_owned();
            if key.is_empty()
                || key.len() > 32
                || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return None;
            }
            if let Some(signature) = supplied {
                if encrypted.is_some() || !valid_sig_value(&signature) {
                    return None;
                }
                if url.query_pairs().any(|(k, _)| k == key) {
                    return None;
                }
                append_raw_query_param(&mut url, &key, &signature);
                (url, key, None)
            } else if let Some(enc) = encrypted {
                if enc.is_empty() || enc.len() > 4096 {
                    return None;
                }
                (url, key, Some(enc.into_owned()))
            } else if parameter.is_some() {
                return None;
            } else {
                (url, key, None)
            }
        }
        _ => return None,
    };
    if !segments::is_media_url(&url) {
        return None;
    }
    let n_param = extract_n(&url);
    Some(RawLocation {
        url,
        sig_param,
        encrypted_sig,
        n_param,
    })
}

/// Read only directly playable URLs (no unsolved `s` parameter).
pub(crate) fn media(item: &Value) -> Option<Url> {
    let loc = extract(item)?;
    loc.encrypted_sig.is_none().then_some(loc.url)
}

fn valid_sig_value(sig: &str) -> bool {
    !sig.is_empty() && sig.len() <= 4096 && sig.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

/// Percent-encode a query value using RFC 3986 unreserved characters (`%20` for space, `%3D` for `=`).
fn encode_query_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// Append a single `key=value` pair to the raw query string without touching
/// the percent-encoding of any existing signed parameters.
fn append_raw_query_param(url: &mut Url, key: &str, value: &str) {
    let encoded_key = encode_query_component(key);
    let encoded_val = encode_query_component(value);
    let next = match url.query() {
        Some(existing) if !existing.is_empty() => format!("{existing}&{encoded_key}={encoded_val}"),
        _ => format!("{encoded_key}={encoded_val}"),
    };
    url.set_query(Some(&next));
}

/// Extract the `n` challenge parameter from either query string (`?n=...`) or path (`/n/<val>/`).
pub(crate) fn extract_n(url: &Url) -> Option<String> {
    if let Some((_, val)) = url.query_pairs().find(|(k, v)| k == "n" && !v.is_empty()) {
        return Some(val.into_owned());
    }
    let mut parts = url.path().split('/').peekable();
    while let Some(part) = parts.next() {
        if part == "n"
            && let Some(&val) = parts.peek()
            && !val.is_empty()
        {
            return Some(val.to_owned());
        }
    }
    None
}

/// Rewrite ONLY the `n` parameter in either the query string or path segments of a googlevideo URL,
/// preserving every other query parameter byte-for-byte so `sparams` signatures stay valid.
pub(crate) fn replace_n(url: &mut Url, old_n: &str, new_n: &str) {
    if old_n == new_n || new_n.is_empty() {
        return;
    }
    if let Some(raw_query) = url.query() {
        let mut updated = false;
        let mut out = Vec::new();
        for part in raw_query.split('&') {
            if let Some((raw_k, raw_v)) = part.split_once('=')
                && raw_k == "n"
            {
                let decoded_v: String = form_urlencoded::parse(part.as_bytes())
                    .next()
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_else(|| raw_v.to_owned());
                if decoded_v == old_n {
                    out.push(format!("n={}", encode_query_component(new_n)));
                    updated = true;
                    continue;
                }
            }
            out.push(part.to_owned());
        }
        if updated {
            url.set_query(Some(&out.join("&")));
            return;
        }
    }
    let segments_vec: Vec<String> = url.path().split('/').map(str::to_owned).collect();
    let mut updated = false;
    let mut out = Vec::with_capacity(segments_vec.len());
    let mut i = 0;
    while i < segments_vec.len() {
        if segments_vec[i] == "n" && i + 1 < segments_vec.len() && segments_vec[i + 1] == old_n {
            out.push(segments_vec[i].clone());
            out.push(new_n.to_owned());
            updated = true;
            i += 2;
        } else {
            out.push(segments_vec[i].clone());
            i += 1;
        }
    }
    if updated {
        url.set_path(&out.join("/"));
    }
}

/// Append a GVS `pot` (PO Token) parameter to a googlevideo URL when provided.
pub(crate) fn attach_po_token(url: &mut Url, po_token: &str) {
    if po_token.is_empty() {
        return;
    }
    if url.query_pairs().any(|(k, _)| k == "pot") {
        return;
    }
    if url.path().contains("/pot/") {
        return;
    }
    append_raw_query_param(url, "pot", po_token);
}

/// Collect unsolved `signatureCipher` (`s`) and `n` challenges from a `player` JSON response.
/// Skips entries already marked solved so `n` can never be transformed twice.
pub(crate) fn collect_challenges(
    player: &Value,
    n_out: &mut Vec<String>,
    sig_out: &mut Vec<String>,
) {
    let data = &player["streamingData"];
    for field in ["formats", "adaptiveFormats"] {
        let Some(items) = data[field].as_array() else {
            continue;
        };
        for item in items.iter().take(512) {
            if item.get("_yucha_solved").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(loc) = extract(item) else {
                continue;
            };
            if let Some(s) = loc.encrypted_sig
                && !sig_out.contains(&s)
            {
                sig_out.push(s);
            }
            if let Some(n) = loc.n_param
                && !n_out.contains(&n)
            {
                n_out.push(n);
            }
        }
    }
    if data.get("_yucha_manifests_solved").and_then(Value::as_bool) != Some(true) {
        for key in ["hlsManifestUrl", "dashManifestUrl"] {
            if let Some(raw) = data[key].as_str()
                && let Ok(url) = Url::parse(raw)
                && let Some(n) = extract_n(&url)
                && !n_out.contains(&n)
            {
                n_out.push(n);
            }
        }
    }
}

/// Apply solved `sig` and `n` challenges (and optional GVS `po_token`) into a `player` JSON object
/// and mark each rewritten entry solved so it can never be double-solved.
pub(crate) fn apply_solved(
    player: &mut Value,
    solved: &SolvedChallenges,
    gvs_po_token: Option<&str>,
) {
    let Some(data) = player
        .get_mut("streamingData")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    for field in ["formats", "adaptiveFormats"] {
        let Some(items) = data.get_mut(field).and_then(Value::as_array_mut) else {
            continue;
        };
        for item in items.iter_mut().take(512) {
            if item.get("_yucha_solved").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(mut loc) = extract(item) else {
                continue;
            };
            let mut changed = false;
            if let Some(enc) = &loc.encrypted_sig {
                let Some(decrypted) = solved.sig.get(enc) else {
                    continue;
                };
                if !valid_sig_value(decrypted)
                    || loc.url.query_pairs().any(|(k, _)| k == loc.sig_param)
                {
                    continue;
                }
                append_raw_query_param(&mut loc.url, &loc.sig_param, decrypted);
                changed = true;
            }
            let mut n_ok = true;
            if let Some(old_n) = &loc.n_param {
                if let Some(new_n) = solved.n.get(old_n) {
                    replace_n(&mut loc.url, old_n, new_n);
                    changed = true;
                } else {
                    n_ok = false;
                }
            }
            if let Some(pot) = gvs_po_token {
                attach_po_token(&mut loc.url, pot);
                changed = true;
            }
            if let Some(obj) = item.as_object_mut() {
                if changed {
                    obj.remove("signatureCipher");
                    obj.remove("cipher");
                    obj.insert("url".into(), Value::String(loc.url.into()));
                }
                if n_ok {
                    obj.insert("_yucha_solved".into(), Value::Bool(true));
                }
            }
        }
    }
    if data.get("_yucha_manifests_solved").and_then(Value::as_bool) != Some(true) {
        let mut manifests_ok = true;
        for key in ["hlsManifestUrl", "dashManifestUrl"] {
            if let Some(raw) = data.get(key).and_then(Value::as_str).map(str::to_owned)
                && let Ok(mut url) = Url::parse(&raw)
            {
                let mut changed = false;
                if let Some(old_n) = extract_n(&url) {
                    if let Some(new_n) = solved.n.get(&old_n) {
                        replace_n(&mut url, &old_n, new_n);
                        changed = true;
                    } else {
                        manifests_ok = false;
                    }
                }
                if let Some(pot) = gvs_po_token {
                    attach_po_token(&mut url, pot);
                    changed = true;
                }
                if changed {
                    data.insert(key.into(), Value::String(url.into()));
                }
            }
        }
        if manifests_ok {
            data.insert("_yucha_manifests_solved".into(), Value::Bool(true));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn collects_and_applies_signature_cipher_and_n_parameter_once_preserving_query() {
        let base = "https://cdn.googlevideo.com/videoplayback?itag=140&mime=video%2Fmp4&xpc=A%3D%3D&keep=%20raw&n=origN&expire=9999999999";
        let cipher = form_urlencoded::Serializer::new(String::new())
            .append_pair("s", "encSig123")
            .append_pair("sp", "sig")
            .append_pair("url", base)
            .finish();
        let mut player = json!({
            "streamingData": {
                "adaptiveFormats": [
                    {"itag": 140, "signatureCipher": cipher},
                    {"itag": 137, "url": "https://cdn.googlevideo.com/videoplayback/n/pathN/itag/137"}
                ],
                "hlsManifestUrl": "https://manifest.googlevideo.com/api/manifest/hls_variant/n/pathN/index.m3u8"
            }
        });

        let mut ns = Vec::new();
        let mut sigs = Vec::new();
        collect_challenges(&player, &mut ns, &mut sigs);
        assert_eq!(ns, vec!["origN", "pathN"]);
        assert_eq!(sigs, vec!["encSig123"]);

        let mut solved = SolvedChallenges::default();
        solved.n.insert("origN".into(), "solvedN".into());
        solved.n.insert("pathN".into(), "solvedPathN".into());
        solved.sig.insert("encSig123".into(), "dec=Sig XYZ'".into());

        apply_solved(&mut player, &solved, Some("pot123"));
        let u0 = player["streamingData"]["adaptiveFormats"][0]["url"]
            .as_str()
            .unwrap();
        assert!(u0.contains("n=solvedN"));
        assert!(u0.contains("sig=dec%3DSig%20XYZ%27"));
        assert!(u0.contains("pot=pot123"));
        // Unrelated query parameters remain byte-for-byte untouched.
        assert!(u0.contains("mime=video%2Fmp4&xpc=A%3D%3D&keep=%20raw&n=solvedN"));
        assert!(
            player["streamingData"]["adaptiveFormats"][0]
                .get("signatureCipher")
                .is_none()
        );
        let u1 = player["streamingData"]["adaptiveFormats"][1]["url"]
            .as_str()
            .unwrap();
        assert!(u1.contains("/n/solvedPathN/"));
        let hls = player["streamingData"]["hlsManifestUrl"].as_str().unwrap();
        assert!(hls.contains("/n/solvedPathN/"));

        // Second collect_challenges MUST NOT collect already-solved URLs again!
        let mut ns2 = Vec::new();
        let mut sigs2 = Vec::new();
        collect_challenges(&player, &mut ns2, &mut sigs2);
        assert!(ns2.is_empty());
        assert!(sigs2.is_empty());
    }
}
