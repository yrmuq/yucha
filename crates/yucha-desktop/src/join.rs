// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Room edits are independent of appearance previews. Save a join only after server confirmation.
use crate::{
    App, Session, Settings,
    palette::Palette,
    settings::rooms::{Action, Choice, Editor},
};
use egui::Context;
use std::time::{Duration, Instant};
use syncplay_client::{Command, Event};

enum Target {
    Server(Box<Session>),
    Room { previous: String, requested: bool },
}

struct Pending {
    target: Target,
    since: Instant,
}

#[derive(Default)]
pub struct Joining {
    editor: Option<Editor>,
    closing: Option<Editor>,
    last_view: (bool, bool),
    pending: Option<Pending>,
}

impl Joining {
    fn dismiss(&mut self) {
        self.closing = self.editor.take();
    }

    pub fn is_open(&self) -> bool {
        self.editor.is_some()
    }
}

impl App {
    fn persist_rooms(&mut self, data: &Settings) -> bool {
        if self.store.save(data).is_err() {
            if self.joining.is_open() {
                self.join_failed(9105);
            } else {
                self.session.warn(&self.lang, 9105);
            }
            return false;
        }
        self.dialog.rooms_saved(self.store.data());
        true
    }

    fn leave_session(&mut self) {
        self.services.connect_after_start = false;
        self.session = Session::default();
        self.chat.clear();
        self.quick = false;
    }

    pub fn room_choice(&mut self, choice: Choice) {
        let data = self.store.data();
        match choice {
            Choice::Disconnect => {
                let mut next = data.clone();
                next.disconnect_room();
                if self.persist_rooms(&next) {
                    self.leave_session();
                }
            }
            Choice::Edit(index) => self.joining.editor = Some(Editor::new(data, index)),
            Choice::Join(index) => {
                let mut form = Editor::new(data, Some(index));
                form.switching = true;
                self.joining.editor = Some(form);
                self.submit_room(true);
            }
        }
    }

    fn cancel_join(&mut self) {
        if let Some(Pending {
            target: Target::Room { previous, .. },
            ..
        }) = self.joining.pending.take()
        {
            self.session.send(Command::Room(previous), &self.lang);
        }
    }

    fn join_failed(&mut self, id: u32) {
        self.cancel_join();
        if let Some(form) = &mut self.joining.editor {
            form.error = Some(id);
        }
    }

