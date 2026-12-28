// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! An installed network core, private to this process. No executable paths from proxy.json.

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    os::unix::fs::MetadataExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use syncplay_client::{Proxy, ProxyKind};
use url::Url;

pub struct Engine(Child);

impl Engine {
    pub fn running(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Core {
    Xray,
    SingBox,
}

impl Core {
    fn from_mode(mode: &str) -> Option<Self> {
        match mode {
            "xray" => Some(Self::Xray),
            "singbox" => Some(Self::SingBox),
            _ => None,
        }
    }

    fn binary(self) -> Option<PathBuf> {
        let names: &[&str] = match self {
            Self::Xray => &["xray", "xray-core"],
            Self::SingBox => &["sing-box"],
        };
        ["/app/bin", "/usr/local/bin", "/usr/bin"]
            .into_iter()
            .flat_map(|dir| names.iter().map(move |name| PathBuf::from(dir).join(name)))
            .find(|path| {
                path.metadata().is_ok_and(|m| {
                    m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0 && m.mode() & 0o111 != 0
                })
            })
    }

    fn local_config(self, profile: &Value, proxy: &Proxy) -> Option<Value> {
        let raw = match profile.get("rawConfig") {
            Some(Value::String(raw)) => raw.trim(),
            None => "",
            _ => return None,
        };
        let config: Value = if raw.is_empty() {
            let link = Link::read(profile["link"].as_str()?)?;
            let outbound = match self {
                Self::Xray => link.xray()?,
                Self::SingBox => link.singbox()?,
            };
            json!({"outbounds":[outbound]})
        } else {
            if raw.len() > 1_048_576 {
                return None;
            }
            serde_json::from_str(raw).ok()?
        };
        let outbounds = config.get("outbounds")?.as_array()?;
        let kind = if self == Self::Xray {
            "protocol"
        } else {
            "type"
        };
        if outbounds.is_empty()
            || outbounds
                .iter()
                .any(|o| !o[kind].is_string() || o.get("plugin").is_some())
        {
            return None;
        }
        let mut local = match self {
            Self::Xray => json!({"log":{"loglevel":"none"},"inbounds":[{
                "tag":"yucha-socks-in","listen":"127.0.0.1","port":proxy.port,"protocol":"socks",
                "settings":{"auth":"password","accounts":[{"user":proxy.username,"pass":proxy.password}],"udp":false}
            }]}),
            Self::SingBox => json!({"log":{"disabled":true},"inbounds":[{
                "tag":"yucha-socks-in","type":"socks","listen":"127.0.0.1","listen_port":proxy.port,
                "users":[{"username":proxy.username,"password":proxy.password}]
            }]}),
        };
        // Do not copy listeners, remote control interfaces, log destinations or services.
        for key in [
            "outbounds",
            "dns",
            if self == Self::Xray {
                "routing"
            } else {
                "route"
            },
        ] {
            if let Some(value) = config.get(key) {
                local[key] = value.clone();
            }
        }
        Some(local)
    }
}

fn probe(addr: SocketAddr, proxy: &Proxy) -> std::io::Result<bool> {
    let timeout = Duration::from_millis(180);
    let mut socket = TcpStream::connect_timeout(&addr, timeout)?;
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    authenticate(&mut socket, proxy)
}

fn authenticate(socket: &mut (impl Read + Write), proxy: &Proxy) -> std::io::Result<bool> {
    let mut answer = [0; 2];
    socket.write_all(&[5, 1, 2])?;
    socket.read_exact(&mut answer)?;
    if answer != [5, 2] {
        return Ok(false);
    }
    let mut auth = vec![1, proxy.username.len() as u8];
    auth.extend_from_slice(proxy.username.as_bytes());
    auth.push(proxy.password.len() as u8);
    auth.extend_from_slice(proxy.password.as_bytes());
    socket.write_all(&auth)?;
    socket.read_exact(&mut answer)?;
    Ok(answer == [1, 0])
}

pub fn installed(mode: &str) -> bool {
    Core::from_mode(mode).and_then(Core::binary).is_some()
}

pub fn start(config: &Value) -> Result<(Engine, Proxy), ()> {
    let core = config["mode"]
        .as_str()
        .and_then(Core::from_mode)
        .ok_or(())?;
    let binary = core.binary().ok_or(())?;
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| ())?;
    let addr = port.local_addr().map_err(|_| ())?;
    let mut password = [0; 16];
    getrandom::fill(&mut password).map_err(|_| ())?;
    let proxy = Proxy {
        kind: ProxyKind::Socks5,
        host: addr.ip().to_string(),
        port: addr.port(),
        username: "yucha".into(),
        password: format!("{:032x}", u128::from_le_bytes(password)),
    };
    let settings = core.local_config(config, &proxy).ok_or(())?;
    let mut file = tempfile::Builder::new()
        .suffix(".json")
        .tempfile()
        .map_err(|_| ())?;
    serde_json::to_writer(&mut file, &settings).map_err(|_| ())?;
    file.flush().map_err(|_| ())?;
    drop(port);
    let child = Command::new(binary)
        .args(["run", "-c"])
        .arg(file.path())
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ())?;
    let mut engine = Engine(child);
    let deadline = Instant::now() + Duration::from_secs(4);
    while engine.running() && Instant::now() < deadline {
        if probe(addr, &proxy).unwrap_or(false) && engine.running() {
            return Ok((engine, proxy));
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(())
}

struct Link {
    kind: String,
    host: String,
    port: u16,
    user: String,
    pass: String,
    query: BTreeMap<String, String>,
}

fn base64(text: &str) -> Option<String> {
    let s = text.trim().trim_end_matches('=');
    let bytes = STANDARD_NO_PAD
        .decode(s)
        .or_else(|_| URL_SAFE_NO_PAD.decode(s))
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn decode(s: &str) -> Option<String> {
    let value = percent_decode_str(s).decode_utf8().ok()?;
    (!value.chars().any(char::is_control)).then(|| value.into_owned())
}

fn add(obj: &mut Value, key: &str, value: &str) {
    if !value.is_empty() {
        obj[key] = value.into();
    }
}

impl Link {
    fn read(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.len() > 64 * 1024 || raw.chars().any(char::is_control) {
            return None;
        }
        let (scheme, body) = raw.split_once("://")?;
        let body = body.split('#').next()?;
        let mut kind = scheme.to_ascii_lowercase();
        if kind == "vmess" {
            return Self::vmess(body);
        }
        let mut user;
        let mut pass;
        let url = if kind == "ss" && !body.contains('@') {
            let text = base64(body.split('?').next()?)?;
            let (credentials, server) = text.rsplit_once('@')?;
            let (method, password) = credentials.split_once(':')?;
            user = method.to_owned();
            pass = password.to_owned();
            Url::parse(&format!("ss://{server}")).ok()?
        } else {
            let url = Url::parse(raw).ok()?;
            user = decode(url.username())?;
            pass = decode(url.password().unwrap_or(""))?;
            url
        };
        if kind == "hy2" {
            kind = "hysteria2".into();
        }
        let host = url.host_str()?.trim_matches(['[', ']']).to_owned();
        let port = url.port()?;
        let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        if kind == "ss" && pass.is_empty() {
            let decoded = if user.contains(':') {
                user
            } else {
                base64(&user)?
            };
            let (method, password) = decoded.split_once(':')?;
            user = method.to_owned();
            pass = password.to_owned();
        }
        if host.is_empty()
            || port == 0
            || user.is_empty()
            || query.contains_key("plugin")
            || (matches!(kind.as_str(), "tuic" | "ss") && pass.is_empty())
        {
            return None;
        }
        Some(Self {
            kind,
            host,
            port,
            user,
            pass,
            query,
        })
    }

    fn vmess(body: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(&base64(body)?).ok()?;
        let host = v["add"].as_str()?.trim().to_owned();
        let user = v["id"].as_str()?.trim().to_owned();
        let field = |key: &str| {
            v[key]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v[key].to_string())
        };
        let port = field("port").parse::<u16>().ok()?;
        if host.is_empty() || user.is_empty() || port == 0 {
            return None;
        }
        let mut query = BTreeMap::new();
        for key in [
            "sni", "fp", "alpn", "insecure", "aid", "scy", "host", "path", "net",
        ] {
            if v.get(key).is_some_and(|x| !x.is_null()) {
                query.insert(key.into(), field(key));
            }
        }
        for (src, dest) in [
            ("path", "serviceName"),
            ("type", "headerType"),
            ("tls", "security"),
        ] {
            if let Some(value) = v[src].as_str() {
                query.insert(dest.into(), value.to_owned());
            }
        }
        if !query.contains_key("sni")
            && let Some(sni) = v["host"].as_str()
        {
            query.insert("sni".into(), sni.to_owned());
        }
        Some(Self {
            kind: "vmess".into(),
            host,
            port,
            user,
            pass: String::new(),
            query,
        })
    }

    fn get<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.query
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(default)
    }

    fn transport(&self) -> &str {
        match self.get("type", self.get("net", "tcp")) {
            "splithttp" => "xhttp",
            other => other,
        }
    }

    fn tls(&self, sing: bool) -> Option<(&str, Value)> {
        let default = match self.kind.as_str() {
            "trojan" | "hysteria2" | "tuic" => "tls",
            _ => "none",
        };
        let security = self.get("security", default);
        if security == "none" {
            return Some((security, Value::Null));
        }
        if !matches!(security, "tls" | "reality") {
            return None;
        }
        let sni = self.get("sni", self.get("peer", ""));
        let reality = security == "reality";
        let fp = self.get("fp", if reality { "chrome" } else { "" });
        let mut tls = json!({});
        add(
            &mut tls,
            if sing { "server_name" } else { "serverName" },
            sni,
        );
        if !fp.is_empty() {
            if sing {
                tls["utls"] = json!({"enabled":true,"fingerprint":fp});
            } else {
                tls["fingerprint"] = fp.into();
            }
        }
        if !reality || sing {
            let alpn: Vec<_> = self
                .get("alpn", "")
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect();
            if !alpn.is_empty() {
                tls["alpn"] = json!(alpn);
            }
            let insecure = matches!(
                self.get("allowInsecure", self.get("insecure", "")),
                "1" | "true"
            );
            tls[if sing { "insecure" } else { "allowInsecure" }] = insecure.into();
        }
        if sing {
            tls["enabled"] = true.into();
        }
        if reality {
            let key = self.query.get("pbk").filter(|s| !s.is_empty())?;
            let sid = self.get("sid", "");
            if sing {
                tls["reality"] = json!({"enabled":true,"public_key":key,"short_id":sid});
            } else {
                tls["show"] = false.into();
                tls["publicKey"] = key.as_str().into();
                tls["shortId"] = sid.into();
                tls["spiderX"] = self.get("spx", "/").into();
                add(&mut tls, "mldsa65Verify", self.get("pqv", ""));
            }
        }
        Some((security, tls))
    }

    fn xray(&self) -> Option<Value> {
        let transport = self.transport();
        let (security, tls) = self.tls(false)?;
        let mut stream = json!({"network":transport,"security":security});
        if !tls.is_null() {
            stream[format!("{security}Settings")] = tls;
        }
        let path = self.get("path", "/");
        let host = self.get("host", "");
        match transport {
            "tcp" if self.get("headerType", "") == "http" => {
                let mut request = json!({"path":[path],"headers":{}});
                if !host.is_empty() {
                    request["headers"]["Host"] = json!([host]);
                }
                stream["tcpSettings"] = json!({"header":{"type":"http","request":request}});
            }
            "tcp" | "raw" | "kcp" | "quic" => {}
            "ws" | "httpupgrade" | "xhttp" => {
                let mut settings = json!({"path":path});
                add(&mut settings, "host", host);
                if transport == "xhttp" {
                    settings["mode"] = self.get("mode", "auto").into();
                    if let Some(raw) = self.query.get("extra").filter(|s| !s.is_empty()) {
                        let extra: Value = serde_json::from_str(raw).ok()?;
                        if !extra.is_object() {
                            return None;
                        }
                        settings["extra"] = extra;
                    }
                }
                stream[format!("{transport}Settings")] = settings;
            }
            "grpc" => {
                let mut grpc = json!({"serviceName":self.get("serviceName",""),"multiMode":self.get("mode","")=="multi"});
                add(&mut grpc, "authority", self.get("authority", ""));
                stream["grpcSettings"] = grpc;
            }
            _ => return None,
        }
        let mut remote = json!({"address":self.host,"port":self.port});
        let kind = self.kind.as_str();
        let settings = match kind {
            "vless" | "vmess" => {
                let mut user = json!({"id":self.user});
                if kind == "vless" {
                    user["encryption"] = self.get("encryption", "none").into();
                    add(&mut user, "flow", self.get("flow", ""));
                } else {
                    user["alterId"] = self.get("aid", "0").parse::<u16>().ok()?.into();
                    user["security"] = self.get("scy", "auto").into();
                }
                remote["users"] = json!([user]);
                json!({"vnext":[remote]})
            }
            "trojan" | "ss" => {
                if kind == "ss" {
                    remote["method"] = self.user.as_str().into();
                    remote["password"] = self.pass.as_str().into();
                } else {
                    remote["password"] = self.user.as_str().into();
                }
                json!({"servers":[remote]})
            }
            _ => return None,
        };
        Some(
            json!({"tag":"proxy","protocol":if kind=="ss" {"shadowsocks"} else {kind},
            "settings":settings,"streamSettings":stream}),
        )
    }

    fn singbox(&self) -> Option<Value> {
        let mut out =
            json!({"tag":"proxy","server":self.host,"server_port":self.port,"type":self.kind});
        match self.kind.as_str() {
            "vless" => {
                if self.get("encryption", "none") != "none" {
                    return None;
                }
                out["uuid"] = self.user.as_str().into();
                add(&mut out, "flow", self.get("flow", ""));
            }
            "vmess" => {
                out["uuid"] = self.user.as_str().into();
                out["alter_id"] = self.get("aid", "0").parse::<u16>().ok()?.into();
                out["security"] = self.get("scy", "auto").into();
            }
            "ss" => {
                out["type"] = "shadowsocks".into();
                out["method"] = self.user.as_str().into();
                out["password"] = self.pass.as_str().into();
            }
            "trojan" => out["password"] = self.user.as_str().into(),
            "hysteria2" => {
                out["password"] = self.user.as_str().into();
                if let Some(obfs) = self.query.get("obfs") {
                    out["obfs"] = json!({"type":obfs,"password":self.get("obfs-password","")});
                }
                for (src, key) in [("upmbps", "up_mbps"), ("downmbps", "down_mbps")] {
                    if let Some(v) = self.query.get(src) {
                        out[key] = v.parse::<u32>().ok()?.into();
                    }
                }
            }
            "tuic" => {
                out["uuid"] = self.user.as_str().into();
                out["password"] = self.pass.as_str().into();
                out["congestion_control"] = self.get("congestion_control", "bbr").into();
                out["udp_relay_mode"] = self.get("udp_relay_mode", "native").into();
            }
            _ => return None,
        }
        let (_, tls) = self.tls(true)?;
        if !tls.is_null() {
            out["tls"] = tls;
        }
        let transport = self.transport();
        let path = self.get("path", "/");
        let host = self.get("host", "");
        match transport {
            "tcp" | "raw" => {}
            "ws" | "httpupgrade" => {
                out["transport"] = json!({"type":transport,"path":path});
                if transport == "ws" && !host.is_empty() {
                    out["transport"]["headers"] = json!({"Host":host});
                } else {
                    add(&mut out["transport"], "host", host);
                }
            }
            "grpc" => {
                out["transport"] = json!({"type":"grpc","service_name":self.get("serviceName","")})
            }
            "quic" => out["transport"] = json!({"type":"quic"}),
            _ => return None,
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> Proxy {
        Proxy {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port: 10987,
            username: "test".into(),
            password: "local".into(),
        }
    }

    #[test]
    fn startup_checks_the_socks_listener_before_sharing_it() {
        use std::os::unix::net::UnixStream;
        for (answers, accepted) in [
            ([5, 2, 1, 0], true),
            ([5, 2, 1, 1], false),
            ([5, 0, 0, 0], false),
        ] {
            let (mut client, mut listener) = UnixStream::pair().unwrap();
            listener.write_all(&answers).unwrap();
            listener.shutdown(std::net::Shutdown::Write).unwrap();
            assert_eq!(authenticate(&mut client, &local()).unwrap(), accepted);
            client.shutdown(std::net::Shutdown::Write).unwrap();
            let mut sent = vec![];
            listener.read_to_end(&mut sent).unwrap();
            assert_eq!(&sent[..3], &[5, 1, 2]);
            if answers[1] == 2 {
                assert_eq!(&sent[3..], b"\x01\x04test\x05local");
            } else {
                assert_eq!(sent.len(), 3);
            }
        }
    }

    #[test]
    fn old_profiles_cannot_open_more_listeners_or_run_plugins() {
        let proxy = local();
        for (core, kind) in [(Core::Xray, "protocol"), (Core::SingBox, "type")] {
            let raw = json!({
                "inbounds":[{"listen":"0.0.0.0","port":8888}],
                "outbounds":[{(kind):"vless","tag":"out"}],
                "experimental":{"clash_api":{"external_controller":"0.0.0.0:9090"}},
                "services":[{"type":"ssm-api"}],
                "api":{"listen":"0.0.0.0:8080"},
                "log":{"output":"/unused/location"}
            });
            let data = json!({"rawConfig":raw.to_string(),"binaryPath":"/untrusted/path"});
            let result = core.local_config(&data, &proxy).unwrap();
            assert_eq!(result["inbounds"].as_array().unwrap().len(), 1);
            let input = &result["inbounds"][0];
            assert_eq!(input["listen"], "127.0.0.1");
            assert_eq!(input[kind], "socks");
            if core == Core::Xray {
                assert_eq!(input["port"], proxy.port);
                assert_eq!(input["settings"]["accounts"][0]["pass"], proxy.password);
            } else {
                assert_eq!(input["listen_port"], proxy.port);
                assert_eq!(input["users"][0]["password"], proxy.password);
            }
            assert_eq!(result["outbounds"], raw["outbounds"]);
            for key in ["api", "experimental", "services"] {
                assert!(result.get(key).is_none());
            }
            let unsafe_raw =
                json!({"outbounds":[{(kind):"shadowsocks","plugin":"/untrusted/path"}]});
            assert!(
                core.local_config(&json!({"rawConfig":unsafe_raw.to_string()}), &proxy)
                    .is_none()
            );
        }
    }

    #[test]
    fn vless_transport_and_security_are_preserved() {
        let link = "vless://11111111-2222-3333-4444-555555555555@video.example:443?security=reality&sni=s.example&pbk=abc&sid=1234&type=splithttp&path=%2Fa&host=front.example&mode=packet-up&extra=%7B%22xPaddingBytes%22%3A%22100-200%22%7D";
        let profile = json!({"link":link});
        let cfg = Core::Xray.local_config(&profile, &local()).unwrap();
        let stream = &cfg["outbounds"][0]["streamSettings"];
        assert_eq!(stream["realitySettings"]["serverName"], "s.example");
        assert_eq!(stream["realitySettings"]["shortId"], "1234");
        assert_eq!(stream["xhttpSettings"]["path"], "/a");
        assert_eq!(stream["xhttpSettings"]["extra"]["xPaddingBytes"], "100-200");
        assert!(Core::SingBox.local_config(&profile, &local()).is_none());
        let ws = link.replace("splithttp", "ws");
        let out = Link::read(&ws).unwrap().singbox().unwrap();
        assert_eq!(out["transport"]["headers"]["Host"], "front.example");
        assert_eq!(out["tls"]["reality"]["public_key"], "abc");
        assert_eq!(out["tls"]["insecure"], false);
    }

    #[test]
    fn legacy_links_and_incompatible_profiles() {
        let vm = json!({"add":"example.com","id":"fixture","port":"443","net":"ws","path":"/live","tls":"tls"});
        let link = format!("vmess://{}", STANDARD_NO_PAD.encode(vm.to_string()));
        let parsed = Link::read(&link).unwrap();
        assert_eq!(
            parsed.xray().unwrap()["streamSettings"]["wsSettings"]["path"],
            "/live"
        );
        assert_eq!(parsed.singbox().unwrap()["tls"]["enabled"], true);
        let encoded = URL_SAFE_NO_PAD.encode("aes-256-gcm:sample");
        let ss = Link::read(&format!("ss://{encoded}@host.example:8080")).unwrap();
        assert_eq!(ss.singbox().unwrap()["method"], "aes-256-gcm");
        let hy2 = Link::read("hy2://p%40ss@host.example:443").unwrap();
        assert_eq!(hy2.singbox().unwrap()["password"], "p@ss");
        assert!(hy2.xray().is_none());
        let tuic = Link::read("tuic://user:key@host.example:443").unwrap();
        assert_eq!(tuic.singbox().unwrap()["uuid"], "user");
        assert!(Link::read("vless://host.example:123").is_none());
        assert!(Link::read("trojan://user@host.example:0").is_none());
        assert!(
            Link::read("vless://user@host.example:443?security=bad")
                .unwrap()
                .xray()
                .is_none()
        );
        assert!(
            Core::Xray
                .local_config(&json!({"link":link,"rawConfig":"{}"}), &local())
                .is_none()
        );
        assert!(start(&json!({"mode":"manual"})).is_err());
    }

    #[test]
    fn shutdown_waits_for_the_local_core() {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id();
        let mut engine = Engine(child);
        assert!(engine.running());
        drop(engine);
        assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    }
}
