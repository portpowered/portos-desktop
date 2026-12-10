"""Finds Sonos players on the local network with SSDP (an M-SEARCH for
``urn:schemas-upnp-org:device:ZonePlayer:1``). Standard library only;
nothing leaves the local network.

The search is sent from an ephemeral port, and players answer it there with
a unicast reply, so no multicast group membership is needed.

Usage: ``python sonos_discovery.py`` lists the players it finds.
"""

import socket
import sys
import threading
import time
from typing import Callable, Dict, List, Optional, Tuple

import sonos_upnp

SSDP_ADDRESS = ("239.255.255.250", 1900)
SEARCH_TARGET = "urn:schemas-upnp-org:device:ZonePlayer:1"
MAX_PACKET = 9000


def build_query(mx: int = 1) -> bytes:
    return (
        "M-SEARCH * HTTP/1.1\r\n"
        f"HOST: {SSDP_ADDRESS[0]}:{SSDP_ADDRESS[1]}\r\n"
        'MAN: "ssdp:discover"\r\n'
        f"MX: {mx}\r\n"
        f"ST: {SEARCH_TARGET}\r\n"
        "\r\n"
    ).encode()


def parse_response(packet: bytes, sender: str) -> Optional[Dict[str, object]]:
    """A player from one SSDP reply: ``{"address", "port", "uuid"}``, or
    None for anything else. The description URL must point at the address
    the reply came from, so a reply cannot send the plugin elsewhere."""
    try:
        text = packet.decode("latin-1")
    except UnicodeDecodeError:  # pragma: no cover - latin-1 decodes anything
        return None
    lines = text.split("\r\n")
    status = lines[0].split()
    if len(status) < 2 or not status[0].startswith("HTTP/1.") or status[1] != "200":
        return None
    headers: Dict[str, str] = {}
    for line in lines[1:]:
        name, sep, value = line.partition(":")
        if sep:
            headers.setdefault(name.strip().lower(), value.strip())
    if headers.get("st") != SEARCH_TARGET:
        return None
    usn = headers.get("usn", "")
    uuid = usn[5:].split("::", 1)[0] if usn.lower().startswith("uuid:") else ""
    if not uuid:
        return None
    address = sonos_upnp.location_address(headers.get("location", ""))
    if address is None or address[0] != sender:
        return None
    return {"address": address[0], "port": address[1], "uuid": uuid}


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
    """Searches for Sonos players and collects answers until ``timeout`` passes.

    Returns one entry per player, ``{"address", "port", "uuid"}``, sorted by
    address. ``address`` is overridable for tests.
    """
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 2)  # UPnP 1.1's default
        sock.bind(("", 0))
        query = build_query()
        start = time.monotonic()
        deadline = start + timeout
        # Asked again after 1 and 2 seconds: a single search or answer is
        # often lost on Wi-Fi.
        resends = [start + 1.0, start + 2.0]
        send_query(sock, query, address)
        players: Dict[str, Dict[str, object]] = {}
        while True:
            now = time.monotonic()
            if resends and now >= resends[0]:
                resends.pop(0)
                try:
                    send_query(sock, query, address)
                except OSError:
                    pass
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
            player = parse_response(packet, str(sender[0]))
            if player is not None:
                players.setdefault(str(player["uuid"]), player)
        return sorted(players.values(), key=lambda p: (str(p["address"]), int(p["port"])))  # type: ignore[call-overload]
    finally:
        sock.close()


if __name__ == "__main__":
    found = discover()
    for p in found:
        try:
            info = sonos_upnp.describe(str(p["address"]), int(p["port"]), 5.0)  # type: ignore[call-overload]
            print(f"{p['address']}:{p['port']}  {info['room']}  ({info['model'] or 'unknown model'}, {info['uuid']})")
        except sonos_upnp.UpnpError as e:
            print(f"{p['address']}:{p['port']}  {p['uuid']}  (no description: {e.message})")
    if not found:
        print("no Sonos player answered on the local network", file=sys.stderr)
        sys.exit(1)