    pub fn room_editor(&mut self, ctx: &Context, p: Palette) {
        let id = egui::Id::unique("room-editor");
        let Some(form) = &mut self.joining.editor else {
            let bounce = crate::settings::Bounce::new(ctx, id, false);
            if bounce.finished() {
                self.joining.closing = None;
            } else if let Some(editor) = &mut self.joining.closing {
                let (busy, can_save) = self.joining.last_view;
                editor.show(ctx, &p, &self.lang, busy, can_save, &bounce);
            }
            return;
        };
        self.joining.closing = None;
        let current = form.index == Some(0) && self.store.data().connection.configured();
        let can_save = !current || !(self.session.connected || self.session.connecting);
        let busy = self.joining.pending.is_some();
        // Avoid flashing a dialog during a quick room change on the same server.
        if form.switching
            && self
                .joining
                .pending
                .as_ref()
                .is_some_and(|p| p.since.elapsed() < Duration::from_millis(250))
        {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.cancel_join();
                self.joining.dismiss();
            }
            return;
        }
        if !busy {
            form.switching = false;
        }
        let bounce = crate::settings::Bounce::new(ctx, id, true);
        self.joining.last_view = (busy, can_save);
        let Some(action) = form.show(ctx, &p, &self.lang, busy, can_save, &bounce) else {
            return;
        };
        ctx.request_repaint();
        match action {
            Action::Cancel => {
                self.cancel_join();
                self.joining.dismiss();
            }
            Action::Delete if !busy => {
                let Some(i) = form.index else {
                    return;
                };
                let mut next = self.store.data().clone();
                if next.remove_room(i) && self.persist_rooms(&next) {
                    if current {
                        self.leave_session();
                    }
                    self.joining.dismiss();
                }
            }
            Action::Save if !busy && can_save => self.submit_room(false),
            Action::Connect if !busy => self.submit_room(true),
            _ => (),
        }
    }

    fn submit_room(&mut self, connect: bool) {
        let Some(form) = &mut self.joining.editor else {
            return;
        };
        let data = self.store.data();
        form.error = None;
        if let Err(id) = form.validate(data) {
            form.error = Some(id);
            return;
        }
        let mut next = data.clone();
        if !next.put_room(form.index, form.fields.clone(), connect) {
            form.error = Some(9410);
            return;
        }
        if !connect {
            let current = form.index == Some(0) && data.connection.configured();
            if self.persist_rooms(&next) {
                if current {
                    self.leave_session();
                }
                self.joining.dismiss();
            }
            return;
        }
        let target = if self.session.connected && form.fields.same_server_login(&data.connection) {
            if form.fields.room == self.session.room {
                if self.persist_rooms(&next) {
                    self.joining.dismiss();
                }
                return;
            }
            // Reuse the connection so that Syncplay does not rename a second copy of this user.
            let previous = self.session.room.clone();
            self.session
                .send(Command::Room(form.fields.room.clone()), &self.lang);
            Target::Room {
                previous,
                requested: false,
            }
        } else {
            if self.services.starting(true) {
                form.error = Some(191);
                return;
            }
            let Ok(proxy) = self.services.proxy(true) else {
                form.error = Some(9124);
                return;
            };
            let mut session = Box::<Session>::default();
            session.connect(&next, proxy, &self.lang);
            if session.client.is_none() {
                form.error = Some(8);
                return;
            }
            Target::Server(session)
        };
        self.joining.pending = Some(Pending {
            target,
            since: Instant::now(),
        });
    }

    fn joined(&mut self) {
        let Some(form) = &self.joining.editor else {
            return;
        };
        let mut next = self.store.data().clone();
        if !next.put_room(form.index, form.fields.clone(), true) {
            self.join_failed(9410);
            return;
        }
        if !self.persist_rooms(&next) {
            return;
        }
        if let Some(Pending {
            target: Target::Server(session),
            ..
        }) = self.joining.pending.take()
        {
            self.session = *session;
        }
        self.session.send(Command::Media(self.media()), &self.lang);
        self.services.connect_after_start = false;
        self.chat.clear();
        self.joining.dismiss();
    }

    // A Room event is optimistic. Wait for the server's participant list to confirm the move.
    pub fn observe_join(&mut self, event: &Event) {
        let Some(form) = self.joining.editor.as_ref() else {
            return;
        };
        let Some(Pending {
            target: Target::Room { requested, .. },
            ..
        }) = &mut self.joining.pending
        else {
            return;
        };
        match event {
            Event::Room(room) if room == &form.fields.room => *requested = true,
            Event::Users(users)
                if *requested
                    && users
                        .iter()
                        .any(|u| u.username == self.session.name && u.room == form.fields.room) =>
            {
                self.joined()
            }
            Event::Error { .. } | Event::Disconnected => self.join_failed(8),
            _ => (),
        }
    }

    pub fn poll_join(&mut self, ctx: &Context) {
        let Some(pending) = &mut self.joining.pending else {
            return;
        };
        if pending.since.elapsed() > Duration::from_secs(20) {
            self.join_failed(9411);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(60));
        let Target::Server(session) = &mut pending.target else {
            return;
        };
        let Some(client) = session.client.as_ref() else {
            return;
        };
        for _ in 0..32 {
            match client.try_recv() {
                Ok(event @ Event::Connected { .. }) => {
                    session.changed(event, &self.lang);
                    self.joined();
                    break;
                }
                Ok(Event::Error { .. } | Event::Disconnected) => {
                    self.join_failed(8);
                    break;
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    }
}
