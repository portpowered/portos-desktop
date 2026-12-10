"""Finds IPP printers on the local network with mDNS (``_ipp._tcp.local``,
which driverless printers advertise). Standard library only; nothing leaves
the local network.

The query is sent from an ephemeral port, so printers answer it directly
with a unicast reply ("legacy unicast", RFC 6762 section 6.7). No multicast
group membership is needed.

Usage: ``python ipp_discovery.py`` lists the printers it finds.
"""

import random
import socket
import struct
import sys
import threading
import time
from typing import Callable, Dict, List, Optional, Tuple

MDNS_ADDRESS = ("224.0.0.251", 5353)
SERVICE = "_ipp._tcp.local"
DEFAULT_PORT = 631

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


def _read_name(packet: bytes, offset: int) -> Tuple[str, int]:
    """Reads a possibly compressed name; returns it and the offset after it."""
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
        labels.append(packet[offset + 1 : offset + 1 + length].decode(errors="replace"))
        offset += 1 + length
    return ".".join(labels), end if end is not None else offset


def parse_response(packet: bytes) -> Tuple[int, List[Record]]:
    """The query ID and the answer, authority and additional records."""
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
            data = _read_name(packet, start)[0]
        elif rtype == TYPE_SRV and length >= 7:
            _priority, _weight, port = struct.unpack("!HHH", packet[start : start + 6])
            data = (port, _read_name(packet, start + 6)[0])
        elif rtype == TYPE_A and length == 4:
            data = socket.inet_ntoa(packet[start:end])
        elif rtype == TYPE_TXT:
            strings, i = [], start
            while i < end:
                n = packet[i]
                strings.append(packet[i + 1 : i + 1 + n].decode(errors="replace"))
                i += 1 + n
            data = strings
        records.append((name.lower(), rtype, data))
        offset = end
    return query_id, records


def printers_from(records: List[Record]) -> List[Dict[str, object]]:
    """Printers named by PTR records for the IPP service: their IPv4
    address and port (from SRV and A records), and from TXT their resource
    path (``rp``), make and model (``ty``), UUID and location (``note``)."""
    instances = [str(data) for name, rtype, data in records if rtype == TYPE_PTR and name == SERVICE]
    by_name: Dict[Tuple[str, int], List[object]] = {}
    for name, rtype, data in records:
        by_name.setdefault((name, rtype), []).append(data)
    found = []
    for instance in instances:
        key = instance.lower()
        srv = by_name.get((key, TYPE_SRV))
        if not srv or not isinstance(srv[0], tuple):
            continue
        port, target = srv[0]
        addresses = [a for a in by_name.get((str(target).lower(), TYPE_A)) or [] if isinstance(a, str)]
        if not addresses:
            continue
        txt: Dict[str, str] = {}
        for strings in by_name.get((key, TYPE_TXT)) or []:
            for s in strings if isinstance(strings, list) else []:
                k, _, v = s.partition("=")
                txt.setdefault(k.lower(), v)  # Keys are case-insensitive; the first wins.
        suffix = "." + SERVICE
        label = instance[: -len(suffix)] if instance.lower().endswith(suffix) else instance.split(".")[0]
        found.append(
            {
                "address": addresses[0],
                "port": int(port),
                # The resource path; absent means the root (Bonjour Printing 1.2).
                "path": txt.get("rp", "").strip("/"),
                "name": label,
                "make_and_model": txt.get("ty", ""),
                "uuid": txt.get("uuid", ""),
                "location": txt.get("note", ""),
            }
        )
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
    for local in local_addresses() if address == MDNS_ADDRESS else []:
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
            pass  # No route now; the resend may get through.


def discover(timeout: float = 3.0, address: Optional[Tuple[str, int]] = None) -> List[Dict[str, object]]:
    """Asks for IPP printers and collects answers until ``timeout`` passes.

    Returns one entry per printer, ``{"address", "port", "path", "name",
    "make_and_model", "uuid", "location"}``, sorted by name. ``address`` is
    overridable for tests.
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
        printers: Dict[str, Dict[str, object]] = {}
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
                reply_id, records = parse_response(packet)
            except ValueError:
                continue
            if reply_id not in (query_id, 0):
                continue
            for printer in printers_from(records):
                key = str(printer["uuid"]).lower() or f"{printer['address']}:{printer['port']}"
                printers.setdefault(key, printer)
        return sorted(printers.values(), key=lambda p: (str(p["name"]).lower(), str(p["address"])))
    finally:
        sock.close()


if __name__ == "__main__":
    found = discover()
    for p in found:
        model = p["make_and_model"] or "unknown model"
        print(f"ipp://{p['address']}:{p['port']}/{p['path']}  {p['name']}  ({model}, uuid {p['uuid'] or '?'})")
    if not found:
        print("no IPP printer answered on the local network", file=sys.stderr)
        sys.exit(1)
