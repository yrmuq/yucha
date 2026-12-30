// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    Command, Event, Login,
    network::{Connection, Failure},
    protocol::Session,
};
use std::{
    future::{Future, pending},
    io,
    pin::Pin,
    sync::{Mutex, mpsc::TryRecvError},
    thread,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{self, MissedTickBehavior},
};

/// Dropping the handle cancels DNS, negotiation, backoff and the current room session.
pub struct Client {
    commands: mpsc::Sender<Command>,
    events: Mutex<mpsc::Receiver<Event>>,
    cancel: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Client {
    pub fn new() -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (commands, rx) = mpsc::channel(256);
        let (tx, events) = mpsc::channel(256);
        let (cancel, stop) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("syncplay".into())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        _=stop=>(),
                        _=run(rx,tx)=>(),
                    }
                });
                runtime.shutdown_timeout(Duration::from_millis(100));
            })?;
        Ok(Self {
            commands,
            events: Mutex::new(events),
            cancel: Some(cancel),
            worker: Some(worker),
        })
    }

    /// Non-blocking, with bounded buffering even if a server stops reading.
    pub fn send(&self, command: Command) -> io::Result<()> {
        self.commands.try_send(command).map_err(|e| match e {
            mpsc::error::TrySendError::Closed(_) => io::ErrorKind::BrokenPipe.into(),
            mpsc::error::TrySendError::Full(_) => io::ErrorKind::WouldBlock.into(),
        })
    }

    pub fn try_recv(&self) -> Result<Event, TryRecvError> {
        self.events
            .lock()
            .map_err(|_| TryRecvError::Disconnected)?
            .try_recv()
            .map_err(|e| match e {
                mpsc::error::TryRecvError::Empty => TryRecvError::Empty,
                mpsc::error::TryRecvError::Disconnected => TryRecvError::Disconnected,
            })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

enum Link {
    Idle,
    Waiting(Pin<Box<time::Sleep>>),
    Opening(Pin<Box<dyn Future<Output = Result<Connection, Failure>>>>),
    Open(Connection),
}

fn opening(session: &mut Session, login: &Login, attempt: u32) -> Link {
    session.events.push(Event::Connecting { attempt });
    Link::Opening(Box::pin(Connection::open(login.clone())))
}

fn command(
    session: &mut Session,
    link: &mut Link,
    login: &mut Option<Login>,
    attempt: &mut u32,
    command: Command,
) {
    match command {
        Command::Connect(mut fresh) => {
            if session.logged
                && let Some(previous) = login
            {
                let room = std::mem::replace(&mut fresh.room, previous.room.clone());
                if *previous == fresh {
                    previous.room.clone_from(&room);
                    session.command(Command::Room(room));
                    return;
                }
                fresh.room = room;
            }
            session.reset(true);
            *attempt = 0;
            *link = opening(session, &fresh, *attempt);
            *login = Some(fresh);
        }
        Command::Reconnect => {
            if let Some(previous) = login {
                *attempt = 0;
                session.reset(false);
                *link = opening(session, previous, *attempt);
            }
        }
        Command::Disconnect => {
            *link = Link::Idle;
            *login = None;
            *attempt = 0;
            if !session.logged {
                session.events.push(Event::Disconnected);
            }
            session.reset(true);
        }
        _ => session.command(command),
    }
}

fn failed(session: &mut Session, attempt: &mut u32, err: Failure) -> Link {
    let retry = err.retry && *attempt < session.options.reconnect_retries;
    if !session.logged && !retry {
        session.events.push(Event::Disconnected);
    }
    session.reset(false);
    session.events.push(Event::Error {
        code: err.code,
        detail: err.detail,
        fatal: !retry,
    });
    if retry {
        *attempt += 1;
        Link::Waiting(Box::pin(time::sleep(Duration::from_millis(
            100 << (*attempt).min(5),
        ))))
    } else {
        Link::Idle
    }
}

enum Incoming {
    Retry,
    Opened(Result<Connection, Failure>),
    Message(Result<serde_json::Value, Failure>),
}

impl Link {
    async fn poll(&mut self) -> Incoming {
        match self {
            Self::Idle => pending().await,
            Self::Waiting(delay) => {
                delay.await;
                Incoming::Retry
            }
            Self::Opening(future) => Incoming::Opened(future.await),
            Self::Open(conn) => Incoming::Message(conn.read().await),
        }
    }
}

async fn run(mut commands: mpsc::Receiver<Command>, events: mpsc::Sender<Event>) {
    let mut session = Session::default();
    let mut attempt = 0;
    let mut login: Option<Login> = None;
    let mut link = Link::Idle;
    let mut tick = time::interval(Duration::from_millis(125));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            msg=commands.recv()=>{
                let Some(msg)=msg else { return };
                command(&mut session,&mut link,&mut login,&mut attempt,msg);
            }
            _=tick.tick(), if session.logged=>session.tick(),
            result=link.poll()=>{
                let Some(credentials)=&login else { continue };
                match result {
                    Incoming::Retry=>link=opening(&mut session,credentials,attempt),
                    Incoming::Opened(Ok(conn))=>{
                        if conn.missing_ca {
                            session.events.push(Event::error(49,"CA bundle unavailable, continuing without encryption"));
                        }
                        session.hello(credentials,conn.encrypted);
                        link=Link::Open(conn);
                    }
                    Incoming::Message(Ok(packet))=>{
                        if let Err(err)=session.receive(packet) {
                            link=failed(&mut session,&mut attempt,err);
                        } else if session.logged { attempt=0; }
                    }
                    Incoming::Message(Err(err))|Incoming::Opened(Err(err))=>{
                        link=failed(&mut session,&mut attempt,err);
                    }
                }
            }
        }
        if let Link::Open(conn) = &mut link {
            for packet in std::mem::take(&mut session.outgoing) {
                if let Err(err) = conn.write(&packet).await {
                    link = failed(&mut session, &mut attempt, err);
                    break;
                }
            }
        }
        for event in session.events.drain(..) {
            if events.send(event).await.is_err() {
                return;
            }
        }
    }
}
