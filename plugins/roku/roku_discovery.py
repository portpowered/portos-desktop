"""Finds Roku devices on the local network with SSDP (``ST: roku:ecp``).
Standard library only; nothing leaves the local network.

The search is sent from an ephemeral port, so devices answer it directly
with a unicast reply. No multicast group membership is needed.

Usage: ``python roku_discovery.py`` lists the devices it finds and the
apps installed on each (with their IDs, for ``launch-application``).
"""

import socket
import sys
import threading
import time
import urllib.parse
from typing import Callable, Dict, List, Optional, Tuple

SSDP_ADDRESS = ("239.255.255.250", 1900)
SEARCH_TARGET = "roku:ecp"
DEFAULT_PORT = 8060
MAX_PACKET = 4096


def build_query(address: Tuple[str, int] = SSDP_ADDRESS) -> bytes:
    return (
        "M-SEARCH * HTTP/1.1\r\n"
        f"HOST: {address[0]}:{address[1]}\r\n"
        'MAN: "ssdp:discover"\r\n'
        "MX: 1\r\n"
        f"ST: {SEARCH_TARGET}\r\n"
        "\r\n"
    ).encode()


def is_ipv4(text: str) -> bool:
    try:
        socket.inet_aton(text)
    except OSError:
        return False
    return text.count(".") == 3


def parse_reply(packet: bytes, sender: str) -> Optional[Dict[str, object]]:
    """A Roku's answer to the search: ``{"address", "port", "id"}``, or
    None for anything else. The address comes from ``LOCATION``
    (``http://<ip>:8060/``) and must be the address the reply came from, so
    a reply cannot point the plugin at another host. ``id`` is the serial
    number from ``USN`` (``uuid:roku:ecp:<serial>``), or empty."""
    try:
        text = packet.decode("utf-8")
    except UnicodeDecodeError:
        return None
    lines = text.split("\r\n")
    status = lines[0].split(None, 2)
    if len(status) < 2 or not status[0].upper().startswith("HTTP/1.") or status[1] != "200":
        return None
    headers: Dict[str, str] = {}
    for line in lines[1:]:
        name, sep, value = line.partition(":")
        if sep:
            headers[name.strip().lower()] = value.strip()
    if headers.get("st", "").lower() != SEARCH_TARGET:
        return None
    try:
        location = urllib.parse.urlsplit(headers.get("location", ""))
        port = location.port or DEFAULT_PORT
    except ValueError:
        return None
    if location.scheme != "http" or not location.hostname or not is_ipv4(location.hostname) or location.hostname != sender:
        return None
    usn = headers.get("usn", "")
    prefix = "uuid:roku:ecp:"
    serial = usn[len(prefix) :] if usn.lower().startswith(prefix) else ""
    return {"address": location.hostname, "port": port, "id": serial}


# How long discovery waits for this computer's own addresses. Resolving its
# host name can stall for minutes with a slow resolver (seen on macOS).
LOOKUP_TIMEOUT = 0.5


def host_addresses() -> List[str]:
    """This computer's IPv4 addresses, other than loopback, by resolving its
    own host name. This can block for minutes when the resolver is slow:
    call it through ``AddressLookup``."""
    try:
        infos = socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET)
    except OSError:
        return []
    return sorted({str(info[4][0]) for info in infos if not str(info[4][0]).startswith("127.")})


