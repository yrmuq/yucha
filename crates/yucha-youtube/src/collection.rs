// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read the visible video entries in one YouTube playlist, channel tab or search page.
//! Adapted from the public renderer traversal in yt-dlp 2026.12.12, youtube/_tab.py.
//! Callers fetch each additional page explicitly. Never append its cursor to a watch URL.

use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    /// A removed playlist item can lack an ID. Preserve its place in the sequence.
    pub url: Option<String>,
    pub title: String,
    pub playable: bool,
}

#[derive(Default)]
pub struct Page {
    /// In display order, including repeated videos.
    pub entries: Vec<Entry>,
    pub continuation: Option<String>,
    /// A size or nesting limit was exceeded. Do not silently skip ahead to another page.
    pub truncated: bool,
}

struct Reader {
    page: Page,
    remaining: usize,
    cursor_depth: usize,
}

/// Read ytInitialData or an append/reload continuation response without following links.
pub fn parse(data: &Value) -> Page {
    let mut reader = Reader {
        page: Page::default(),
        remaining: 8192,
        cursor_depth: usize::MAX,
    };
    if let Some(contents) = data
        .get("contents")
        .or_else(|| data.get("continuationContents"))
    {
        reader.read(contents, 0);
    } else {
        for key in [
            "onResponseReceivedActions",
            "onResponseReceivedEndpoints",
            "onResponseReceivedCommands",
        ] {
            if let Some(actions) = data.get(key) {
                reader.read(actions, 0);
                if reader.page.truncated
                    || !reader.page.entries.is_empty()
                    || reader.page.continuation.is_some()
                {
                    break;
                }
            }
        }
    }
    if reader.page.truncated {
        reader.page.continuation = None;
    }
    reader.page
}

impl Reader {
    fn cursor(&mut self, token: &Value, depth: usize) {
        if let Some(token) = token.as_str()
            && depth < self.cursor_depth
            && !token.is_empty()
        {
            if token.len() > 16384 {
                self.page.truncated = true;
                return;
            }
            // A shelf can have its own cursor. Prefer the outer feed.
            self.cursor_depth = depth;
            self.page.continuation = Some(token.to_owned());
        }
    }

    fn video(&mut self, item: &Value, id: &Value, title: &Value, playlist: bool) {
        let url = id
            .as_str()
            .filter(|s| s.len() == 11)
            .and_then(|s| yucha_media::video_url(&format!("https://youtu.be/{s}")));
        let placeholder =
            playlist && id.is_null() && (item["isPlayable"] == false || !title.is_null());
        if url.is_none() && !placeholder {
            return;
        }
        let playable = url.is_some() && item["isPlayable"] != false;
        self.page.entries.push(Entry {
            url,
            title: text(title),
            playable,
        });
    }

    fn read(&mut self, node: &Value, depth: usize) {
        if self.remaining == 0 || depth > 24 {
            self.page.truncated = true;
            return;
        }
        self.remaining -= 1;
        if let Some(items) = node.as_array() {
            for item in items {
                self.read(item, depth + 1);
                if self.page.truncated {
                    break;
                }
            }
            return;
        }
        let Some(fields) = node.as_object() else {
            return;
        };
        if fields.len() > 64 {
            self.page.truncated = true;
            return;
        }
        for (key, value) in fields {
            let child = match key.as_str() {
                "playlistVideoRenderer"
                | "playlistPanelVideoRenderer"
                | "videoRenderer"
                | "gridVideoRenderer"
                | "reelItemRenderer"
                | "compactVideoRenderer" => {
                    let title = value.get("title").unwrap_or(&value["headline"]);
                    self.video(value, &value["videoId"], title, key.starts_with("playlist"));
                    return;
                }
                "lockupViewModel" if value["contentType"] == "LOCKUP_CONTENT_TYPE_VIDEO" => {
                    self.video(
                        value,
                        &value["contentId"],
                        &value["metadata"]["lockupMetadataViewModel"]["title"],
                        false,
                    );
                    return;
                }
                "shortsLockupViewModel" => {
                    self.video(
                        value,
                        &value["onTap"]["innertubeCommand"]["reelWatchEndpoint"]["videoId"],
                        &value["overlayMetadata"]["primaryText"],
                        false,
                    );
                    return;
                }
                "continuationItemRenderer" => {
                    self.cursor(
                        &value["continuationEndpoint"]["continuationCommand"]["token"],
                        depth,
                    );
                    let button = &value["button"]["buttonRenderer"]["command"];
                    self.cursor(&button["continuationCommand"]["token"], depth);
                    return;
                }
                "twoColumnBrowseResultsRenderer"
                | "singleColumnBrowseResultsRenderer"
                | "tabbedSearchResultsRenderer" => {
                    let Some(tabs) = value["tabs"].as_array() else {
                        return;
                    };
                    if tabs.len() > 64 {
                        self.page.truncated = true;
                        return;
                    }
                    let mut tabs = tabs.iter().filter_map(|tab| {
                        tab.get("tabRenderer")
                            .or_else(|| tab.get("expandableTabRenderer"))
                    });
                    let Some(tab) = tabs
                        .clone()
                        .find(|t| t["selected"] == true)
                        .or_else(|| tabs.find(|t| t.get("content").is_some()))
                    else {
                        return;
                    };
                    &tab["content"]
                }
                "twoColumnWatchNextResults" => &value["playlist"]["playlist"]["contents"],
                "twoColumnSearchResultsRenderer" => &value["primaryContents"],
                "appendContinuationItemsAction" | "reloadContinuationItemsCommand" => {
                    &value["continuationItems"]
                }
                "playlistPanelVideoWrapperRenderer" => &value["primaryRenderer"],
                "richItemRenderer" | "richSectionRenderer" | "shelfRenderer" => &value["content"],
                "gridRenderer"
                | "gridContinuation"
                | "reelShelfRenderer"
                | "horizontalListRenderer"
                | "expandedShelfContentsRenderer" => &value["items"],
                "playlistVideoListRenderer"
                | "playlistVideoListContinuation"
                | "playlistPanelRenderer"
                | "sectionListRenderer"
                | "sectionListContinuation"
                | "itemSectionRenderer"
                | "itemSectionContinuation"
                | "richGridRenderer"
                | "richGridContinuation"
                | "richShelfRenderer" => &value["contents"],
                _ => continue,
            };
            self.cursor(
                &value["continuations"][0]["nextContinuationData"]["continuation"],
                depth,
            );
            self.read(child, depth + 1);
            return;
        }
    }
}

