# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Proxy configuration, share-link parsing, Xray/sing-box lifecycle, and probing."""

import atexit
import base64
import hashlib
import json
import os
import platform
import shutil
import socket
import ssl
import subprocess
import tarfile
import tempfile
import threading
import time
import urllib.request
import zipfile
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlsplit

from yucha import PROFILE
from yucha.configstore import boolean, config_dir, runtime_dir
from yucha.diagnostics import diag, sanitize_url
from yucha.i18n import tr, tr_error


PROXY_MODES = ("xray", "singbox", "manual")
SUPPORTED_SCHEMES = ("vless", "vmess", "trojan", "ss", "hysteria2", "hy2", "tuic")


def data_dir():
    base = os.environ.get("XDG_DATA_HOME")
    root = Path(base) if base else Path.home() / ".local/share"
    path = root / PROFILE
    path.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(path, 0o700)
    except OSError:
        pass
    return path


def cores_dir():
    path = data_dir() / "cores"
    path.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(path, 0o700)
    except OSError:
        pass
    return path


def proxy_file():
    return config_dir() / "proxy.json"


def default_proxy_settings():
    return {
        "enabled": False,
        "mode": "xray",
        "link": "",
        "rawConfig": "",
        "manualUrl": "",
        "binaryPath": "",
        "routeSyncplay": False,
    }


def normalize_proxy_settings(raw):
    data = default_proxy_settings()
    if not isinstance(raw, dict):
        return data
    data["enabled"] = boolean(raw.get("enabled"))
    mode = str(raw.get("mode") or "xray").strip().lower()
    data["mode"] = mode if mode in PROXY_MODES else "xray"
    data["link"] = str(raw.get("link") or "").strip()
    data["rawConfig"] = str(raw.get("rawConfig") or "").strip()
    data["manualUrl"] = str(raw.get("manualUrl") or "").strip()
    data["binaryPath"] = str(raw.get("binaryPath") or "").strip()
    data["routeSyncplay"] = boolean(raw.get("routeSyncplay"))
    return data


def load_proxy_settings():
    path = proxy_file()
    if not path.is_file():
        return default_proxy_settings()
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError, RecursionError):
        return default_proxy_settings()
    return normalize_proxy_settings(raw)


def save_proxy_settings(settings):
    cleaned = normalize_proxy_settings(settings)
    path = proxy_file()
    payload = json.dumps(cleaned, indent=2, ensure_ascii=False) + "\n"
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="w", encoding="utf-8", dir=path.parent, prefix=".proxy-", delete=False
        ) as handle:
            temporary = handle.name
            handle.write(payload)
        os.chmod(temporary, 0o600)
        os.replace(temporary, path)
    finally:
        if temporary is not None:
            Path(temporary).unlink(missing_ok=True)
    return cleaned


def _b64_decode(text):
    raw = str(text or "").strip().replace("-", "+").replace("_", "/")
    pad = (-len(raw)) % 4
    return base64.b64decode(raw + "=" * pad)


def _split_csv(value):
    return [part.strip() for part in str(value or "").split(",") if part.strip()]


def _bool_param(params, *keys):
    for key in keys:
        val = str(params.get(key) or "").strip().lower()
        if val in ("1", "true", "yes"):
            return True
    return False


def _parse_query(query):
    parsed = parse_qs(query, keep_blank_values=True)
    return {key: values[0] if values else "" for key, values in parsed.items()}


_SYS_PROXY_CACHE = {"ts": 0.0, "url": ""}


def _normalize_manual_url(raw):
    text = str(raw or "").strip()
    if not text:
        raise ValueError("Empty proxy URL")
    if "://" not in text:
        text = "socks5h://" + text
    parts = urlsplit(text)
    scheme = parts.scheme.lower()
    if scheme in ("socks", "socks5"):
        text = "socks5h://" + text.split("://", 1)[1]
        scheme = "socks5h"
    if scheme not in ("socks5h", "http", "https"):
        raise ValueError("Unsupported manual proxy scheme")
    if not parts.hostname or not parts.port:
        raise ValueError("Proxy URL requires host and port")
    if parts.path not in ("", "/") or parts.query or parts.fragment or any(c.isspace() for c in text):
        raise ValueError("Invalid manual proxy URL")
    parts.hostname.encode("idna")
    if scheme == "socks5h" and (parts.username or parts.password):
        if not all(0 < len(unquote(part or "").encode()) <= 255 for part in (parts.username, parts.password)):
            raise ValueError("Invalid SOCKS5 credentials")
    return text


