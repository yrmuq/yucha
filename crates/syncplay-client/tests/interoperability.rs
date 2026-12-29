// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later
//! With SYNCPLAY_SERVER set to a binary, or to syncplayServer.py with SYNCPLAY_SERVER_PYTHON,
//! run cargo test -p syncplay-client --test interoperability -- --ignored.
//! The optional SYNCPLAY_TEST_TLS directory holds cert.pem, privkey.pem and chain.pem.
use std::{
    env,
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command as Process, Stdio},
    thread,
    time::{Duration, Instant},
};
use syncplay_client::{Client, Command, Event, Login, Media, PlayerAction, Tls, Youtube};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn server() -> (Server, Login) {
    let path =
        env::var_os("SYNCPLAY_SERVER").expect("Set SYNCPLAY_SERVER to a test server executable");
    let mut launch = if let Some(python) = env::var_os("SYNCPLAY_SERVER_PYTHON") {
        let mut launch = Process::new(python);
        launch.arg(path);
        launch
    } else {
        Process::new(path)
    };
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut login = Login::new("127.0.0.1", "Alice", "cinema");
    login.port = port;
    login.password = format!("{:x}", rand::random::<u64>());
    if let Some(dir) = env::var_os("SYNCPLAY_TEST_TLS") {
        login.tls = Tls::Require;
        login.ca_file = Some(PathBuf::from(&dir).join("chain.pem"));
        launch.arg("--tls").arg(dir);
    }
    let mut server = Server(
        launch
            .args([
                "--ipv4-only",
                "--interface-ipv4",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--salt",
                "local-test",
            ])
            .env("SYNCPLAY_PASSWORD", &login.password)
            .env("YUCHA_DEV_PASSWORD", &login.password)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    for _ in 0..500 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return (server, login);
        }
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "Server exited during startup"
        );
        thread::sleep(Duration::from_millis(20));
    }
    panic!("Server failed to start");
}

