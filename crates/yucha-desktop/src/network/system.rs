// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use super::{MAX_SETTINGS_BYTES, Proxy, manual};
use std::{env, fs, path::PathBuf, time::Duration};

// Only absence permits a direct connection. A configured but invalid proxy blocks requests.
pub(super) fn detect() -> Result<Option<Proxy>, ()> {
    if let Some(proxy) =
        environment(|key| env::var_os(key).map(|s| s.to_string_lossy().into_owned()))
    {
        return proxy.map(Some);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| ())?;
    let desktop = runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(2), gnome(setting)).await });
    if let Some(proxy) = desktop.map_err(|_| ())? {
        return proxy.map(Some);
    }
    let Some(dir) = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
    else {
        return Ok(None);
    };
    let path = dir.join("kioslaverc");
    let Ok(meta) = path.metadata() else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > MAX_SETTINGS_BYTES {
        return Err(());
    }
    kde(&fs::read_to_string(path).map_err(|_| ())?)
}

fn environment(get: impl Fn(&str) -> Option<String>) -> Option<Result<Proxy, ()>> {
    [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ]
    .into_iter()
    .filter_map(get)
    .find(|v| !v.trim().is_empty())
    .map(|v| parse(v.trim()))
}

fn parse(value: &str) -> Result<Proxy, ()> {
    if let Some(addr) = value.strip_prefix("socks://") {
        manual(&format!("socks5h://{addr}"))
    } else {
        manual(value)
    }
}

fn endpoint(scheme: &str, host: &str, port: &str) -> Result<Proxy, ()> {
    let port = port.parse::<u16>().map_err(|_| ())?;
    if host.contains("://") {
        parse(&format!("{host}:{port}"))
    } else if host.parse::<std::net::Ipv6Addr>().is_ok() {
        manual(&format!("{scheme}://[{host}]:{port}"))
    } else {
        manual(&format!("{scheme}://{host}:{port}"))
    }
}

async fn setting(section: &str, key: &str) -> Option<String> {
    let output = tokio::process::Command::new("gsettings")
        .args(["get", &format!("org.gnome.system.proxy{section}"), key])
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        std::str::from_utf8(&output.stdout)
            .ok()?
            .trim()
            .trim_matches('\'')
            .to_owned(),
    )
}

async fn gnome(setting: impl AsyncFn(&str, &str) -> Option<String>) -> Option<Result<Proxy, ()>> {
    if setting("", "mode").await?.as_str() != "manual" {
        return None;
    }
    for (section, scheme) in [
        (".socks", "socks5h"),
        // GNOME's HTTPS setting uses an HTTP CONNECT proxy.
        (".https", "http"),
        (".http", "http"),
    ] {
        if let Some(host) = setting(section, "host").await
            && !host.is_empty()
        {
            let port = setting(section, "port").await.unwrap_or_default();
            return Some(endpoint(scheme, &host, &port));
        }
    }
    Some(Err(()))
}

fn kde(text: &str) -> Result<Option<Proxy>, ()> {
    let fields = text
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Proxy Settings]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect::<std::collections::HashMap<_, _>>();
    if fields.get("ProxyType") != Some(&"1") {
        return Ok(None);
    }
    for (name, scheme) in [
        ("socksProxy", "socks5h"),
        ("httpsProxy", "https"),
        ("httpProxy", "http"),
    ] {
        let Some(&v) = fields.get(name).filter(|v| !v.is_empty()) else {
            continue;
        };
        let proxy = if let Some((host, port)) = v.rsplit_once(' ') {
            endpoint(scheme, host.trim(), port)
        } else if v.contains("://") {
            parse(v)
        } else {
            manual(&format!("{scheme}://{v}"))
        };
        return proxy.map(Some);
    }
    Err(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use syncplay_client::ProxyKind;

    #[test]
    fn prefer_all_proxy_and_block_invalid_settings() {
        let lookup = |key: &str| match key {
            "ALL_PROXY" => Some("socks://127.0.0.1:10808".to_owned()),
            "https_proxy" => Some("http://gateway:123".to_owned()),
            _ => None,
        };
        let proxy = environment(lookup).unwrap().unwrap();
        assert_eq!(proxy.kind, ProxyKind::Socks5);
        assert_eq!(proxy.port, 10808);
        assert!(environment(|_| None).is_none());
        assert!(
            environment(|_| Some("invalid".to_owned()))
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn kde_manual_proxy_supports_url_and_space_separated_port() {
        let proxy = kde("[Proxy Settings]\nProxyType=1\nhttpsProxy=example:443\nsocksProxy=socks://127.0.0.1 10808\n[Other]\nProxyType=0").unwrap().unwrap();
        assert_eq!(proxy.kind, ProxyKind::Socks5);
        assert_eq!(proxy.host, "127.0.0.1");
        assert_eq!(proxy.port, 10808);
        assert_eq!(
            kde("[Proxy Settings]\nProxyType=1\nhttpProxy=example:3128")
                .unwrap()
                .unwrap()
                .kind,
            ProxyKind::Http
        );
        assert!(
            kde("[Proxy Settings]\nProxyType=0\nsocksProxy=localhost:42")
                .unwrap()
                .is_none()
        );
        assert!(kde("[Proxy Settings]\nProxyType=1\nhttpProxy=localhost:0").is_err());
        assert_eq!(endpoint("socks5h", "::1", "1080").unwrap().host, "::1");
    }

    #[tokio::test]
    async fn gnome_https_destination_uses_http_connect() {
        let proxy = gnome(async |section, key| match (section, key) {
            ("", "mode") => Some("manual".to_owned()),
            (".https", "host") => Some("gateway".to_owned()),
            (".https", "port") => Some("3128".to_owned()),
            _ => None,
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(proxy.kind, ProxyKind::Http);
        assert_eq!(proxy.host, "gateway");
        assert_eq!(proxy.port, 3128);
    }
}