def _gnome_proxy():
    if not shutil.which("gsettings"):
        return ""
    try:
        mode = subprocess.check_output(
            ["gsettings", "get", "org.gnome.system.proxy", "mode"],
            stderr=subprocess.DEVNULL, text=True, timeout=1.0,
        ).strip().strip("'")
        if mode != "manual":
            return ""
        for section, scheme in (("socks", "socks5h"), ("https", "https"), ("http", "http")):
            host = subprocess.check_output(
                ["gsettings", "get", f"org.gnome.system.proxy.{section}", "host"],
                stderr=subprocess.DEVNULL, text=True, timeout=1.0,
            ).strip().strip("'")
            port = subprocess.check_output(
                ["gsettings", "get", f"org.gnome.system.proxy.{section}", "port"],
                stderr=subprocess.DEVNULL, text=True, timeout=1.0,
            ).strip()
            if host and port.isdigit() and int(port) > 0:
                return f"{scheme}://{host}:{int(port)}"
    except Exception:
        pass
    return ""


def _kde_proxy():
    cfg_dir = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    kio = cfg_dir / "kioslaverc"
    if not kio.is_file():
        return ""
    try:
        in_proxy = False
        values = {}
        for line in kio.read_text(encoding="utf-8", errors="ignore").splitlines():
            stripped = line.strip()
            if stripped.startswith("["):
                in_proxy = stripped.startswith("[Proxy Settings]")
                continue
            if in_proxy and "=" in stripped:
                key, val = stripped.split("=", 1)
                values[key.strip()] = val.strip()
        if values.get("ProxyType") != "1":
            return ""
        for key, scheme in (("socksProxy", "socks5h"), ("httpsProxy", "https"), ("httpProxy", "http")):
            raw = values.get(key) or ""
            if not raw:
                continue
            parts = raw.replace(" ", ":").rsplit(":", 1)
            if len(parts) == 2 and parts[1].isdigit():
                host_part = parts[0]
                if "://" not in host_part:
                    host_part = f"{scheme}://{host_part}"
                return _normalize_manual_url(f"{host_part}:{parts[1]}")
            try:
                return _normalize_manual_url(raw)
            except ValueError:
                pass
    except Exception:
        pass
    return ""


def detect_system_proxy():
    """Return active OS/environment proxy normalized with remote DNS (socks5h), if any."""
    for key in ("ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"):
        raw = os.environ.get(key, "").strip()
        if raw:
            try:
                return _normalize_manual_url(raw)
            except ValueError:
                pass
    now = time.monotonic()
    if now - _SYS_PROXY_CACHE["ts"] < 15.0:
        return _SYS_PROXY_CACHE["url"]
    found = _gnome_proxy() or _kde_proxy()
    _SYS_PROXY_CACHE["ts"] = now
    _SYS_PROXY_CACHE["url"] = found
    return found


def parse_proxy_link(link):
    """Parse vless, vmess, trojan, ss, hysteria2/hy2, and tuic share URIs."""
    text = str(link or "").strip()
    if not text or "://" not in text:
        raise ValueError("Missing URI scheme")
    scheme = text.split("://", 1)[0].lower()
    if scheme not in SUPPORTED_SCHEMES:
        raise ValueError("Unsupported scheme: " + scheme)
    if scheme == "vmess":
        return _parse_vmess(text)
    if scheme == "ss":
        return _parse_ss(text)

    parsed = urlsplit(text)
    host = parsed.hostname
    port = parsed.port
    if not host or not port or not (1 <= port <= 65535):
        raise ValueError("Invalid server host or port")
    params = _parse_query(parsed.query)
    transport = (params.get("type") or params.get("net") or "tcp").lower()
    if transport == "splithttp":
        transport = "xhttp"
    security = (params.get("security") or ("tls" if scheme in ("trojan", "hysteria2", "hy2", "tuic") else "none")).lower()
    info = {
        "scheme": "hysteria2" if scheme == "hy2" else scheme,
        "host": host,
        "port": int(port),
        "user": unquote(parsed.username or ""),
        "password": unquote(parsed.password or ""),
        "name": unquote(parsed.fragment or ""),
        "transport": transport,
        "security": security,
        "sni": params.get("sni") or params.get("peer") or "",
        "fp": params.get("fp") or "",
        "alpn": _split_csv(params.get("alpn")),
        "insecure": _bool_param(params, "allowInsecure", "insecure"),
        "pbk": params.get("pbk") or "",
        "sid": params.get("sid") or "",
        "spx": params.get("spx") or "",
        "pqv": params.get("pqv") or "",
        "flow": params.get("flow") or "",
        "encryption": params.get("encryption") or "none",
        "path": params.get("path") or "/",
        "host_header": params.get("host") or "",
        "mode": params.get("mode") or "auto",
        "extra": params.get("extra") or "",
        "service_name": params.get("serviceName") or "",
        "authority": params.get("authority") or "",
        "header_type": params.get("headerType") or "none",
        "obfs": params.get("obfs") or "",
        "obfs_password": params.get("obfs-password") or "",
        "up_mbps": params.get("upmbps") or "",
        "down_mbps": params.get("downmbps") or "",
        "congestion_control": params.get("congestion_control") or "bbr",
        "udp_relay_mode": params.get("udp_relay_mode") or "native",
        "disable_sni": _bool_param(params, "disable_sni"),
    }
    if info["scheme"] == "vless" and not info["user"]:
        raise ValueError("VLESS URI missing UUID")
    if info["scheme"] == "trojan" and not info["user"]:
        raise ValueError("Trojan URI missing password")
    parts = [info["scheme"].upper(), info["transport"].upper()]
    if info["security"] != "none":
        parts.append(info["security"].capitalize())
    info["summary"] = " · ".join(parts)
    return info


