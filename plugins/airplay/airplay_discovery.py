"""Finds AirPlay receivers on the local network with mDNS
(``_airplay._tcp.local``) and reads what they say about themselves from
``GET /info``. Standard library only; nothing leaves the local network.

The query is sent from an ephemeral port, so receivers answer it directly
with a unicast reply ("legacy unicast", RFC 6762 section 6.7). No multicast
group membership is needed.

This is discovery only. Controlling an AirPlay 2 receiver needs HomeKit
pairing and an encrypted session, which this module does not do.

Usage: ``python airplay_discovery.py`` lists the receivers it finds.
"""

import http.client
import plistlib
import random
import socket
import struct
import sys
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Tuple

MDNS_GROUP = "224.0.0.251"
MDNS_PORT = 5353
MDNS_ADDRESS = (MDNS_GROUP, MDNS_PORT)
SERVICE = "_airplay._tcp.local"
DEFAULT_PORT = 7000
# A receiver's /info is a few kilobytes; anything far larger is not one.
MAX_INFO_BYTES = 256 * 1024

TYPE_A = 1
TYPE_PTR = 12
TYPE_TXT = 16
TYPE_SRV = 33
CLASS_IN = 1

Record = Tuple[str, int, object]


def encode_name(name: str) -> bytes:
    out = b""
    for label in name.rstrip(".").split("."):
        raw = label.encode()
        if not 0 < len(raw) < 64:
            raise ValueError(f"invalid DNS label in {name!r}")
        out += bytes([len(raw)]) + raw
    return out + b"\x00"


def build_query(query_id: int, name: str = SERVICE, qtype: int = TYPE_PTR) -> bytes:
    header = struct.pack("!HHHHHH", query_id, 0, 1, 0, 0, 0)
    return header + encode_name(name) + struct.pack("!HH", qtype, CLASS_IN)


def _read_labels(packet: bytes, offset: int) -> Tuple[List[str], int]:
    """Reads a possibly compressed name as its labels; returns them and the
    offset after it. A label may itself contain dots (an instance name such
    as ``Mr. Speaker``), so callers that need the instance keep the labels."""
    labels: List[str] = []
    end = None
    jumps = 0
    while True:
        if offset >= len(packet):
            raise ValueError("name runs past the packet")
        length = packet[offset]
        if length == 0:
            offset += 1
            break
        if length & 0xC0 == 0xC0:
            if offset + 1 >= len(packet):
                raise ValueError("truncated name pointer")
            jumps += 1
            if jumps > 16:
                raise ValueError("name pointer loop")
            if end is None:
                end = offset + 2
            offset = ((length & 0x3F) << 8) | packet[offset + 1]
            continue
        if length & 0xC0:
            raise ValueError("unsupported label type")
        if offset + 1 + length > len(packet):
            raise ValueError("label runs past the packet")
        labels.append(packet[offset + 1 : offset + 1 + length].decode(errors="replace"))
        offset += 1 + length
    return labels, end if end is not None else offset


def _read_name(packet: bytes, offset: int) -> Tuple[str, int]:
    labels, offset = _read_labels(packet, offset)
    return ".".join(labels), offset


def parse_response(packet: bytes) -> Tuple[int, List[Record]]:
    """The query ID and the answer, authority and additional records. A PTR
    record's data is ``(instance label, full name)``."""
    if len(packet) < 12:
        raise ValueError("packet shorter than a DNS header")
    query_id, _flags, qd, an, ns, ar = struct.unpack("!HHHHHH", packet[:12])
    offset = 12
    for _ in range(qd):
        _, offset = _read_name(packet, offset)
        offset += 4
    records: List[Record] = []
    for _ in range(an + ns + ar):
        name, offset = _read_name(packet, offset)
        if offset + 10 > len(packet):
            raise ValueError("truncated record")
        rtype, _rclass, _ttl, length = struct.unpack("!HHIH", packet[offset : offset + 10])
        offset += 10
        start, end = offset, offset + length
        if end > len(packet):
            raise ValueError("truncated record data")
        data: object = packet[start:end]
        if rtype == TYPE_PTR:
            labels, _ = _read_labels(packet, start)
            data = (labels[0] if labels else "", ".".join(labels))
        elif rtype == TYPE_SRV and length >= 7:
            _priority, _weight, port = struct.unpack("!HHH", packet[start : start + 6])
            data = (port, _read_name(packet, start + 6)[0])
        elif rtype == TYPE_A and length == 4:
            data = socket.inet_ntoa(packet[start:end])
        elif rtype == TYPE_TXT:
            strings, i = [], start
            while i < end:
                n = packet[i]
                strings.append(packet[i + 1 : min(end, i + 1 + n)].decode(errors="replace"))
                i += 1 + n
            data = tuple(strings)
        records.append((name.lower(), rtype, data))
        offset = end
    return query_id, records


def parse_txt(strings: Any) -> Dict[str, str]:
    """``key=value`` strings as a dict with lower-case keys."""
    txt: Dict[str, str] = {}
    for s in strings:
        k, _, v = str(s).partition("=")
        if k:
            txt.setdefault(k.lower(), v)
    return txt


