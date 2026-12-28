// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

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

type Start = Result<(Engine, Proxy), ()>;
pub struct Network {
    pub config: Value,
    target: Result<Option<Proxy>, ()>,
    engine: Option<Engine>,
    pub starting: Option<mpsc::Receiver<Start>>,
}

impl Network {
    pub fn load() -> Self {
        let config = CHANNEL
            .config_dir()
            .and_then(|d| read_settings(&d))
            .unwrap_or(Value::Null);
        let mut network = Self {
            config,
            target: Err(()),
            engine: None,
            starting: None,
        };
        let cfg = &network.config;
        if cfg["enabled"] == false {
            network.target = Ok(None);
        } else if cfg["enabled"] == true {
            match cfg["mode"].as_str() {
                Some("manual") => {
                    network.target = manual(cfg["manualUrl"].as_str().unwrap_or("")).map(Some)
                }
                Some("xray" | "singbox") => {
                    let (tx, rx) = mpsc::channel();
                    let settings = cfg.clone();
                    network.starting = Some(rx);
                    std::thread::spawn(move || {
                        let _ = tx.send(engine::start(&settings));
                    });
                }
                _ => (),
            }
        }
        network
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
            self.engine = Some(engine);
            self.target = Ok(Some(proxy));
            Some(true)
        } else {
            Some(false)
        }
    }

    pub fn proxy(&mut self, room: bool) -> Result<Option<Proxy>, ()> {
        if room && self.config.is_object() && self.config["routeSyncplay"] != true {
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
}