def _parse_vmess(text):
    body = text.split("://", 1)[1].split("#", 1)[0].strip()
    try:
        payload = json.loads(_b64_decode(body).decode("utf-8"))
    except Exception as exc:
        raise ValueError("Invalid VMess payload") from exc
    if not isinstance(payload, dict):
        raise ValueError("Invalid VMess object")
    host = str(payload.get("add") or "").strip()
    try:
        port = int(payload.get("port"))
    except (TypeError, ValueError) as exc:
        raise ValueError("Invalid VMess port") from exc
    uuid = str(payload.get("id") or "").strip()
    if not host or not uuid or not (1 <= port <= 65535):
        raise ValueError("Incomplete VMess link")
    transport = str(payload.get("net") or "tcp").lower()
    if transport == "splithttp":
        transport = "xhttp"
    security = "tls" if str(payload.get("tls") or "").lower() == "tls" else "none"
    info = {
        "scheme": "vmess",
        "host": host,
        "port": port,
        "user": uuid,
        "password": "",
        "alter_id": int(payload.get("aid") or 0),
        "cipher": str(payload.get("scy") or "auto"),
        "name": str(payload.get("ps") or ""),
        "transport": transport,
        "security": security,
        "sni": str(payload.get("sni") or payload.get("host") or ""),
        "fp": str(payload.get("fp") or ""),
        "alpn": _split_csv(payload.get("alpn")),
        "insecure": boolean(payload.get("insecure")),
        "path": str(payload.get("path") or "/"),
        "host_header": str(payload.get("host") or ""),
        "mode": str(payload.get("type") or "none"),
        "service_name": str(payload.get("path") or ""),
        "authority": "",
        "extra": "",
        "header_type": str(payload.get("type") or "none"),
    }
    info["summary"] = " · ".join(p for p in ("VMESS", transport.upper(), "TLS" if security == "tls" else "") if p)
    return info


def _parse_ss(text):
    parsed = urlsplit(text)
    if parsed.hostname and parsed.port:
        userinfo = unquote(parsed.username or "")
        if parsed.password is not None:
            userinfo += ":" + unquote(parsed.password)
        if ":" not in userinfo:
            userinfo = _b64_decode(userinfo).decode("utf-8")
        method, password = userinfo.split(":", 1)
        host, port = parsed.hostname, int(parsed.port)
    else:
        body = text.split("://", 1)[1].split("#", 1)[0].split("?", 1)[0]
        decoded = _b64_decode(body).decode("utf-8")
        creds, server = decoded.rsplit("@", 1)
        method, password = creds.split(":", 1)
        host, raw_port = server.rsplit(":", 1)
        host = host.strip("[]")
        port = int(raw_port)
    if not host or not method or not (1 <= port <= 65535):
        raise ValueError("Invalid Shadowsocks URI")
    return {
        "scheme": "ss",
        "host": host,
        "port": port,
        "method": method,
        "password": password,
        "name": unquote(parsed.fragment or ""),
        "transport": "tcp",
        "security": "none",
        "summary": "SHADOWSOCKS · " + method,
    }


