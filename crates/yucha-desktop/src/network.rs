// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

mod system;

use super::{
    CHANNEL,
    engine::{self, Engine},
};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::mpsc,
};
use syncplay_client::{Proxy, ProxyKind};
use url::Url;

pub fn save_private(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(file)?;
    Ok(())
}

pub const MAX_SETTINGS_BYTES: u64 = 2_000_000;

pub fn read_settings(dir: &Path) -> io::Result<Value> {
    let path = dir.join("proxy.json");
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Ok(json!({"enabled":false,"mode":"manual","routeSyncplay":false}))
        }
        Ok(meta) if meta.is_file() && meta.len() <= MAX_SETTINGS_BYTES => {
            let config: Value = serde_json::from_slice(&fs::read(path)?)?;
            if !config.is_object()
                || !config["enabled"].is_boolean()
                || config.get("routeSyncplay").is_some_and(|v| !v.is_boolean())
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(config)
        }
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn credential(s: &str) -> Result<String, ()> {
    let text = percent_decode_str(s).decode_utf8().map_err(|_| ())?;
    if text.chars().any(char::is_control) {
        return Err(());
    }
    Ok(text.into_owned())
}

pub fn manual(text: &str) -> Result<Proxy, ()> {
    let text = text.trim();
    let url = if text.contains("://") {
        Url::parse(text)
    } else {
        Url::parse(&format!("socks5h://{text}"))
    }
    .map_err(|_| ())?;
    if url.query().is_some() || url.fragment().is_some() || !matches!(url.path(), "" | "/") {
        return Err(());
    }
    let kind = match url.scheme() {
        "http" => ProxyKind::Http,
        "https" => ProxyKind::Https,
        "socks5" | "socks5h" => ProxyKind::Socks5,
        _ => return Err(()),
    };
    let host = url
        .host_str()
        .ok_or(())?
        .trim_matches(['[', ']'])
        .to_owned();
    if host.contains(['%', ' ']) || host.chars().any(char::is_control) {
        return Err(());
    }
    Ok(Proxy {
        kind,
        host,
        port: url.port_or_known_default().filter(|p| *p > 0).ok_or(())?,
        username: credential(url.username())?,
        password: credential(url.password().unwrap_or_default())?,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CoreStatus {
    Missing,
    Installed,
    Starting,
    Running,
    Failed,
}

type Start = Result<(Option<Engine>, Option<Proxy>), ()>;
pub struct Network {
    pub config: Value,
    target: Result<Option<Proxy>, ()>,
    engine: Option<Engine>,
    starting: Option<mpsc::Receiver<Start>>,
}

impl Network {
    pub fn load() -> Self {
        let config = CHANNEL
            .config_dir()
            .and_then(|d| read_settings(&d))
            .unwrap_or(Value::Null);
        Self::configure(config, system::detect)
    }

    fn configure(
        config: Value,
        system: impl FnOnce() -> Result<Option<Proxy>, ()> + Send + 'static,
    ) -> Self {
        let mut network = Self {
            config,
            target: Err(()),
            engine: None,
            starting: None,
        };
        let cfg = &network.config;
        match (cfg["enabled"].as_bool(), cfg["mode"].as_str()) {
            (Some(false), _) => network.start(move || system().map(|p| (None, p))),
            (Some(true), Some("manual")) => {
                network.target = manual(cfg["manualUrl"].as_str().unwrap_or("")).map(Some)
            }
            (Some(true), Some("xray" | "singbox")) => {
                let settings = cfg.clone();
                network.start(move || engine::start(&settings).map(|(e, p)| (Some(e), Some(p))));
            }
            _ => (),
        }
        network
    }

    fn start(&mut self, resolve: impl FnOnce() -> Start + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.starting = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(resolve());
        });
    }

    fn routes_room(&self) -> bool {
        self.config["enabled"] == true && self.config["routeSyncplay"] == true
    }

    pub fn starting(&self, room: bool) -> bool {
        self.starting.is_some() && (!room || self.routes_room())
    }

    pub fn core_status(&mut self, mode: &str) -> CoreStatus {
        let active = self.config["enabled"] == true && self.config["mode"] == mode;
        if active && self.starting.is_some() {
            CoreStatus::Starting
        } else if active && self.engine.as_mut().is_some_and(Engine::running) {
            CoreStatus::Running
        } else if !engine::installed(mode) {
            CoreStatus::Missing
        } else if active {
            CoreStatus::Failed
        } else {
            CoreStatus::Installed
        }
    }

    pub fn poll(&mut self) -> Option<bool> {
        let result = match self.starting.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err(()),
        };
        self.starting = None;
        if let Ok((engine, proxy)) = result {
            self.engine = engine;
            self.target = Ok(proxy);
            Some(true)
        } else {
            Some(false)
        }
    }

    pub fn proxy(&mut self, room: bool) -> Result<Option<Proxy>, ()> {
        if room && self.config.is_object() && !self.routes_room() {
            return Ok(None);
        }
        if self.engine.as_mut().is_some_and(|engine| !engine.running()) {
            self.target = Err(());
            self.engine = None;
        }
        self.target.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accept_explicit_web_and_socks_proxies_only() {
        for s in [
            "ssh://localhost:42",
            "file:///tmp",
            "http://example.org/a",
            "socks5://host:0",
            "socks5://host",
            "http://u%0A:pass@host",
        ] {
            assert!(manual(s).is_err());
        }
        let p = manual("socks5://name%40host:a%2Fb@[::1]:1080").unwrap();
        assert_eq!(p.host, "::1");
        assert_eq!(p.username, "name@host");
        assert_eq!(p.password, "a/b");
        assert_eq!(manual("https://localhost").unwrap().port, 443);
    }

    #[test]
    fn required_proxy_never_reverts_to_direct() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("proxy.json");
        assert_eq!(read_settings(dir.path()).unwrap()["enabled"], false);
        for bad in ["{", "[]", r#"{"enabled":"yes"}"#] {
            save_private(&file, bad.as_bytes()).unwrap();
            assert!(read_settings(dir.path()).is_err());
        }
        let mut n = Network {
            config: json!({"enabled":true,"routeSyncplay":true}),
            target: Err(()),
            engine: None,
            starting: None,
        };
        assert!(n.proxy(false).is_err() && n.proxy(true).is_err());
        n.config["routeSyncplay"] = false.into();
        assert!(n.proxy(true).unwrap().is_none() && n.proxy(false).is_err());
    }

    #[test]
    fn system_route_is_only_for_web_requests_even_after_disabling_a_room_proxy() {
        let config = json!({"enabled":false,"routeSyncplay":true});
        for result in [
            Ok(None),
            manual("socks5h://localhost:1080").map(Some),
            Err(()),
        ] {
            let expected = result.clone();
            let mut network = Network::configure(config.clone(), move || result);
            assert!(network.starting(false) && !network.starting(true));
            assert!(network.proxy(true).unwrap().is_none());
            assert!(network.proxy(false).is_err());
            let start = std::time::Instant::now();
            while network.poll().is_none() {
                assert!(start.elapsed() < std::time::Duration::from_secs(2));
                std::thread::yield_now();
            }
            assert!(!network.starting(false));
            assert!(network.proxy(true).unwrap().is_none());
            assert!(network.proxy(false) == expected);
        }
    }

    #[test]
    fn explicit_proxy_has_priority_even_if_invalid() {
        for url in ["http://localhost:8090", "bad"] {
            let config =
                json!({"enabled":true, "routeSyncplay":true, "mode":"manual", "manualUrl":url});
            let mut network = Network::configure(config, || panic!("unexpected system lookup"));
            assert!(!network.starting(false));
            assert!(network.proxy(false) == manual(url).map(Some));
            assert!(network.proxy(true) == manual(url).map(Some));
        }
    }
}
