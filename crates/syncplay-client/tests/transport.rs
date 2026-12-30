// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};
use syncplay_client::{Client, Command, Event, Login, Proxy, ProxyKind, Tls};

fn request(conn: &mut impl BufRead) -> Value {
    let mut line = String::new();
    conn.read_line(&mut line).unwrap();
    assert!(line.ends_with("\r\n"));
    serde_json::from_str(&line).unwrap()
}

fn fake_server(
    login: &mut Login,
    serve: impl FnOnce(BufReader<TcpStream>) + Send + 'static,
) -> thread::JoinHandle<()> {
    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = server.local_addr().unwrap().port();
    if let Some(proxy) = login.proxy.as_mut() {
        proxy.port = port;
    } else {
        login.port = port;
    }
    thread::spawn(move || {
        let conn = server.accept().unwrap().0;
        conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        serve(BufReader::new(conn));
    })
}

fn welcome(conn: &mut BufReader<TcpStream>) {
    let hello = request(conn);
    assert_eq!(hello["Hello"]["username"], "alice");
    assert_eq!(hello["Hello"]["room"]["name"], "test");
    let packet =
        json!({"Hello":{"username":"alice","room":{"name":"test"},"version":"1.7.6"}}).to_string();
    let (a, b) = packet.split_at(5);
    conn.get_mut().write_all(a.as_bytes()).unwrap();
    thread::sleep(Duration::from_millis(150));
    write!(conn.get_mut(), "{b}\r\n").unwrap();
    assert_eq!(request(conn)["Set"]["ready"]["isReady"], false);
    assert_eq!(request(conn), json!({"List":null}));
}