def _xray_stream_settings(info):
    transport = info.get("transport") or "tcp"
    security = info.get("security") or "none"
    stream = {"network": transport, "security": security}
    if security == "tls":
        tls = {"allowInsecure": bool(info.get("insecure"))}
        if info.get("sni"):
            tls["serverName"] = info["sni"]
        if info.get("alpn"):
            tls["alpn"] = info["alpn"]
        if info.get("fp"):
            tls["fingerprint"] = info["fp"]
        stream["tlsSettings"] = tls
    elif security == "reality":
        reality = {
            "show": False,
            "fingerprint": info.get("fp") or "chrome",
            "serverName": info.get("sni") or "",
            "publicKey": info.get("pbk") or "",
            "shortId": info.get("sid") or "",
            "spiderX": info.get("spx") or "/",
        }
        if info.get("pqv"):
            reality["mldsa65Verify"] = info["pqv"]
        stream["realitySettings"] = reality

    host_header = info.get("host_header") or ""
    path = info.get("path") or "/"
    if transport == "ws":
        ws = {"path": path}
        if host_header:
            ws["host"] = host_header
        stream["wsSettings"] = ws
    elif transport == "httpupgrade":
        hu = {"path": path}
        if host_header:
            hu["host"] = host_header
        stream["httpupgradeSettings"] = hu
    elif transport == "xhttp":
        xhttp = {"path": path, "mode": info.get("mode") or "auto"}
        if host_header:
            xhttp["host"] = host_header
        if info.get("extra"):
            try:
                extra = json.loads(info["extra"])
                if isinstance(extra, dict):
                    xhttp["extra"] = extra
            except ValueError as exc:
                raise ValueError("Invalid XHTTP extra JSON") from exc
        stream["xhttpSettings"] = xhttp
    elif transport == "grpc":
        grpc = {"serviceName": info.get("service_name") or ""}
        if info.get("mode") == "multi":
            grpc["multiMode"] = True
        if info.get("authority"):
            grpc["authority"] = info["authority"]
        stream["grpcSettings"] = grpc
    elif transport == "tcp" and info.get("header_type") == "http":
        stream["tcpSettings"] = {
            "header": {
                "type": "http",
                "request": {
                    "path": [path],
                    "headers": {"Host": [host_header]} if host_header else {},
                },
            }
        }
    return stream


def _xray_outbound(info):
    scheme = info["scheme"]
    if scheme in ("hysteria2", "tuic"):
        raise ValueError(scheme + " requires sing-box")
    if scheme == "vless":
        user = {"id": info["user"], "encryption": info.get("encryption") or "none"}
        if info.get("flow"):
            user["flow"] = info["flow"]
        outbound = {
            "tag": "proxy",
            "protocol": "vless",
            "settings": {"vnext": [{"address": info["host"], "port": info["port"], "users": [user]}]},
        }
    elif scheme == "vmess":
        outbound = {
            "tag": "proxy",
            "protocol": "vmess",
            "settings": {
                "vnext": [{
                    "address": info["host"],
                    "port": info["port"],
                    "users": [{
                        "id": info["user"],
                        "alterId": int(info.get("alter_id") or 0),
                        "security": info.get("cipher") or "auto",
                    }],
                }]
            },
        }
    elif scheme == "trojan":
        outbound = {
            "tag": "proxy",
            "protocol": "trojan",
            "settings": {"servers": [{"address": info["host"], "port": info["port"], "password": info["user"]}]},
        }
    elif scheme == "ss":
        outbound = {
            "tag": "proxy",
            "protocol": "shadowsocks",
            "settings": {
                "servers": [{
                    "address": info["host"],
                    "port": info["port"],
                    "method": info["method"],
                    "password": info["password"],
                }]
            },
        }
    else:
        raise ValueError("Unsupported Xray scheme: " + scheme)
    outbound["streamSettings"] = _xray_stream_settings(info)
    return outbound


def _raw_config(text):
    try:
        config = json.loads(text)
    except (ValueError, RecursionError) as exc:
        raise ValueError("Invalid proxy JSON") from exc
    if not isinstance(config, dict) or not config.get("outbounds"):
        raise ValueError("Missing outbounds")
    for field in ("inbounds", "outbounds"):
        rows = config.get(field, [])
        if not isinstance(rows, list) or not all(isinstance(row, dict) for row in rows):
            raise ValueError("Invalid " + field)
    return config


def build_xray_config(settings, socks_port):
    socks_inbound = {
        "tag": "yucha-socks-in",
        "listen": "127.0.0.1",
        "port": int(socks_port),
        "protocol": "socks",
        "settings": {"udp": True},
    }
    raw_json = str(settings.get("rawConfig") or "").strip()
    if raw_json:
        config = _raw_config(raw_json)
        inbounds = [
            item for item in (config.get("inbounds") or [])
            if isinstance(item, dict) and item.get("protocol") != "socks"
        ]
        inbounds.insert(0, socks_inbound)
        config["inbounds"] = inbounds
        return config

    info = parse_proxy_link(settings.get("link") or "")
    return {
        "log": {"loglevel": "warning"},
        "inbounds": [socks_inbound],
        "outbounds": [
            _xray_outbound(info),
            {"tag": "direct", "protocol": "freedom"},
            {"tag": "block", "protocol": "blackhole"},
        ],
    }