#[track_caller]
fn wait(client: &Client, check: impl Fn(&Event) -> bool) -> Event {
    let start = Instant::now();
    loop {
        while let Ok(event) = client.try_recv() {
            if check(&event) {
                return event;
            }
            if let Event::Error {
                code,
                detail,
                fatal: true,
            } = event
            {
                panic!("YUCHA-{code} {detail}");
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "No matching event"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn connect(login: &Login) -> (Client, syncplay_client::Features) {
    let client = Client::new().unwrap();
    client.send(Command::Connect(login.clone())).unwrap();
    let event = wait(&client, |e| {
        matches!(e,Event::Connected{username,room,encrypted,..}
        if username==&login.username && room==&login.room && *encrypted==(login.tls==Tls::Require))
    });
    let Event::Connected { features, .. } = event else {
        unreachable!()
    };
    (client, features)
}

#[test]
#[ignore = "runs a separately installed Syncplay or yucha server on loopback"]
fn server_interop() {
    let (_server, mut login) = server();
    let bad = Client::new().unwrap();
    let mut denied = login.clone();
    denied.password.push('x');
    bad.send(Command::Connect(denied)).unwrap();
    wait(&bad, |e| {
        matches!(
            e,
            Event::Error {
                code: 306,
                fatal: true,
                ..
            }
        )
    });
    let (alice, features) = connect(&login);
    login.username = "Bob".into();
    let (bob, _) = connect(&login);
    wait(
        &alice,
        |e| matches!(e,Event::Users(users) if users.len()==2),
    );
    if features.nudge {
        alice.send(Command::Nudge("Bob".into())).unwrap();
        wait(&bob, |e| matches!(e, Event::Nudge(from) if from == "Alice"));
    }
    alice.send(Command::Chat("Привет! 🎬".into())).unwrap();
    wait(
        &bob,
        |e| matches!(e,Event::Chat{user,text} if user=="Alice" && text=="Привет! 🎬"),
    );
    let url = "https://www.youtube.com/watch?v=abcdefghijk";
    let mut file = Media::new(url, 0, 500.0);
    file.youtube = Some(Youtube {
        title: "Example".into(),
        height: 720,
    });
    alice.send(Command::Media(Some(file.clone()))).unwrap();
    bob.send(Command::Media(Some(file.clone()))).unwrap();
    wait(
        &bob,
        |e| matches!(e,Event::Users(users) if users.iter().any(|u|u.username=="Alice" && u.file.as_ref()==Some(&file))),
    );
    alice.send(Command::Share(url.into())).unwrap();
    wait(
        &bob,
        |e| matches!(e,Event::Shared{user,url:link} if user=="Alice" && link==url),
    );
    alice
        .send(Command::Playlist(vec![
            "first.mkv".into(),
            "second.mkv".into(),
        ]))
        .unwrap();
    alice.send(Command::Index(1)).unwrap();
    wait(&bob, |e| matches!(e, Event::Index { index: Some(1), .. }));
    alice.send(Command::Ready(true)).unwrap();
    if features.set_others_readiness {
        alice
            .send(Command::SetOtherReady {
                username: "Bob".into(),
                ready: true,
            })
            .unwrap();
        wait(
            &bob,
            |e| matches!(e,Event::Ready{user,ready:Some(true),set_by:Some(other),..} if user=="Bob" && other=="Alice"),
        );
    } else {
        bob.send(Command::Ready(true)).unwrap();
    }
    wait(
        &alice,
        |e| matches!(e,Event::Users(users) if users.len()==2 && users.iter().all(|u|u.ready==Some(true))),
    );
    alice.send(Command::Seek(42.0)).unwrap();
    wait(
        &bob,
        |e| matches!(e,Event::Player(PlayerAction::Seek(position)) if (*position-42.0).abs()<0.5),
    );
    alice.send(Command::Pause(false)).unwrap();
    wait(&bob, |e| {
        matches!(e, Event::Player(PlayerAction::Pause(false)))
    });
    alice.send(Command::Pause(true)).unwrap();
    wait(&bob, |e| {
        matches!(e, Event::Player(PlayerAction::Pause(true)))
    });
    alice.send(Command::CreateRoom("private".into())).unwrap();
    let Event::RoomCreated { room, .. } = wait(&alice, |e| matches!(e, Event::RoomCreated { .. }))
    else {
        unreachable!()
    };
    wait(
        &alice,
        |e| matches!(e,Event::Controller{user,success:true,..} if user=="Alice"),
    );
    login.room = room.clone();
    bob.send(Command::Connect(login)).unwrap();
    wait(&bob, |e| matches!(e,Event::Room(joined) if joined==&room));
    wait(
        &bob,
        |e| matches!(e,Event::Users(users) if users.len()==2 && users.iter().any(|u|u.username=="Alice" && u.controller)),
    );
    alice.send(Command::Reconnect).unwrap();
    wait(
        &alice,
        |e| matches!(e,Event::Connected{room:joined,..} if joined==&room),
    );
    wait(
        &alice,
        |e| matches!(e,Event::Controller{user,success:true,..} if user=="Alice"),
    );
    bob.send(Command::Disconnect).unwrap();
    wait(&bob, |e| matches!(e, Event::Disconnected));
}

#[test]
#[ignore = "runs a separately installed Syncplay or yucha server on loopback"]
fn switching_youtube_videos_with_two_viewers() {
    let (_server, mut login) = server();
    let (alice, _) = connect(&login);
    login.username = "Bob".into();
    let (bob, _) = connect(&login);
    let movie = Media::new("https://www.youtube.com/watch?v=abcdefghijk", 0, 300.);
    let clip = Media::new("https://www.youtube.com/watch?v=ABCDEFGHIJK", 0, 20.);
    for client in [&alice, &bob] {
        client.send(Command::Media(Some(movie.clone()))).unwrap();
    }
    wait(
        &alice,
        |e| matches!(e, Event::Users(users) if users.len()==2 && users.iter().all(|u|u.file.as_ref().is_some_and(|f| f.same_media(&movie)))),
    );
    bob.send(Command::Seek(275.)).unwrap();
    wait(
        &alice,
        |e| matches!(e,Event::Player(PlayerAction::Seek(p)) if *p==275.),
    );
    wait(
        &bob,
        |e| matches!(e, Event::Player(PlayerAction::Seek(p)) if *p == 275.),
    );
    for (client, name) in [(&alice, "Alice"), (&bob, "Bob")] {
        client.send(Command::Media(None)).unwrap();
        client.send(Command::Media(Some(clip.clone()))).unwrap();
        wait(client, |e| {
            if let Event::Player(PlayerAction::Seek(p)) = e {
                assert!(*p < 1., "new video jumped to {p}");
            }
            matches!(e, Event::Users(users) if users.iter().any(|u| u.file.as_ref().is_some_and(|f| f.same_media(&clip)) && u.username == name))
        });
    }
    thread::sleep(Duration::from_millis(2200));
    for client in [&alice, &bob] {
        while let Ok(event) = client.try_recv() {
            if let Event::Player(PlayerAction::Seek(p)) = event {
                assert!(p < 1., "new video jumped to {p}");
            }
        }
    }
    alice.send(Command::Seek(12.)).unwrap();
    wait(
        &bob,
        |e| matches!(e,Event::Player(PlayerAction::Seek(p)) if *p==12.),
    );

    login.username = "Carol".into();
    let (carol, _) = connect(&login);
    carol.send(Command::Media(Some(clip))).unwrap();
    let first = wait(&carol, |e| {
        matches!(e, Event::Player(PlayerAction::Seek(_)))
    });
    assert!(matches!(first, Event::Player(PlayerAction::Seek(12.))));
}

#[test]
#[ignore = "runs a separately installed Syncplay or yucha server on loopback"]
fn late_joiner_only_opens_a_new_share() {
    let (_server, mut login) = server();
    let (alice, _) = connect(&login);
    let url = "https://www.youtube.com/watch?v=abcdefghijk";
    let mut media = Media::new(url, 0, 60.);
    media.youtube = Some(Youtube {
        title: "Example".into(),
        height: 720,
    });
    alice.send(Command::Media(Some(media))).unwrap();
    alice.send(Command::Share(url.into())).unwrap();
    wait(
        &alice,
        |event| matches!(event, Event::Playlist { files, .. } if files == &[url]),
    );

    login.username = "Bob".into();
    let (bob, _) = connect(&login);
    alice.send(Command::Chat("joined".into())).unwrap();
    wait(&bob, |event| {
        assert!(
            !matches!(event, Event::Shared { .. }),
            "Replayed history at join"
        );
        matches!(event,Event::Chat { text, .. } if text == "joined")
    });
    for _ in 0..2 {
        alice.send(Command::Share(url.into())).unwrap();
        wait(
            &bob,
            |event| matches!(event,Event::Shared{user,url:link} if user=="Alice" && link==url),
        );
    }
}