def devices_from(records: List[Record]) -> List[Dict[str, Any]]:
    """AirPlay receivers named by PTR records for the AirPlay service: their
    IPv4 address and port (from SRV and A records), instance name, and TXT
    data (``deviceid``, ``model``, ``manufacturer``, ``features``, ``flags``,
    ``srcvers`` and the rest, keys in lower case)."""
    instances: Dict[str, str] = {}
    for name, rtype, data in records:
        if rtype == TYPE_PTR and name == SERVICE:
            label, full = data  # type: ignore[misc]
            instances.setdefault(str(full).lower(), str(label))
    by_name: Dict[Tuple[str, int], List[object]] = {}
    for name, rtype, data in records:
        by_name.setdefault((name, rtype), []).append(data)
    found = []
    for key, label in instances.items():
        srv = by_name.get((key, TYPE_SRV))
        if not srv:
            continue
        port, target = srv[0]  # type: ignore[misc]
        addresses = by_name.get((str(target).lower(), TYPE_A)) or []
        if not addresses:
            continue
        txt: Dict[str, str] = {}
        for strings in by_name.get((key, TYPE_TXT)) or []:
            for k, v in parse_txt(strings).items():
                txt.setdefault(k, v)
        found.append({"address": str(addresses[0]), "port": int(port), "name": label, "txt": txt})
    return found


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
    """Sends the query out of every interface. A multicast datagram leaves
    by one interface only, and with several (a VPN, or the virtual adapters
    of WSL or a VM) the default is often not the one on the home network."""
    sent = False
    for local in local_addresses() if address[0] == MDNS_GROUP else []:
        try:
            sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(local))
            sock.sendto(query, address)
            sent = True
        except OSError:
            continue
    if not sent:
        try:
            sock.sendto(query, address)
        except OSError:
            pass  # No route (no network yet); the caller hears nothing.


def discover(timeout: float = 3.0, address: Optional[Tuple[str, int]] = None, first: bool = False) -> List[Dict[str, Any]]:
    """Asks for AirPlay receivers and collects answers until ``timeout``
    passes. Records are pooled across replies, so a receiver that sends its
    PTR, SRV and address in separate packets is still found.

    Returns one entry per receiver, ``{"address", "port", "name", "txt"}``,
    sorted by name. ``address`` is the mDNS group (``MDNS_ADDRESS``, read
    when called) unless given: a query sent to one receiver's own address
    (port 5353) asks just that receiver, and tests use a fake responder. With ``first``, it returns as soon as a receiver is
    complete instead of waiting for others.
    """
    address = address or MDNS_ADDRESS
    query_id = random.randint(1, 0xFFFF)
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 255)
        sock.bind(("", 0))
        query = build_query(query_id)
        start = time.monotonic()
        deadline = start + timeout
        # Asked again after 1 and 2 seconds (RFC 6762 section 5.2): a
        # single query or answer is often lost on Wi-Fi.
        resends = [start + 1.0, start + 2.0]
        send_query(sock, query, address)
        records: List[Record] = []
        seen = set()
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
                packet, _ = sock.recvfrom(9000)
            except socket.timeout:
                continue  # Time to ask again, or the deadline.
            except OSError:
                continue
            try:
                reply_id, answer = parse_response(packet)
            except (ValueError, IndexError):
                continue
            if reply_id not in (query_id, 0):
                continue
            for record in answer:
                key = (record[0], record[1], repr(record[2]))
                if key not in seen:
                    seen.add(key)
                    records.append(record)
            if first and devices_from(records):
                break
        devices: Dict[str, Dict[str, Any]] = {}
        for device in devices_from(records):
            # One receiver may answer for several interfaces (Wi-Fi and
            # Ethernet); its deviceid is the same on each.
            devices.setdefault(device["txt"].get("deviceid", "").lower() or f"{device['address']}:{device['port']}", device)
        return sorted(devices.values(), key=lambda d: (str(d["name"]).lower(), str(d["address"])))
    finally:
        sock.close()


class InfoError(Exception):
    """``GET /info`` failed. ``status`` is the HTTP status when the receiver
    answered (403 when it wants pairing or a password; 200 when the answer
    was not a usable property list), else None: it could not be reached."""

    def __init__(self, message: str, status: Optional[int] = None) -> None:
        super().__init__(message)
        self.status = status


def fetch_info(host: str, port: int = DEFAULT_PORT, timeout: float = 5.0) -> Dict[str, Any]:
    """``GET http://host:port/info``: the receiver's property list (binary
    or XML) as a dict. Read only; nothing on the receiver changes."""
    conn = http.client.HTTPConnection(host, port, timeout=timeout)
    try:
        try:
            conn.request("GET", "/info", headers={"User-Agent": "PortOS-AirPlay/0.1", "Accept": "application/x-apple-binary-plist", "Connection": "close"})
            reply = conn.getresponse()
            body = reply.read(MAX_INFO_BYTES + 1)
        except (OSError, http.client.HTTPException) as e:
            raise InfoError(f"cannot read /info: {e}") from None
        if reply.status != 200:
            raise InfoError(f"/info answered HTTP {reply.status}", status=reply.status)
        if len(body) > MAX_INFO_BYTES:
            raise InfoError("/info is too large", status=reply.status)
        try:
            info = plistlib.loads(body)
        except Exception:  # noqa: BLE001 - plistlib raises several types for bad input
            raise InfoError("/info is not a property list", status=reply.status) from None
        if not isinstance(info, dict):
            raise InfoError("/info is not a dictionary", status=reply.status)
        return info
    finally:
        conn.close()


def reachable(host: str, port: int = DEFAULT_PORT, timeout: float = 5.0) -> bool:
    """Whether the receiver accepts a TCP connection on its AirPlay port.
    Nothing is sent."""
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except OSError:
        return False


if __name__ == "__main__":
    found = discover()
    for d in found:
        txt = d["txt"]
        print(f"{d['address']}:{d['port']}  {d['name']}  ({txt.get('manufacturer') or '?'} {txt.get('model') or 'unknown model'}, id {txt.get('deviceid') or '?'})")
    if not found:
        print("no AirPlay receiver answered on the local network", file=sys.stderr)
        sys.exit(1)