def _singbox_tls(info):
    security = info.get("security") or "none"
    if security == "none":
        return None
    tls = {
        "enabled": True,
        "insecure": bool(info.get("insecure")),
    }
    if info.get("sni"):
        tls["server_name"] = info["sni"]
    if info.get("alpn"):
        tls["alpn"] = info["alpn"]
    if info.get("fp"):
        tls["utls"] = {"enabled": True, "fingerprint": info["fp"]}
    if security == "reality":
        tls["reality"] = {
            "enabled": True,
            "public_key": info.get("pbk") or "",
            "short_id": info.get("sid") or "",
        }
    return tls


def _singbox_transport(info):
    transport = info.get("transport") or "tcp"
    if transport == "xhttp":
        raise ValueError("XHTTP transport requires Xray")
    if transport == "tcp":
        return None
    if transport == "ws":
        data = {"type": "ws", "path": info.get("path") or "/"}
        if info.get("host_header"):
            data["headers"] = {"Host": info["host_header"]}
        return data
    if transport == "httpupgrade":
        data = {"type": "httpupgrade", "path": info.get("path") or "/"}
        if info.get("host_header"):
            data["host"] = info["host_header"]
        return data
    if transport == "grpc":
        return {"type": "grpc", "service_name": info.get("service_name") or ""}
    if transport == "quic":
        return {"type": "quic"}
    return None


def _singbox_outbound(info):
    scheme = info["scheme"]
    outbound = {"tag": "proxy", "server": info["host"], "server_port": info["port"]}
    if scheme == "vless":
        outbound["type"] = "vless"
        outbound["uuid"] = info["user"]
        if info.get("flow"):
            outbound["flow"] = info["flow"]
    elif scheme == "vmess":
        outbound.update({
            "type": "vmess",
            "uuid": info["user"],
            "alter_id": int(info.get("alter_id") or 0),
            "security": info.get("cipher") or "auto",
        })
    elif scheme == "trojan":
        outbound.update({"type": "trojan", "password": info["user"]})
    elif scheme == "ss":
        outbound.update({"type": "shadowsocks", "method": info["method"], "password": info["password"]})
    elif scheme == "hysteria2":
        outbound.update({"type": "hysteria2", "password": info["user"]})
        if info.get("obfs"):
            outbound["obfs"] = {"type": info["obfs"], "password": info.get("obfs_password") or ""}
        if str(info.get("up_mbps") or "").isdigit():
            outbound["up_mbps"] = int(info["up_mbps"])
        if str(info.get("down_mbps") or "").isdigit():
            outbound["down_mbps"] = int(info["down_mbps"])
    elif scheme == "tuic":
        outbound.update({
            "type": "tuic",
            "uuid": info["user"],
            "password": info.get("password") or "",
            "congestion_control": info.get("congestion_control") or "bbr",
            "udp_relay_mode": info.get("udp_relay_mode") or "native",
        })
    else:
        raise ValueError("Unsupported sing-box scheme: " + scheme)
    tls = _singbox_tls(info)
    if tls is not None:
        outbound["tls"] = tls
    transport = _singbox_transport(info)
    if transport is not None:
        outbound["transport"] = transport
    return outbound


def build_singbox_config(settings, socks_port):
    socks_inbound = {
        "type": "socks",
        "tag": "yucha-socks-in",
        "listen": "127.0.0.1",
        "listen_port": int(socks_port),
    }
    raw_json = str(settings.get("rawConfig") or "").strip()
    if raw_json:
        config = _raw_config(raw_json)
        inbounds = [
            item for item in (config.get("inbounds") or [])
            if isinstance(item, dict) and item.get("type") not in ("socks", "mixed")
        ]
        inbounds.insert(0, socks_inbound)
        config["inbounds"] = inbounds
        return config

    info = parse_proxy_link(settings.get("link") or "")
    return {
        "log": {"level": "warn"},
        "inbounds": [socks_inbound],
        "outbounds": [
            _singbox_outbound(info),
            {"type": "direct", "tag": "direct"},
        ],
    }


def find_core(kind, custom_path=""):
    custom = str(custom_path or "").strip()
    if custom:
        candidate = Path(custom)
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
        return ""
    name = "xray" if kind == "xray" else "sing-box"
    local = cores_dir() / name
    if local.is_file() and os.access(local, os.X_OK):
        return str(local)
    candidates = ("xray", "xray-core") if kind == "xray" else ("sing-box",)
    for cmd in candidates:
        found = shutil.which(cmd)
        if found:
            return found
    return ""