fn text(field: &Value) -> String {
    if let Some(s) = field
        .as_str()
        .or_else(|| field["simpleText"].as_str())
        .or_else(|| field["content"].as_str())
    {
        return s.chars().take(400).collect();
    }
    field["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .take(128)
        .filter_map(|run| run["text"].as_str())
        .flat_map(str::chars)
        .take(400)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "aqz-KE-bpKQ";
    const WATCH: &str = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";

    #[test]
    fn playlists_preserve_slots_and_repeats() {
        let row = json!({"playlistVideoRenderer": {"videoId": ID, "title":{"runs":[{"text":"part "},{"text":"1"}]}}});
        let page = parse(
            &json!({"contents":{"playlistVideoListRenderer":{"contents":[
                row,
                {"playlistVideoRenderer":{"isPlayable":false,"title":{"simpleText":"Removed"}}},
                {"playlistPanelVideoRenderer":{"isPlayable":false, "videoId":ID}},
                row,
                {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"next"}}}}
            ]}}}),
        );
        assert_eq!(page.entries.len(), 4);
        assert_eq!(page.entries[0], page.entries[3]);
        assert_eq!(page.entries[0].title, "part 1");
        assert_eq!(page.entries[0].url.as_deref(), Some(WATCH));
        assert!(page.entries[0].playable);
        assert_eq!(page.entries[1].url, None);
        assert!(!page.entries[1].playable);
        assert_eq!(page.entries[2].url.as_deref(), Some(WATCH));
        assert!(!page.entries[2].playable);
        assert_eq!(page.continuation.as_deref(), Some("next"));
        assert!(!page.truncated);
    }

    #[test]
    fn channel_reads_only_selected_tab_and_video_lockups() {
        let grid = json!({"richGridRenderer":{"contents":[
            {"richItemRenderer":{"content":{"lockupViewModel":{
                "contentId":ID,"contentType":"LOCKUP_CONTENT_TYPE_VIDEO",
                "metadata":{"lockupMetadataViewModel":{"title":{"content":"Selected"}}}
            }}}},
            {"lockupViewModel":{"contentId":ID,"contentType":"LOCKUP_CONTENT_TYPE_PLAYLIST"}},
            {"shortsLockupViewModel":{"onTap":{"innertubeCommand":{"reelWatchEndpoint":{"videoId":ID}}},
                "overlayMetadata":{"primaryText":{"content":"Short"}}}}
        ]}});
        let page = parse(
            &json!({"contents":{"twoColumnBrowseResultsRenderer":{"tabs":[
                {"tabRenderer":{"content":{"videoRenderer":{"videoId":ID}}}},
                {"tabRenderer":{"selected":true,"content":grid}}
            ]}}}),
        );
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[0].title, "Selected");
        assert_eq!(page.entries[1].title, "Short");
    }

    #[test]
    fn search_ignores_secondary_results_and_handles_both_continuation_shapes() {
        let row = json!({"itemSectionRenderer":{"contents":[
            {"videoRenderer":{"videoId":ID}},
            {"videoRenderer":{"videoId":"aqz-KE-bpKQ?unexpected"}},
            {"adSlotRenderer":{"videoRenderer":{"videoId":ID}}}
        ]}});
        let page = parse(&json!({"contents":{"twoColumnSearchResultsRenderer":{
            "primaryContents":row, "secondaryContents":row
        }}}));
        assert_eq!(page.entries.len(), 1);
        let append = parse(
            &json!({"onResponseReceivedActions":[],"onResponseReceivedCommands":[
                {"appendContinuationItemsAction":{"continuationItems":[row]}}
            ]}),
        );
        assert_eq!(page.entries, append.entries);
        let more = parse(&json!({"continuationContents":{"sectionListContinuation":{
            "contents":[row], "continuations":[{"nextContinuationData":{"continuation":"page3"}}]
        }}}));
        assert_eq!(page.entries, more.entries);
        assert_eq!(more.continuation.as_deref(), Some("page3"));
    }

    #[test]
    fn oversized_pages_do_not_offer_an_incomplete_cursor() {
        let mut deep = json!({"videoRenderer":{"videoId":ID}});
        for _ in 0..28 {
            deep = json!({"richItemRenderer":{"content":deep}});
        }
        let page = parse(
            &json!({"contents":{"gridRenderer":{"items":[deep],"continuations":[
                {"nextContinuationData":{"continuation":"later"}}
            ]}}}),
        );
        assert!(page.truncated);
        assert!(page.continuation.is_none());
        assert!(page.entries.is_empty());
    }
}
