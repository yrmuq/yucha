// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

mod adaptive;
mod direct;

use super::{
    Caption, Error, Language, Mode, Request, Stream,
    relay::{self, Track},
};
use reqwest::{
    Client,
    header::{HeaderMap, HeaderValue},
};
use yucha_youtube::{ClientError, Error as Extract, YoutubeClient};

#[derive(PartialEq, Eq)]
enum Direct {
    Normal { fallback: bool },
    Replacement,
}

struct Video {
    track: Track,
    height: u16,
    fps: u16,
    codec: u8,
    quality: i8,
    source_preference: i8,
    muxed: bool,
    damaged: bool,
}

pub(super) struct Formats {
    pub(super) title: String,
    pub(super) valid_until: Option<std::time::Instant>,
    video_id: String,
    chapters: Vec<yucha_youtube::Chapter>,
    duration: Option<std::time::Duration>,
    video: Vec<Video>,
    audio: Vec<(Language, Vec<Track>)>,
    captions: Vec<Caption>,
    adaptive: adaptive::Sources,
}

impl Formats {
    pub(super) fn new(title: String) -> Self {
        Self {
            title: title
                .chars()
                .take(400)
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            valid_until: None,
            video_id: String::new(),
            chapters: Vec::new(),
            duration: None,
            video: Vec::new(),
            audio: Vec::new(),
            captions: Vec::new(),
            adaptive: adaptive::Sources::default(),
        }
    }

    pub(super) fn reusable(&self) -> bool {
        self.valid_until
            .is_none_or(|until| std::time::Instant::now() < until)
    }

    fn add_soundtracks(
        &mut self,
        audio: &[yucha_youtube::Audio],
        captions: &[&yucha_youtube::Caption],
        track: impl Fn(&yucha_youtube::Track) -> Option<Track>,
    ) {
        for a in audio {
            if let Some(t) = track(&a.track) {
                self.audio(&a.language, &a.name, a.track.damaged, t);
            }
        }
        for sub in captions {
            if let Some(caption) =
                Caption::new(&sub.language, &sub.name, sub.automatic, sub.url.as_str())
            {
                self.caption(caption);
            }
        }
    }

    fn video(&mut self, track: Track, video: &yucha_youtube::Video) {
        let (height, fps, codec, muxed, hdr) = (
            video.height,
            video.fps,
            video.mime.as_str(),
            video.combined,
            video.hdr,
        );
        if height == 0 {
            return;
        }
        let codec = if codec.contains("avc") {
            2
        } else if codec.contains("vp9") || codec.contains("vp09") {
            1
        } else {
            0
        };
        self.video.push(Video {
            track,
            height,
            fps,
            codec: codec + 4 * u8::from(!hdr),
            quality: if video.track.itag == 17 {
                i8::MIN
            } else {
                video.quality
            },
            source_preference: video.source_preference,
            muxed,
            damaged: video.track.damaged,
        });
    }

    // The source lists multiple encodings of each language, best first.
    fn audio(&mut self, key: &str, name: &str, damaged: bool, track: Track) {
        if let Some((lang, encodings)) = self.audio.iter_mut().find(|(lang, _)| lang.key == key) {
            lang.damaged &= damaged;
            encodings.push(track);
            return;
        }
        let label = if name.is_empty() { key } else { name };
        self.audio.push((
            Language {
                damaged,
                key: key.to_owned(),
                label: label.to_owned(),
            },
            vec![track],
        ));
    }

    fn caption(&mut self, caption: Caption) {
        if let Some(old) = self.captions.iter_mut().find(|c| c.key == caption.key) {
            if caption.preferred_to(old) {
                *old = caption;
            }
        } else {
            self.captions.push(caption);
        }
    }

    fn videos(&self) -> impl Iterator<Item = &Video> {
        self.video
            .iter()
            .filter(|v| v.muxed || !self.audio.is_empty())
    }