def _arch_tag():
    machine = platform.machine().lower()
    if machine in ("x86_64", "amd64"):
        return "amd64"
    if machine in ("aarch64", "arm64"):
        return "arm64"
    raise RuntimeError("Unsupported CPU architecture: " + machine)


def _fetch_bytes(url, timeout=30):
    req = urllib.request.Request(url, headers={"User-Agent": "yucha"})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def _parse_dgst_sha256(text):
    for line in str(text).splitlines():
        low = line.lower()
        if "sha2-256" in low or "sha256" in low:
            parts = line.replace("=", " ").split()
            for token in reversed(parts):
                if len(token) == 64 and all(c in "0123456789abcdefABCDEF" for c in token):
                    return token.lower()
    return ""


def download_core(kind):
    """Download and verify the latest Xray-core or sing-box binary into user data."""
    arch = _arch_tag()
    repo = "XTLS/Xray-core" if kind == "xray" else "SagerNet/sing-box"
    release = json.loads(_fetch_bytes(f"https://api.github.com/repos/{repo}/releases/latest").decode("utf-8"))
    assets = release.get("assets") or []
    if kind == "xray":
        asset_name = "Xray-linux-64.zip" if arch == "amd64" else "Xray-linux-arm64-v8a.zip"
        asset = next((item for item in assets if item.get("name") == asset_name), None)
        if asset is None:
            raise RuntimeError("Release asset missing: " + asset_name)
        dgst = next((item for item in assets if item.get("name") == asset_name + ".dgst"), None)
        expected_sha = ""
        if dgst is not None:
            expected_sha = _parse_dgst_sha256(_fetch_bytes(dgst["browser_download_url"]).decode("utf-8", "replace"))
        if not expected_sha:
            digest = str(asset.get("digest") or "")
            if digest.startswith("sha256:"):
                expected_sha = digest.split(":", 1)[1].lower()
        if not expected_sha:
            raise RuntimeError("Missing SHA-256 verification metadata for " + asset_name)
        archive_bytes = _fetch_bytes(asset["browser_download_url"], timeout=120)
        if hashlib.sha256(archive_bytes).hexdigest() != expected_sha:
            raise RuntimeError("SHA-256 mismatch for " + asset_name)
        dest_dir = cores_dir()
        with tempfile.TemporaryDirectory(dir=dest_dir) as tmp:
            arc = Path(tmp) / asset_name
            arc.write_bytes(archive_bytes)
            with zipfile.ZipFile(arc) as zf:
                member = next((m for m in zf.namelist() if Path(m).name == "xray"), None)
                if member is None:
                    raise RuntimeError("xray executable missing in archive")
                out = Path(tmp) / "xray"
                out.write_bytes(zf.read(member))
                os.chmod(out, 0o755)
                os.replace(out, dest_dir / "xray")
                for dat in ("geoip.dat", "geosite.dat"):
                    found = next((m for m in zf.namelist() if Path(m).name == dat), None)
                    if found:
                        dat_tmp = Path(tmp) / dat
                        dat_tmp.write_bytes(zf.read(found))
                        os.replace(dat_tmp, dest_dir / dat)
        return str(dest_dir / "xray")

    prefix = f"sing-box-{str(release.get('tag_name') or '').lstrip('v')}-linux-{arch}.tar.gz"
    asset = next((item for item in assets if item.get("name") == prefix), None)
    if asset is None:
        asset = next(
            (item for item in assets if f"-linux-{arch}.tar.gz" in str(item.get("name") or "")),
            None,
        )
    if asset is None:
        raise RuntimeError("sing-box Linux archive not found")
    expected_sha = ""
    digest = str(asset.get("digest") or "")
    if digest.startswith("sha256:"):
        expected_sha = digest.split(":", 1)[1].lower()
    if not expected_sha:
        raise RuntimeError("Missing SHA-256 verification metadata for " + asset["name"])
    archive_bytes = _fetch_bytes(asset["browser_download_url"], timeout=120)
    if hashlib.sha256(archive_bytes).hexdigest() != expected_sha:
        raise RuntimeError("SHA-256 mismatch for " + asset["name"])
    dest_dir = cores_dir()
    with tempfile.TemporaryDirectory(dir=dest_dir) as tmp:
        arc = Path(tmp) / asset["name"]
        arc.write_bytes(archive_bytes)
        with tarfile.open(arc, "r:gz") as tf:
            member = next((m for m in tf.getmembers() if m.isfile() and Path(m.name).name == "sing-box"), None)
            if member is None:
                raise RuntimeError("sing-box executable missing in archive")
            out = Path(tmp) / "sing-box"
            out.write_bytes(tf.extractfile(member).read())
            os.chmod(out, 0o755)
            os.replace(out, dest_dir / "sing-box")
    return str(dest_dir / "sing-box")