#[track_caller]
fn wait(client: &Client, check: impl Fn(&Event) -> bool) {
    let start = Instant::now();
    loop {
        while let Ok(event) = client.try_recv() {
            if check(&event) {
                return;
            }
            if let Event::Error {
                code,
                detail,
                fatal: true,
            } = event
            {
                panic!("{code}: {detail}");
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "Expected room event"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn proxied(kind: ProxyKind) -> Login {
    let mut login = Login::new("unresolved.invalid", "alice", "test");
    login.proxy = Some(Proxy {
        kind,
        host: "127.0.0.1".into(),
        port: 0,
        username: "user".into(),
        password: "pass".into(),
    });
    login
}

#[test]
fn http_connect_precedes_tls_probe_and_hello() {
    let mut login = proxied(ProxyKind::Http);
    let server = fake_server(&mut login, |mut conn| {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            assert!(conn.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            lines.push(line);
        }
        assert_eq!(lines[0], "CONNECT unresolved.invalid:8999 HTTP/1.1\r\n");
        assert!(
            lines
                .iter()
                .any(|s| s == "Proxy-Authorization: Basic dXNlcjpwYXNz\r\n")
        );
        conn.get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\n\r\n")
            .unwrap();
        assert_eq!(request(&mut conn), json!({"TLS":{"startTLS":"send"}}));
        write!(
            conn.get_mut(),
            "{}\r\n",
            json!({"TLS":{"startTLS":"false"}})
        )
        .unwrap();
        welcome(&mut conn);
    });
    let client = Client::new().unwrap();
    client.send(Command::Connect(login)).unwrap();
    wait(&client, |e| {
        matches!(
            e,
            Event::Connected {
                encrypted: false,
                ..
            }
        )
    });
    server.join().unwrap();
}

#[test]
fn socks5_authentication_and_server_name_go_to_proxy() {
    let mut login = proxied(ProxyKind::Socks5);
    login.tls = Tls::Off;
    let server = fake_server(&mut login, |mut conn| {
        let mut greeting = [0; 3];
        conn.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [5, 1, 2]);
        conn.get_mut().write_all(&[5, 2]).unwrap();
        let mut auth = [0; 11];
        conn.read_exact(&mut auth).unwrap();
        assert_eq!(&auth, b"\x01\x04user\x04pass");
        conn.get_mut().write_all(&[1, 0]).unwrap();
        let mut request = [0; 5];
        conn.read_exact(&mut request).unwrap();
        assert_eq!(request, [5, 1, 0, 3, 18]);
        let mut host = [0; 20];
        conn.read_exact(&mut host).unwrap();
        assert_eq!(&host[..18], b"unresolved.invalid");
        assert_eq!(&host[18..], &8999u16.to_be_bytes());
        conn.get_mut()
            .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1])
            .unwrap();
        welcome(&mut conn);
    });
    let client = Client::new().unwrap();
    client.send(Command::Connect(login)).unwrap();
    wait(&client, |e| {
        matches!(
            e,
            Event::Connected {
                encrypted: false,
                ..
            }
        )
    });
    server.join().unwrap();
}

#[test]
fn failed_proxy_cannot_fall_back_to_direct_connection() {
    let mut login = proxied(ProxyKind::Http);
    let direct = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    direct.set_nonblocking(true).unwrap();
    login.host = "127.0.0.1".into();
    login.port = direct.local_addr().unwrap().port();
    let server = fake_server(&mut login, |mut conn| {
        let mut line = String::new();
        conn.read_line(&mut line).unwrap();
        conn.get_mut()
            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
            .unwrap();
    });
    let client = Client::new().unwrap();
    client.send(Command::Connect(login)).unwrap();
    wait(&client, |e| {
        matches!(
            e,
            Event::Error {
                code: 303,
                fatal: true,
                ..
            }
        )
    });
    assert!(direct.accept().is_err());
    server.join().unwrap();
}

#[test]
fn tls_required_rejects_plain_server_before_password() {
    let mut login = Login::new("127.0.0.1", "alice", "test");
    login.tls = Tls::Require;
    login.password = "example".into();
    let server = fake_server(&mut login, |mut conn| {
        assert_eq!(request(&mut conn), json!({"TLS":{"startTLS":"send"}}));
        write!(
            conn.get_mut(),
            "{}\r\n",
            json!({"TLS":{"startTLS":"false"}})
        )
        .unwrap();
        assert_eq!(conn.read(&mut [0]).unwrap(), 0);
    });
    let client = Client::new().unwrap();
    client.send(Command::Connect(login)).unwrap();
    wait(&client, |e| {
        matches!(
            e,
            Event::Error {
                code: 302,
                fatal: true,
                ..
            }
        )
    });
    server.join().unwrap();
}

#[test]
fn missing_ca_warns_and_connects_without_tls_in_preferred_mode() {
    let mut login = Login::new("127.0.0.1", "alice", "test");
    login.ca_file = Some("/missing/yucha/roots.pem".into());
    let server = fake_server(&mut login, |mut conn| welcome(&mut conn));
    let client = Client::new().unwrap();
    client.send(Command::Connect(login)).unwrap();
    wait(&client, |e| {
        matches!(
            e,
            Event::Error {
                code: 49,
                fatal: false,
                ..
            }
        )
    });
    wait(&client, |e| {
        matches!(
            e,
            Event::Connected {
                encrypted: false,
                ..
            }
        )
    });
    server.join().unwrap();
}

#[test]
fn changing_login_cancels_stalled_tls_probe() {
    let mut first = Login::new("127.0.0.1", "alice", "test");
    let (sent, rx) = std::sync::mpsc::channel();
    let stale = fake_server(&mut first, move |mut conn| {
        assert_eq!(request(&mut conn)["TLS"]["startTLS"], "send");
        sent.send(()).unwrap();
        assert_eq!(conn.read(&mut [0]).unwrap(), 0);
    });
    let mut second = Login::new("127.0.0.1", "alice", "test");
    second.tls = Tls::Off;
    let active = fake_server(&mut second, |mut conn| welcome(&mut conn));
    let client = Client::new().unwrap();
    client.send(Command::Connect(first)).unwrap();
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    client.send(Command::Connect(second)).unwrap();
    wait(
        &client,
        |e| matches!(e,Event::Connected{room,..} if room=="test"),
    );
    stale.join().unwrap();
    active.join().unwrap();
}
