// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! The clips of the visible pages form a partition of the content viewport.
//! Retargeting keeps each visible part exactly where the last frame left it.

use super::Tab;
use egui::{Rect, vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Page {
    pub tab: Tab,
    origin: f32,
    left: f32,
    right: f32,
}

impl Page {
    fn full(tab: Tab) -> Self {
        Self {
            tab,
            origin: 0.,
            left: 0.,
            right: 1.,
        }
    }

    fn outside(tab: Tab, right: bool) -> Self {
        let edge = if right { 1. } else { 0. };
        Self {
            tab,
            origin: if right { 1. } else { -1. },
            left: edge,
            right: edge,
        }
    }

    pub fn bounds(self, body: Rect) -> (Rect, Rect) {
        let step = body.width() + 16.;
        let pane = body.translate(vec2(self.origin * step, 0.));
        let clip = body
            .with_min_x(body.left() + self.left * step)
            .with_max_x(body.left() + self.right * step - 16.)
            .intersect(body)
            .intersect(pane);
        (pane, clip)
    }
}

pub(super) struct Slide {
    pages: Vec<Page>,
    selected: usize,
    start: f64,
}

impl Slide {
    pub fn frame(
        state: &mut Option<Self>,
        before: Tab,
        tab: Tab,
        now: f64,
        duration: f32,
    ) -> Vec<Page> {
        if duration <= 0. {
            *state = None;
            return vec![Page::full(tab)];
        }
        let mut pages = match state {
            Some(slide) if (now - slide.start) < f64::from(duration) => {
                let elapsed = (now - slide.start) as f32 / duration;
                let t = super::tabbar::bezier(elapsed, [0.3, 0., 0.2, 1.]);
                slide
                    .pages
                    .iter()
                    .enumerate()
                    .map(|(i, page)| {
                        let end = if i == slide.selected {
                            Page::full(page.tab)
                        } else {
                            Page::outside(page.tab, i > slide.selected)
                        };
                        let mix = |from: f32, to: f32| from + (to - from) * t;
                        Page {
                            tab: page.tab,
                            origin: mix(page.origin, end.origin),
                            left: mix(page.left, end.left),
                            right: mix(page.right, end.right),
                        }
                    })
                    .collect()
            }
            _ => {
                *state = None;
                vec![Page::full(before)]
            }
        };
        if tab != before {
            pages.retain(|p| p.right > p.left);
            let selected = pages.iter().position(|p| p.tab == tab).unwrap_or_else(|| {
                let right = (tab as usize) > (before as usize);
                let i = if right { pages.len() } else { 0 };
                pages.insert(i, Page::outside(tab, right));
                i
            });
            *state = Some(Self {
                pages: pages.clone(),
                selected,
                start: now,
            });
        }
        pages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapid_switches_reverse_in_place_without_duplicate_pages() {
        let mut state = None;
        let mut frame = |before, tab, now| Slide::frame(&mut state, before, tab, now, 0.25);
        frame(Tab::Room, Tab::About, 0.);
        let first = frame(Tab::About, Tab::About, 0.10);
        assert!(first[0].origin < 0. && first[1].origin > 0.);
        assert_eq!(frame(Tab::About, Tab::Room, 0.10), first);
        let back = frame(Tab::Room, Tab::Room, 0.15);
        assert!(back[0].origin > first[0].origin);
        let third = frame(Tab::Room, Tab::Theme, 0.15);
        assert_eq!(third[..2], back);
        let mid = frame(Tab::Theme, Tab::Theme, 0.20);
        assert!(mid.windows(2).all(|p| p[0].right == p[1].left));
        assert_eq!(
            frame(Tab::Theme, Tab::Theme, 0.41),
            [Page::full(Tab::Theme)]
        );
        assert!(state.is_none());
    }
}