def _free_local_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def proxy_authorization(user, password):
    if not user and not password:
        return b""
    credentials = base64.b64encode(f"{user}:{password}".encode())
    return b"Proxy-Authorization: Basic " + credentials + b"\r\n"


def _probe_proxy_port(proxy_url, timeout=2.0):
    parts = urlsplit(proxy_url)
    host = parts.hostname
    if not host or not parts.port:
        return False
    user = unquote(parts.username or "")
    password = unquote(parts.password or "")
    with socket.create_connection((host, parts.port), timeout=timeout) as raw:
        sock = ssl.create_default_context().wrap_socket(raw, server_hostname=host) if parts.scheme == "https" else raw
        with sock, sock.makefile("rb") as reader:
            if parts.scheme.startswith("socks5"):
                method = b"\x02" if user or password else b"\x00"
                sock.sendall(b"\x05\x01" + method)
                if reader.read(2) != b"\x05" + method:
                    return False
                if method == b"\x00":
                    return True
                login, secret = user.encode(), password.encode()
                if not (0 < len(login) <= 255 and 0 < len(secret) <= 255):
                    return False
                sock.sendall(b"\x01" + bytes([len(login)]) + login + bytes([len(secret)]) + secret)
                return reader.read(2) == b"\x01\x00"
            # Verify CONNECT support and credentials without sending account data.
            sock.sendall(b"CONNECT www.youtube.com:443 HTTP/1.1\r\nHost: www.youtube.com:443\r\n"
                         + proxy_authorization(user, password) + b"\r\n")
            status = reader.readline(4096).split()
            return len(status) >= 2 and status[0].startswith(b"HTTP/") and status[1] == b"200"


def validate_proxy_settings(settings):
    if not settings["enabled"]:
        return
    mode = settings["mode"]
    if mode == "manual":
        _normalize_manual_url(settings["manualUrl"])
    else:
        builder = build_xray_config if mode == "xray" else build_singbox_config
        builder(settings, 1080)


def _drain_stderr(pipe, tail):
    with pipe:
        while block := pipe.read1(4096):
            tail[:] = (tail + block)[-512:]