    fn ranked(&self, height: u16, mode: &Mode, selected: Option<usize>) -> Vec<&Video> {
        let fixed = matches!(mode, Mode::Switch | Mode::Recover(_));
        let short_audio = self
            .audio
            .get(selected.unwrap_or_default())
            .is_some_and(|(lang, _)| lang.damaged);
        let mut videos: Vec<_> = self
            .videos()
            .filter(|v| selected.is_none() || !v.muxed)
            .filter(|v| v.height <= height && (!fixed || v.height == height))
            .collect();
        // Compare only candidates that respect the requested language and quality.
        let intact = |v: &&Video| !v.damaged && (v.muxed || !short_audio);
        if videos.iter().any(intact) {
            videos.retain(intact);
        }
        // bestvideo[height<=H]+bestaudio/best[height<=H] from the stable player.
        videos.sort_by_key(|v| {
            let avoid = matches!(mode, Mode::Recover(r) if r.avoid(&v.track, false));
            (
                v.muxed,
                std::cmp::Reverse(v.height),
                avoid,
                std::cmp::Reverse((v.quality, v.fps, v.source_preference, v.codec)),
            )
        });
        videos
    }

    #[cfg(test)]
    pub(super) fn split_fixture(video: Track, audio: [Track; 2]) -> Self {
        let mut formats = Self::new("fixture".to_owned());
        formats.video.push(Video {
            track: video,
            height: 720,
            fps: 30,
            codec: 1,
            quality: 0,
            source_preference: -1,
            muxed: false,
            damaged: false,
        });
        for track in audio {
            formats.audio("en", "English", false, track);
        }
        formats
    }

    #[cfg(test)]
    fn pick(&self, height: u16) -> Result<&Video, Error> {
        self.ranked(height, &Mode::Play, None)
            .first()
            .copied()
            .ok_or(Error::Unavailable)
    }

    pub async fn open(
        &self,
        client: &Client,
        height: u16,
        audio: Option<&str>,
        mode: &Mode,
    ) -> Result<Stream, Error> {
        if self.adaptive.is_empty() {
            return self
                .open_direct(
                    client,
                    height,
                    audio,
                    mode,
                    Direct::Normal { fallback: false },
                )
                .await;
        }
        self.open_adaptive(client, height, audio, mode, true).await
    }

    fn selected(&self, audio: Option<&str>) -> Result<Option<usize>, Error> {
        audio
            .map(|key| {
                self.audio
                    .iter()
                    .position(|(lang, _)| lang.key == key)
                    .ok_or(Error::Unavailable)
            })
            .transpose()
    }

    fn qualities(&self, height: u16, key: Option<&str>) -> Vec<u16> {
        let direct = self.selected(key).is_ok();
        let mut qualities: Vec<_> = self
            .videos()
            .filter(|v| key.is_none() || direct && !v.muxed)
            .map(|v| v.height)
            .chain(self.adaptive.heights(key))
            .filter(|&h| h > 0 && (h >= 480 || h == height || !self.adaptive.is_empty()))
            .collect();
        qualities.sort_unstable_by(|a, b| b.cmp(a));
        qualities.dedup();
        qualities
    }

    pub(super) fn expanded_manifest(&self) -> bool {
        self.adaptive.expanded()
    }

    pub(super) fn has_manifest(&self) -> bool {
        !self.adaptive.is_empty()
    }

