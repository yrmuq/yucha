# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Start mpv immediately, and open the Syncplay connection on demand.

SyncplayClient.start() also calls reactor.run(). yucha runs the reactor
itself and only copies the network half, so a failed login does not close
the window.
"""

import hashlib
import os
import shutil
import struct
from pathlib import Path

from twisted.application.internet import ClientService
from twisted.internet import reactor
from twisted.internet.defer import CancelledError, Deferred
from twisted.internet.endpoints import HostnameEndpoint, wrapClientTLS
from twisted.internet.interfaces import IStreamClientEndpoint
from twisted.internet.protocol import Factory, Protocol
from zope.interface import implementer

from syncplay import constants
from syncplay.client import SSL_CERT_FILE, SyncClientFactory, SyncplayClient
from syncplay.messages import getMessage, setLanguage
from syncplay.players.mpv import MpvPlayer
from yucha.configstore import port_number
from yucha.i18n import tr_error
from yucha.proxy import proxy_authorization
from yucha.youtube import video_url


ROOT = Path(__file__).resolve().parents[1]


def _defaults():
    return {
        "host": None,
        "port": constants.DEFAULT_PORT,
        "name": None,
        "debug": False,
        "forceGuiPrompt": False,
        "noGui": True,
        "noStore": True,
        "room": "",
        "roomList": [],
        "password": None,
        "playerPath": None,
        "perPlayerArguments": None,
        "mediaSearchDirectories": None,
        "sharedPlaylistEnabled": True,
        "loopAtEndOfPlaylist": False,
        "loopSingleFiles": False,
        "onlySwitchToTrustedDomains": True,
        "autosaveJoinsToList": False,
        "trustedDomains": constants.DEFAULT_TRUSTED_DOMAINS,
        "file": None,
        "playerArgs": [],
        "playerClass": MpvPlayer,
        "slowdownThreshold": constants.DEFAULT_SLOWDOWN_KICKIN_THRESHOLD,
        "rewindThreshold": constants.DEFAULT_REWIND_THRESHOLD,
        "fastforwardThreshold": constants.DEFAULT_FASTFORWARD_THRESHOLD,
        "rewindOnDesync": True,
        "slowOnDesync": True,
        "fastforwardOnDesync": True,
        "dontSlowDownWithMe": False,
        "folderSearchFirstFileTimeout": constants.FOLDER_SEARCH_FIRST_FILE_TIMEOUT,
        "folderSearchTimeout": constants.FOLDER_SEARCH_TIMEOUT,
        "folderSearchDoubleCheckInterval": constants.FOLDER_SEARCH_DOUBLE_CHECK_INTERVAL,
        "folderSearchWarningThreshold": constants.FOLDER_SEARCH_WARNING_THRESHOLD,
        "filenamePrivacyMode": constants.PRIVACY_SENDRAW_MODE,
        "filesizePrivacyMode": constants.PRIVACY_SENDRAW_MODE,
        "pauseOnLeave": True,
        "readyAtStart": False,
        "unpauseAction": constants.UNPAUSE_IFOTHERSREADY_MODE,
        "autoplayInitialState": None,
        "autoplayMinUsers": -1,
        "autoplayRequireSameFilenames": True,
        "clearGUIData": False,
        "language": "en",
        "checkForUpdatesAutomatically": False,
        "lastCheckedForUpdates": "",
        "resetConfig": False,
        "watchedSubfolder": "Watched",
        "watchedSubfolderAutocreate": False,
        "watchedAutoMove": False,
        "watchedHistoryEnabled": False,
        "autoRemoveWatchedFromPlaylist": False,
        "configDir": "",
        "showOSD": False,
        "showOSDWarnings": False,
        "showSlowdownOSD": False,
        "showDifferentRoomOSD": False,
        "showSameRoomOSD": False,
        "showNonControllerOSD": False,
        "showContactInfo": False,
        "showDurationNotification": False,
        "showPlaylistSkipWarnings": False,
        "showPlaylistOrderWarnings": False,
        "chatInputEnabled": False,
        "chatInputFontFamily": "sans-serif",
        "chatInputRelativeFontSize": constants.DEFAULT_CHAT_FONT_SIZE,
        "chatInputFontWeight": constants.DEFAULT_CHAT_FONT_WEIGHT,
        "chatInputFontUnderline": False,
        "chatInputFontColor": constants.DEFAULT_CHAT_INPUT_FONT_COLOR,
        "chatInputPosition": constants.INPUT_POSITION_TOP,
        "chatDirectInput": False,
        "chatOutputEnabled": False,
        "chatOutputFontFamily": "sans-serif",
        "chatOutputRelativeFontSize": constants.DEFAULT_CHAT_FONT_SIZE,
        "chatOutputFontWeight": constants.DEFAULT_CHAT_FONT_WEIGHT,
        "chatOutputFontUnderline": False,
        "chatOutputMode": constants.CHATROOM_MODE,
        "chatMaxLines": 7,
        "chatTopMargin": 25,
        "chatLeftMargin": 20,
        "chatBottomMargin": 30,
        "chatMoveOSD": False,
        "chatOSDMargin": 110,
        "notificationTimeout": 3,
        "alertTimeout": 5,
        "chatTimeout": 7,
        "publicServers": [],
        "loadPlaylistFromFile": None,
        "configPath": "",
    }


def mpv_path():
    chosen = os.environ.get("YUCHA_MPV") or shutil.which("mpv")
    if not chosen:
        raise SystemExit(
            "yucha needs an mpv binary on PATH, or YUCHA_MPV=/path/to/mpv.\n"
            "Upstream source is in third_party/mpv (not compiled by this launcher)."
        )
    return chosen


def load_client_tls(host, cert_path):
    try:
        import pem
        from twisted.internet.ssl import Certificate, optionsForClientTLS, trustRootFromCertificates
        certs = pem.parse_file(cert_path)
        trust = trustRootFromCertificates([Certificate.loadPEM(str(cert)) for cert in certs])
        return optionsForClientTLS(hostname=host, trustRoot=trust)
    except Exception:
        return None


class RoomClient(SyncplayClient):
    _youtube_info = ("", "", 0)

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self._base_change_playlist = self.playlist.changePlaylist
        self.playlist.changePlaylist = self._on_playlist_change

    def _on_playlist_change(self, files, username=None, resetIndex=False):
        if username is not None:
            current = getattr(getattr(self, "userlist", None), "currentUser", None)
            me = getattr(current, "username", None)
            urls = [url for url in (video_url(item) for item in (files or [])) if url]
            if urls and (not me or username != me):
                self.playlist._playlist = list(files or [])
                self._event_bridge.emit({
                    "e": "shared-youtube",
                    "url": urls[-1],
                    "user": str(username),
                })
                return
        return self._base_change_playlist(files, username, resetIndex)

    def share_youtube(self, url):
        target = video_url(url)
        if not target or not self._running:
            return False
        if self._protocol and self._protocol.logged and self.sharedPlaylistIsEnabled():
            self._protocol.setPlaylist([target])
            return True
        if self._protocol and self._protocol.logged:
            self.sendChat(target)
            return True
        return False

    def clear_file(self):
        self._youtube_info = ("", "", 0)
        self.userlist.currentUser.file = None
        if self._protocol and self._protocol.logged:
            self._protocol.sendFileSetting({"name": "", "size": 0, "duration": 0})
        self.ui.userListChange()

    def set_youtube_info(self, url, title, height):
        self._youtube_info = (url, title, height)
        file = self.userlist.currentUser.file
        if url and file and video_url(file.get("name")) == url:
            self.sendFile()

    def getSanitizedCurrentUserFile(self):
        file = super().getSanitizedCurrentUserFile()
        url, title, height = self._youtube_info
        if url and file and video_url(file.get("name")) == url:
            file["yucha_youtube"] = {"title": title, "height": height}
        return file


def make_client(ui, store):
    setLanguage("en")
    config = _defaults()
    conn = store.data["connection"]
    config["playerPath"] = mpv_path()
    config["host"] = str(conn.get("host") or "syncplay.pl")
    config["port"] = port_number(conn.get("port")) or constants.DEFAULT_PORT
    config["name"] = str(conn.get("name") or "yucha")
    config["room"] = str(conn.get("room") or config["name"])
    config["password"] = None
    config["playerArgs"] = []
    look = store.data.get("appearance") or {}
    config["pauseOnLeave"] = True
    config["fastforwardOnDesync"] = bool(look.get("fastforwardOnDesync", True))
    config["slowOnDesync"] = bool(look.get("slowOnDesync", True))
    client = RoomClient(MpvPlayer, ui, config)
    client._event_bridge = ui.bridge
    _keep_window_on_login_failure(client)
    return client


def launch_player(client, runtime, socket_path):
    """Attach Syncplay to the engine that is already drawing the picture."""
    os.environ["YUCHA_MPV_SOCKET"] = str(socket_path)
    import syncplay.players.mpv as mpv_player
    from syncplay.vendor.python_mpv_jsonipc.python_mpv_jsonipc import MPV as JsonMPV

    class Attached(JsonMPV):
        def __init__(self, start_mpv=True, ipc_socket=None, mpv_location=None,
                     log_handler=None, loglevel=None, quit_callback=None,
                     env=None, **kwargs):
            super().__init__(
                start_mpv=False,
                ipc_socket=os.environ["YUCHA_MPV_SOCKET"],
                log_handler=log_handler,
                loglevel=loglevel,
                quit_callback=quit_callback,
            )

    mpv_player.MPV = Attached
    client._config["playerArgs"] = []
    player = MpvPlayer.run(
        client,
        client._config["playerPath"],
        "",
        [],
    )
    client._playerClass = None
    return player


def apply_login(client, host, port, name, room, password):
    name = (name or "").strip() or client.getUsername()
    room = (room or "").strip() or name
    client.setUsername(name)
    client.setRoom(room)
    client.defaultRoom = room
    client._config["host"] = host
    client._config["port"] = int(port)
    client._config["name"] = name
    client._config["room"] = room
    client._host = "{}:{}".format(host, int(port))
    if password:
        client._serverPassword = hashlib.md5(password.encode("utf-8")).hexdigest()
    else:
        client._serverPassword = None


def submit_login(client, host, port, name, room, password):
    """Apply the form. Reconnect only when the login itself changed.

    A room change on the same server is a room update. A new host, port,
    username, or password has to open a new connection. mpv stays up either way.
    """
    port = int(port)
    name = (name or "").strip()
    room = (room or "").strip() or name
    new_hash = hashlib.md5(password.encode("utf-8")).hexdigest() if password else None
    same_login = (
        client._running
        and client._config.get("host") == host
        and int(client._config.get("port") or 0) == port
        and client.getUsername() == name
        and client._serverPassword == new_hash
    )
    apply_login(client, host, port, name, room, password)
    if same_login:
        client.setRoom(room)
        client.sendRoom()
        return
    if client._running:
        client.stop(True)
    connect_network(client, host, port)


class _NestedTLSTransport:
    """Let Syncplay start its own TLS session inside an HTTPS CONNECT tunnel."""

    def __init__(self, tunnel):
        self._tunnel = tunnel
        self._transport = tunnel.transport

    def __getattr__(self, name):
        return getattr(self._transport, name)

    def startTLS(self, contextFactory, normal=True):
        from twisted.protocols.tls import TLSMemoryBIOFactory, TLSMemoryBIOProtocol

        factory = TLSMemoryBIOFactory(contextFactory, normal, Factory())
        inner = TLSMemoryBIOProtocol(factory, self._tunnel._inner, _connectWrapped=False)
        self._tunnel._inner = inner
        self._transport = inner
        inner.makeConnection(self._tunnel.transport)


@implementer(IStreamClientEndpoint)
class ProxyEndpoint(object):
    """Twisted stream endpoint tunneling TCP (and subsequent STARTTLS) over SOCKS5 or HTTP CONNECT."""

    def __init__(self, reactor_obj, scheme, proxy_host, proxy_port, target_host, target_port,
                 username="", password=""):
        self._reactor = reactor_obj
        self._scheme = scheme
        self._proxy_host = proxy_host
        self._proxy_port = int(proxy_port)
        self._target_host = target_host
        self._target_port = int(target_port)
        self._username = username
        self._password = password

    def connect(self, protocolFactory):
        outer = self
        tunnel = None
        pending = None

        def cancel(_):
            if tunnel is not None:
                tunnel.transport.abortConnection()
            elif pending is not None:
                pending.cancel()

        result = Deferred(cancel)
        result.addTimeout(12, self._reactor)

        class TunnelProtocol(Protocol):
            def __init__(self):
                self._buf = b""
                self._stage = "init"
                self._inner = None

            def connectionMade(self):
                nonlocal tunnel
                tunnel = self
                if result.called:
                    self.transport.abortConnection()
                    return
                if outer._scheme == "socks5":
                    self._stage = "socks_auth"
                    self._method = 2 if outer._username or outer._password else 0
                    self.transport.write(bytes([5, 1, self._method]))
                else:
                    self._stage = "http"
                    host = outer._target_host
                    host = f"[{host}]" if ":" in host else host
                    target = host.encode("idna") + f":{outer._target_port}".encode()
                    auth = proxy_authorization(outer._username, outer._password)
                    self.transport.write(b"CONNECT " + target + b" HTTP/1.1\r\nHost: "
                                         + target + b"\r\n" + auth + b"\r\n")

            def _complete(self, leftover=b""):
                proto = protocolFactory.buildProtocol(self.transport.getPeer())
                if proto is None:
                    self.transport.loseConnection()
                    if not result.called:
                        result.errback(RuntimeError("Protocol factory refused connection"))
                    return
                self._inner = proto
                if outer._scheme == "https":
                    proto.makeConnection(_NestedTLSTransport(self))
                else:
                    self.transport.protocol = proto
                    proto.makeConnection(self.transport)
                if not result.called:
                    result.callback(proto)
                if leftover:
                    proto.dataReceived(leftover)

            def _fail(self, reason):
                self.transport.loseConnection()
                if not result.called:
                    result.errback(RuntimeError(reason))

            def dataReceived(self, data):
                if self._inner is not None:
                    self._inner.dataReceived(data)
                    return
                if result.called:
                    return
                self._buf += data
                if self._stage == "socks_auth":
                    if len(self._buf) < 2:
                        return
                    ver, method = self._buf[0], self._buf[1]
                    self._buf = self._buf[2:]
                    if ver != 5 or method != self._method:
                        self._fail("SOCKS5 auth failed")
                        return
                    if method == 2:
                        user, password = outer._username.encode(), outer._password.encode()
                        if not (0 < len(user) <= 255 and 0 < len(password) <= 255):
                            self._fail("Invalid SOCKS5 credentials")
                            return
                        self._stage = "socks_password"
                        self.transport.write(b"\x01" + bytes([len(user)]) + user
                                             + bytes([len(password)]) + password)
                        return
                    self._stage = "socks_target"
                if self._stage == "socks_password":
                    if len(self._buf) < 2:
                        return
                    if self._buf[:2] != b"\x01\x00":
                        self._fail("SOCKS5 login failed")
                        return
                    self._buf = self._buf[2:]
                    self._stage = "socks_target"
                if self._stage == "socks_target":
                    host_bytes = outer._target_host.encode("idna")
                    if len(host_bytes) > 255:
                        self._fail("Target hostname too long")
                        return
                    self._stage = "socks_conn"
                    req = b"\x05\x01\x00\x03" + bytes([len(host_bytes)]) + host_bytes + struct.pack("!H", outer._target_port)
                    self.transport.write(req)
                    if self._buf:
                        self._handle_socks_reply()
                elif self._stage == "socks_conn":
                    self._handle_socks_reply()
                elif self._stage == "http":
                    idx = self._buf.find(b"\r\n\r\n")
                    if idx < 0:
                        if len(self._buf) > 65536:
                            self._fail("Invalid HTTP proxy response")
                        return
                    head = self._buf[:idx].decode("latin1", "replace")
                    leftover = self._buf[idx + 4:]
                    self._buf = b""
                    status_line = head.splitlines()[0] if head else ""
                    if not status_line.startswith("HTTP/") or status_line.split()[1:2] != ["200"]:
                        self._fail("HTTP proxy CONNECT failed: " + status_line)
                        return
                    self._complete(leftover)

            def _handle_socks_reply(self):
                if len(self._buf) < 4:
                    return
                ver, rep, _rsv, atyp = self._buf[:4]
                if ver != 5 or rep != 0:
                    self._fail(f"SOCKS5 connect rejected ({rep})")
                    return
                if atyp == 1:
                    need = 4 + 4 + 2
                elif atyp == 3:
                    if len(self._buf) < 5:
                        return
                    need = 4 + 1 + self._buf[4] + 2
                elif atyp == 4:
                    need = 4 + 16 + 2
                else:
                    self._fail("Invalid SOCKS5 address type")
                    return
                if len(self._buf) < need:
                    return
                leftover = self._buf[need:]
                self._buf = b""
                self._complete(leftover)

            def connectionLost(self, reason):
                if self._inner is not None:
                    self._inner.connectionLost(reason)
                elif not result.called:
                    result.errback(reason)

        factory = Factory.forProtocol(TunnelProtocol)
        endpoint = HostnameEndpoint(self._reactor, self._proxy_host, self._proxy_port)
        if self._scheme == "https":
            from twisted.internet.ssl import optionsForClientTLS
            endpoint = wrapClientTLS(optionsForClientTLS(self._proxy_host), endpoint)
        pending = endpoint.connect(factory)
        pending.addErrback(lambda f: result.errback(f) if not result.called else None)
        return result


def connect_network(client, host, port):
    if client._running:
        client.setRoom(client._config["room"])
        client.sendRoom()
        return
    client._running = True
    client.protocolFactory = SyncClientFactory(client)
    if "[" in host:
        host = host.strip("[]")
    port = int(port)
    proxy = getattr(client, "_proxy_spec", None)
    if proxy is False:
        client._running = False
        client.ui.showErrorMessage(tr_error(177, "unreachable"), True)
        return
    if isinstance(proxy, (tuple, list)):
        p_scheme, p_host, p_port, *auth = proxy
        client._endpoint = ProxyEndpoint(reactor, p_scheme, p_host, p_port, host, port, *auth)
    else:
        client._endpoint = HostnameEndpoint(reactor, host, port)
    options = load_client_tls(host, SSL_CERT_FILE)
    if options is None:
        client.protocolFactory.options = None
        client._clientSupportsTLS = False
        client.ui.showMessage(
            tr_error(49)
        )
    else:
        client.protocolFactory.options = options
        client._clientSupportsTLS = True

    def fail_attempt():
        if getattr(client, "_reconnectingService", None) is not service or not client._running:
            return
        client.ui.showErrorMessage(getMessage("connection-failed-notification"), True)
        client.stop(True)

    def retry(retries):
        if getattr(client, "_reconnectingService", None) is not service or not client._running:
            return 3.2
        client._performRetryStateReset()
        if retries == 1:
            client.onDisconnect()
        if retries > constants.RECONNECT_RETRIES:
            reactor.callLater(0, fail_attempt)
            return 3.2
        return 0.1 * (2 ** min(retries, 5))

    service = ClientService(
        client._endpoint, client.protocolFactory, retryPolicy=retry)
    client._reconnectingService = service
    wait = service.whenConnected()
    service.startService()

    def connected_now(protocol):
        if getattr(client, "_reconnectingService", None) is not service or not client._running:
            return
        try:
            host_ip = protocol.transport.addr[0]
        except Exception:
            host_ip = host
        client.ui.showMessage(
            getMessage("reachout-successful-notification").format(host, host_ip))

    def failed(failure):
        if failure.check(CancelledError):
            return
        if getattr(client, "_reconnectingService", None) is not service or not client._running:
            return
        reactor.callLater(0.1, fail_attempt)

    wait.addCallbacks(connected_now, failed)
    client.ui.showMessage(getMessage("connection-attempt-notification").format(host, port))


def _keep_window_on_login_failure(client):
    original = client.stop

    def stop(prompt=False):
        # prompt=True is Syncplay's "connection failed" path. Keep mpv open.
        if prompt:
            client._running = False
            service = getattr(client, "_reconnectingService", None)
            client._reconnectingService = None
            if service is not None:
                try:
                    service.stopService()
                except Exception:
                    pass
            client.destroyProtocol()
            return
        original(False)

    client.stop = stop