class ProxyManager(object):
    """Manage local Xray/sing-box process or manual proxy health and URLs."""

    def __init__(self, on_change=None):
        self._lock = threading.Lock()
        self._on_change = on_change
        self.settings = load_proxy_settings()
        self._proc = None
        self._state = "off"
        self._error = ""
        self._active_url = ""
        self._config_path = runtime_dir() / "proxy-config.json"
        self._stop_event = threading.Event()
        self._monitor = None
        self._generation = 0
        atexit.register(self.stop)

    def set_callback(self, callback):
        self._on_change = callback

    def status(self):
        with self._lock:
            return self._state, self._error, self._active_url

    def active_url(self):
        with self._lock:
            return self._active_url if self._state in ("connecting", "connected") else ""

    def effective_url(self):
        # Empty string means direct. None explicitly blocks this route.
        with self._lock:
            if self.settings["enabled"]:
                return self._active_url or None
        return detect_system_proxy()

    def syncplay_proxy(self):
        with self._lock:
            if not self.settings.get("enabled") or not self.settings.get("routeSyncplay"):
                return None
            url = self._active_url if self._state in ("connecting", "connected") else ""
        if not url:
            return False
        parts = urlsplit(url)
        scheme = "socks5" if parts.scheme.startswith("socks5") else parts.scheme
        return (scheme, parts.hostname, parts.port,
                unquote(parts.username or ""), unquote(parts.password or ""))

    def apply(self, new_settings):
        cleaned = normalize_proxy_settings(new_settings)
        try:
            validate_proxy_settings(cleaned)
        except (ValueError, TypeError, OverflowError, RecursionError):
            if cleaned == self.settings:
                self._set_state("failed", tr_error(175), "", self._generation)
            return False
        save_proxy_settings(cleaned)
        self.stop()
        with self._lock:
            self.settings = cleaned
            self._generation += 1
            gen = self._generation
        if not cleaned["enabled"]:
            self._set_state("off", "", "", gen)
            return
        mode = cleaned["mode"]
        if mode == "manual":
            try:
                url = _normalize_manual_url(cleaned["manualUrl"])
            except ValueError:
                self._set_state("failed", tr_error(175), "", gen)
                return
            self._set_state("connecting", tr(191), url, gen)
            self._start_monitor(gen, url, proc=None)
            return

        binary = find_core(mode, cleaned.get("binaryPath"))
        if not binary:
            self._set_state("failed", tr_error(174), "", gen)
            return
        port = _free_local_port()
        try:
            config = build_xray_config(cleaned, port) if mode == "xray" else build_singbox_config(cleaned, port)
        except ValueError:
            self._set_state("failed", tr_error(175), "", gen)
            return
        tmp = None
        try:
            with tempfile.NamedTemporaryFile(
                mode="w", encoding="utf-8", dir=self._config_path.parent, prefix=".proxy-cfg-", delete=False
            ) as handle:
                tmp = handle.name
                json.dump(config, handle, indent=2)
            os.chmod(tmp, 0o600)
            os.replace(tmp, self._config_path)
            tmp = None
        except OSError as exc:
            self._set_state("failed", tr_error(177, str(exc)), "", gen)
            return
        finally:
            if tmp is not None:
                Path(tmp).unlink(missing_ok=True)

        cmd = [binary, "run", "-c", str(self._config_path)]
        env = os.environ.copy()
        if mode == "xray":
            env.setdefault("XRAY_LOCATION_ASSET", str(cores_dir()))
        try:
            proc = subprocess.Popen(
                cmd,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                env=env,
            )
        except OSError as exc:
            self._set_state("failed", tr_error(177, str(exc)), "", gen)
            return
        url = f"socks5h://127.0.0.1:{port}"
        with self._lock:
            self._proc = proc
        self._set_state("connecting", tr(191), url, gen)
        tail = bytearray()
        threading.Thread(target=_drain_stderr, args=(proc.stderr, tail),
                         name="yucha-proxy-stderr", daemon=True).start()
        self._start_monitor(gen, url, proc=proc, tail=tail)

    def start_if_enabled(self):
        if self.settings.get("enabled"):
            self.apply(self.settings)

    def _set_state(self, state, text, url, gen):
        with self._lock:
            if gen != self._generation:
                return
            self._state = state
            self._error = text
            self._active_url = url
        diag.log("proxy", "state changed", state=state, mode=self.settings.get("mode"), url=sanitize_url(url) or "none", err=text if state == "failed" else "")
        cb = self._on_change
        if cb is not None:
            try:
                cb(state, text)
            except Exception:
                pass

    def _start_monitor(self, gen, url, proc, tail=None):
        self._stop_event.clear()
        worker = threading.Thread(
            target=self._watch,
            args=(gen, url, proc, tail),
            name="yucha-proxy-watch",
            daemon=True,
        )
        self._monitor = worker
        worker.start()

    def _watch(self, gen, url, proc, tail):
        deadline = time.monotonic() + 8.0
        while not self._stop_event.is_set():
            with self._lock:
                if gen != self._generation:
                    return
            if proc is not None and proc.poll() is not None:
                err = " ".join(bytes(tail).decode("utf-8", "replace").split())
                self._set_state("failed", tr_error(177, err or f"exit {proc.returncode}"), "", gen)
                return
            try:
                if _probe_proxy_port(url, timeout=1.0):
                    self._set_state("connected", tr(190), url, gen)
                    break
            except OSError:
                pass
            if time.monotonic() >= deadline:
                self._set_state("failed", tr_error(177, "timeout"), "", gen)
                return
            self._stop_event.wait(0.2)

        # A manual HTTP probe opens a real CONNECT tunnel, so probe it less often.
        interval = 60.0 if url.startswith(("http://", "https://")) else 3.0
        while not self._stop_event.wait(interval):
            with self._lock:
                if gen != self._generation:
                    return
                current_state = self._state
            if proc is not None and proc.poll() is not None:
                self._set_state("failed", tr_error(177, f"exit {proc.returncode}"), "", gen)
                return
            try:
                ok = _probe_proxy_port(url, timeout=1.5)
            except OSError:
                ok = False
            if ok and current_state != "connected":
                self._set_state("connected", tr(190), url, gen)
            elif not ok:
                self._set_state("failed", tr_error(177, "unreachable"), "", gen)
                if proc is not None:
                    return

    def stop(self):
        self._stop_event.set()
        with self._lock:
            self._generation += 1
            proc, self._proc = self._proc, None
            self._active_url = ""
            self._state = "off"
            self._error = ""
        if proc is not None:
            try:
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=2)
            except Exception:
                try:
                    proc.kill()
                except Exception:
                    pass
        try:
            self._config_path.unlink(missing_ok=True)
        except OSError:
            pass