    pub(super) async fn replace_direct(
        &self,
        client: &Client,
        height: u16,
        audio: Option<&str>,
        mode: &Mode,
    ) -> Result<Stream, Error> {
        if !matches!(mode, Mode::Recover(_)) || !self.reusable() {
            return Err(Error::Unavailable);
        }
        // Leave time to refresh the player if these cached alternatives stall too.
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            self.open_direct(client, height, audio, mode, Direct::Replacement),
        )
        .await
        .unwrap_or(Err(Error::Timeout))
    }

    async fn open_direct(
        &self,
        client: &Client,
        height: u16,
        audio: Option<&str>,
        mode: &Mode,
        strategy: Direct,
    ) -> Result<Stream, Error> {
        let requested = self.selected(audio)?;
        let selected = requested.unwrap_or_default();
        let mut videos = self.ranked(height, mode, requested);
        if videos.is_empty() {
            return Err(Error::Unavailable);
        }
        let tracks = self
            .audio
            .get(selected)
            .map_or(&[][..], |(_, tracks)| tracks.as_slice());
        let mut sound: Vec<_> = tracks.iter().collect();
        if let Mode::Recover(recovery) = mode {
            if strategy == Direct::Replacement {
                sound.retain(|track| !recovery.avoid(track, true));
                videos.retain(|video| {
                    (video.muxed || !sound.is_empty()) && !recovery.avoid(&video.track, false)
                });
                if videos.is_empty() {
                    return Err(Error::Unavailable);
                }
            } else {
                sound.sort_by_key(|track| recovery.avoid(track, true));
            }
        }
        // Include the lower bitrate alternatives of the same soundtrack.
        sound.truncate(5);
        let mut failure = Error::Playback;
        for muxed in [false, true] {
            let Some(best) = videos.iter().find(|v| v.muxed == muxed).map(|v| v.height) else {
                continue;
            };
            let mut candidates: Vec<_> = videos
                .iter()
                .copied()
                .filter(|v| v.muxed == muxed && v.height == best)
                .take(3)
                .collect();
            if let Some(lower) = videos.iter().find(|v| v.muxed == muxed && v.height < best) {
                candidates.push(lower);
            }
            let tracks: Vec<_> = candidates.iter().map(|v| &v.track).collect();
            let audio = if muxed { &[][..] } else { sound.as_slice() };
            // Reserve time for a combined stream or a manifest after this group stalls.
            let fallback = matches!(strategy, Direct::Normal { fallback: true })
                || (!muxed && videos.iter().any(|v| v.muxed));
            let (relay, index) = match relay::start_candidates(
                client,
                &tracks,
                audio,
                // Retry a stalled stream only after both initial ranges are readable.
                matches!(mode, Mode::Prepare | Mode::Recover(_)),
                fallback.then_some(std::time::Duration::from_secs(8)),
            )
            .await
            {
                Err(Error::MediaDenied) => {
                    failure = Error::MediaDenied;
                    continue;
                }
                Err(Error::Playback) => continue,
                result => result?,
            };
            let video = candidates[index];
            let choices = if muxed {
                &[][..]
            } else {
                self.audio.as_slice()
            };
            let key = (choices.len() > 1).then(|| choices[selected].0.key.as_str());
            let qualities = self.qualities(video.height, key);
            return Ok(Stream {
                title: self.title.clone(),
                video_id: self.video_id.clone(),
                chapters: self.chapters.clone(),
                duration: self.duration,
                height: video.height,
                fps: video.fps,
                qualities,
                audio: choices.iter().map(|(lang, _)| lang.clone()).collect(),
                selected,
                captions: self.captions.clone(),
                valid_until: self.valid_until,
                relay,
            });
        }
        Err(failure)
    }
}

fn player_error(error: ClientError, signed_in: bool) -> Error {
    match error {
        ClientError::Network => Error::Network,
        ClientError::Timeout => Error::Timeout,
        ClientError::LoginRequired | ClientError::Parse(Extract::SignIn) => {
            if signed_in {
                Error::Verification
            } else {
                Error::LoginRequired
            }
        }
        ClientError::InvalidSession => Error::Cookies,
        ClientError::Blocked => Error::Blocked,
        ClientError::TryLater => Error::TryLater,
        ClientError::Unavailable
        | ClientError::Parse(Extract::WrongVideo | Extract::Unavailable) => Error::Unavailable,
        ClientError::Parse(Extract::InvalidData | Extract::NoDirectStreams) => Error::Player,
    }
}

pub(super) async fn native(request: &Request, client: &YoutubeClient) -> Result<Formats, Error> {
    let id = request
        .watch
        .strip_prefix("https://www.youtube.com/watch?v=")
        .ok_or(Error::InvalidUrl)?;
    if client.signed_in() != request.session.is_some() {
        return Err(Error::Cookies);
    }
    let info = client
        .playback(id)
        .await
        .map_err(|e| player_error(e, client.signed_in()))?;
    direct::adapt(info, client.user_agent())
}