class AddressLookup:
    """Runs ``resolve`` on a daemon thread and waits for it at most
    ``timeout`` seconds, so a slow resolver never stalls discovery. One
    lookup runs at a time: a call made while one is still running waits
    only for what is left of that lookup's time, so a lookup that is
    already late is not waited for again. A late answer is used by the
    next call. Without an answer the last one is returned, empty at first,
    and the caller sends by the default interface."""

    def __init__(self, resolve: Callable[[], List[str]], timeout: float = LOOKUP_TIMEOUT) -> None:
        self._resolve = resolve
        self._timeout = timeout
        self._lock = threading.Lock()
        self._pending: Optional[Tuple[threading.Event, List[List[str]], float]] = None
        self._last: List[str] = []

    def addresses(self) -> List[str]:
        with self._lock:
            if self._pending is None:
                done = threading.Event()
                result: List[List[str]] = []
                self._pending = (done, result, time.monotonic() + self._timeout)
                threading.Thread(target=self._run, args=(done, result), name="local-addresses", daemon=True).start()
            done, result, deadline = self._pending
        if not done.wait(max(0.0, deadline - time.monotonic())):
            with self._lock:
                return list(self._last)
        with self._lock:
            if self._pending is not None and self._pending[0] is done:
                self._pending = None
            if result:
                self._last = result[0]
            return list(self._last)

    def _run(self, done: threading.Event, result: List[List[str]]) -> None:
        try:
            result.append(list(self._resolve()))
        except Exception:  # A failed lookup means no addresses.
            result.append([])
        finally:
            done.set()


_LOCAL = AddressLookup(host_addresses)


def local_addresses() -> List[str]:
    """This computer's IPv4 addresses, other than loopback; the last ones
    known (none at first) if looking them up takes longer than
    ``LOOKUP_TIMEOUT``."""
    return _LOCAL.addresses()


def send_query(sock: socket.socket, query: bytes, address: Tuple[str, int]) -> None:
    """Sends the search out of every interface. A multicast datagram leaves
    by one interface only, and with several (a VPN, or the virtual adapters
    of WSL or a VM) the default is often not the one on the home network."""
    sent = False
    for local in local_addresses() if address == SSDP_ADDRESS else []:
        try:
            sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(local))
            sock.sendto(query, address)
            sent = True
        except OSError:
            continue
    if not sent:
        sock.sendto(query, address)


def discover(timeout: float = 3.0, address: Tuple[str, int] = SSDP_ADDRESS) -> List[Dict[str, object]]:
    """Searches for Roku devices and collects answers until ``timeout``
    passes.

    Returns one entry per device, ``{"address", "port", "id"}``, sorted by
    address. ``address`` is overridable for tests.
    """
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 2)
        sock.bind(("", 0))
        query = build_query()
        start = time.monotonic()
        deadline = start + timeout
        # Asked again after 1 and 2 seconds: a single search or answer is
        # often lost on Wi-Fi.
        resends = [start + 1.0, start + 2.0]
        send_query(sock, query, address)
        devices: Dict[str, Dict[str, object]] = {}
        while True:
            now = time.monotonic()
            if resends and now >= resends[0]:
                resends.pop(0)
                send_query(sock, query, address)
            remaining = deadline - now
            if remaining <= 0:
                break
            sock.settimeout(min([remaining] + [max(0.0, r - now) for r in resends[:1]]) or 0.01)
            try:
                packet, sender = sock.recvfrom(MAX_PACKET)
            except socket.timeout:
                continue  # Time to ask again, or the deadline.
            except OSError:
                continue
            device = parse_reply(packet, str(sender[0]))
            if device is not None:
                devices.setdefault(str(device["id"] or f"{device['address']}:{device['port']}"), device)
        return sorted(devices.values(), key=lambda d: (socket.inet_aton(str(d["address"])), int(d["port"])))  # type: ignore[call-overload]
    finally:
        sock.close()


if __name__ == "__main__":
    import roku_ecp

    found = discover()
    for d in found:
        host, port = str(d["address"]), int(d["port"])  # type: ignore[call-overload]
        try:
            info = roku_ecp.device_info(host, port, 5.0)
        except roku_ecp.EcpError as e:
            print(f"{host}:{port}  serial {d['id'] or '?'}  ({e.message})")
            continue
        name = info.get("user-device-name") or info.get("friendly-device-name") or host
        print(f"{host}:{port}  {name}  ({info.get('model-name') or 'unknown model'}, serial {info.get('serial-number') or d['id'] or '?'})")
        try:
            for app in roku_ecp.apps(host, port, 5.0):
                print(f"    app {app['id']}: {app['name']}")
        except roku_ecp.EcpError as e:
            print(f"    apps: {e.message}")
    if not found:
        print("no Roku device answered on the local network", file=sys.stderr)
        sys.exit(1)