fn media_headers(agent: &str) -> Result<HeaderMap, Error> {
    // The CDN needs the player user agent. Keep account headers on the API client.
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_str(agent).map_err(|_| Error::Unavailable)?,
    );
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn distinguish_anonymous_restrictions_from_rejections_after_login() {
        assert_eq!(
            player_error(ClientError::LoginRequired, false),
            Error::LoginRequired
        );
        assert_eq!(
            player_error(ClientError::LoginRequired, true),
            Error::Verification
        );
        assert_eq!(
            player_error(ClientError::InvalidSession, true),
            Error::Cookies
        );
        for (error, expected) in [
            (ClientError::Network, Error::Network),
            (ClientError::Timeout, Error::Timeout),
            (ClientError::Blocked, Error::Blocked),
            (ClientError::TryLater, Error::TryLater),
            (ClientError::Unavailable, Error::Unavailable),
            (ClientError::Parse(Extract::NoDirectStreams), Error::Player),
            (ClientError::Parse(Extract::WrongVideo), Error::Unavailable),
        ] {
            assert_eq!(player_error(error, false), expected);
        }
    }

    #[tokio::test]
    async fn anonymous_client_cannot_represent_a_verified_session() {
        let client = crate::youtube::auth::guest(None).unwrap();
        let request = Request {
            watch: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            proxy: None,
            session: Some(crate::youtube::browser::Session::Imported("fixture".into())),
        };
        assert_eq!(native(&request, &client).await.err(), Some(Error::Cookies));
    }

    fn video(height: u32, fps: u8, codec: &str) -> Value {
        json!({
            "url": "https://cdn.googlevideo.com/videoplayback", "itag": 137,
            "height": height, "fps": fps, "mimeType": format!("video/mp4; codecs={codec}")
        })
    }

    fn audio() -> Value {
        json!({
            "url": "https://cdn.googlevideo.com/videoplayback", "itag": 251,
            "bitrate": 130000, "contentLength": "500000", "mimeType": "audio/webm; codecs=opus"
        })
    }

    fn player(combined: Vec<Value>, adaptive: Vec<Value>) -> Value {
        json!({
            "playabilityStatus":{"status":"OK"},
            "videoDetails":{"videoId":"abcdefghijk", "title":"Test", "lengthSeconds":"30"},
            "streamingData":{"formats":combined, "adaptiveFormats":adaptive}
        })
    }

    fn formats(data: &Value) -> Result<Formats, Error> {
        let info = yucha_youtube::VideoInfo::from_player(data, "abcdefghijk", None)
            .map_err(|e| player_error(ClientError::Parse(e), false))?;
        direct::adapt_for_locale(info, "Test", "fr_FR.UTF-8")
    }

    #[test]
    fn audio_retries_stay_in_the_default_language() {
        let track = |id, itag, bitrate, default| {
            let mut stream = audio();
            stream["itag"] = json!(itag);
            stream["bitrate"] = json!(bitrate);
            stream["audioTrack"] = json!({"id": id, "displayName": id, "audioIsDefault": default});
            stream
        };
        let data = player(
            vec![],
            vec![
                video(720, 30, "vp9"),
                track("en.0", 251, 190000, false),
                track("ru.0", 251, 128000, true),
                track("ru.0", 250, 90000, true),
            ],
        );
        let formats = formats(&data).unwrap();
        assert_eq!(formats.audio[0].1.len(), 2);
    }

    #[test]
    fn prefer_complete_playback_over_part_of_a_high_quality_track() {
        let mut high = video(1080, 60, "avc1");
        high["approxDurationMs"] = json!("3000");
        let data = player(vec![], vec![high, video(720, 30, "vp9"), audio()]);
        let choices = formats(&data).unwrap();
        assert_eq!(choices.pick(1080).unwrap().height, 720);
        let mut short = audio();
        short["approxDurationMs"] = json!("3000");
        let data = player(
            vec![video(720, 30, "avc1")],
            vec![video(480, 30, "vp9"), short],
        );
        let choices = formats(&data).unwrap();
        assert!(choices.pick(720).unwrap().muxed);
        assert_eq!(choices.pick(480).unwrap().height, 480);
    }

    #[test]
    fn stable_selector_caps_height_and_prefers_separate_streams() {
        let data = player(
            vec![video(1080, 60, "avc1"), video(360, 30, "avc1")],
            vec![video(720, 30, "vp9"), audio()],
        );
        let formats = formats(&data).unwrap();
        assert_eq!(formats.pick(1080).unwrap().height, 720);
        assert!(formats.pick(480).unwrap().muxed);
        assert!(formats.pick(240).is_err());
        assert_eq!(formats.ranked(1080, &Mode::Switch, None)[0].height, 1080);
        assert!(formats.ranked(480, &Mode::Switch, None).is_empty());
    }

    #[test]
    fn extractor_priorities_survive_desktop_codec_selection_and_quality_caps() {
        let mut premium = video(720, 30, "vp9");
        premium["itag"] = json!(616);
        premium["qualityLabel"] = json!("720p Premium");
        let mut drc = video(720, 60, "avc1");
        drc["isDrc"] = json!(true);
        let mut damaged = premium.clone();
        damaged["itag"] = json!(235);
        damaged["fps"] = json!(60);
        damaged["approxDurationMs"] = json!("1000");
        let data = player(
            vec![],
            vec![
                video(720, 30, "avc1"),
                drc,
                premium,
                damaged,
                video(1080, 60, "avc1"),
                audio(),
            ],
        );
        let choices = formats(&data).unwrap();
        assert_eq!(choices.pick(1080).unwrap().height, 1080);
        let preferred = choices.pick(720).unwrap();
        assert_eq!(
            (preferred.height, preferred.fps, preferred.codec),
            (720, 30, 5)
        );
        assert_eq!(choices.ranked(720, &Mode::Switch, None).len(), 3);
    }

    #[test]
    fn quality_prefers_frame_rate_at_requested_height_and_rejects_protected_media() {
        let mut protected_video = video(2160, 60, "vp9");
        protected_video["drmTrackType"] = json!("uhd1");
        let mut protected_audio = audio();
        protected_audio["drmSystems"] = json!(["widevine"]);
        let mut data = player(
            vec![],
            vec![
                video(1080, 30, "avc1"),
                video(720, 30, "avc1"),
                video(1080, 60, "vp9"),
                protected_video,
                protected_audio,
            ],
        );
        assert_eq!(formats(&data).err(), Some(Error::Player));
        data["streamingData"]["adaptiveFormats"][4] = audio();
        let formats = formats(&data).unwrap();
        assert_eq!(formats.pick(1080).unwrap().fps, 60);
        assert_eq!(formats.pick(2160).unwrap().height, 1080);
        assert_eq!(formats.pick(900).unwrap().height, 720);
        assert_eq!(formats.pick(360).err(), Some(Error::Unavailable));
    }

    #[test]
    fn multiple_soundtracks_do_not_hide_the_only_compatible_quality() {
        let mut french = audio();
        french["audioTrack"] = json!({"id":"fr.0"});
        french["approxDurationMs"] = json!("3000");
        let choices = formats(&player(
            vec![video(360, 30, "avc1")],
            vec![video(720, 30, "vp9"), audio(), french],
        ))
        .unwrap();
        assert!(choices.pick(480).unwrap().muxed);
        assert!(!choices.pick(720).unwrap().muxed);
        assert!(choices.ranked(480, &Mode::Play, Some(1)).is_empty());
        assert_eq!(choices.ranked(720, &Mode::Play, Some(1))[0].height, 720);
        assert_eq!(choices.duration.unwrap().as_secs(), 30);
        assert_eq!(choices.video_id, "abcdefghijk");
    }

    #[test]
    fn track_choices_group_encodings_and_prefer_authored_captions() {
        let track = |lang, name, itag, bitrate, default| {
            let mut stream = audio();
            stream["itag"] = json!(itag);
            stream["bitrate"] = json!(bitrate);
            stream["audioTrack"] = json!({
                "id": lang, "displayName": name, "audioIsDefault": default
            });
            stream
        };
        let caption = |lang, name, automatic: bool| {
            json!({
                "baseUrl": "https://www.youtube.com/api/timedtext", "languageCode": lang,
                "name": {"simpleText": name}, "kind": if automatic {"asr"} else {""}
            })
        };
        let mut data = player(
            vec![video(360, 30, "avc1")],
            vec![
                video(360, 30, "vp9"),
                track("ru.0", "Russian", 251, 128000, false),
                track("en.0", "English", 250, 50000, true),
                track("ru.0", "Russian", 250, 45000, false),
                track("en.1", "English descriptive", 251, 120000, false),
            ],
        );
        data["captions"] = json!({"playerCaptionsTracklistRenderer":{"captionTracks":[
            caption("en", "Generated", true),
            caption("fr", "French", true),
            caption("de", "German", false),
            caption("en", "English", false)
        ]}});
        let formats = formats(&data).unwrap();
        assert_eq!(formats.audio.len(), 3);
        assert_eq!(formats.audio[0].0.label, "English");
        assert_eq!(formats.audio[1].0.key, "ru");
        assert_eq!(formats.audio[2].0.key, "en-desc");
        assert!(!formats.pick(360).unwrap().muxed);
        assert_eq!(formats.captions.len(), 2);
        assert_eq!(formats.captions[0].label, "English");
        assert!(!formats.captions[0].automatic);
        assert_eq!(formats.captions[1].key, "fr");
        assert!(formats.captions[1].automatic);
    }
}
