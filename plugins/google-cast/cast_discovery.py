"""Finds Google Cast devices on the local network with mDNS
(``_googlecast._tcp.local``). Standard library only; nothing leaves the
local network.

The query is sent from an ephemeral port, so devices answer it directly with
a unicast reply ("legacy unicast", RFC 6762 section 6.7). No multicast group
membership is needed.

Usage: ``python cast_discovery.py`` lists the devices it finds.
"""

import random
import socket
import struct
import sys
import time
from typing import Dict, List, Tuple

MDNS_ADDRESS = ("224.0.0.251", 5353)
SERVICE = "_googlecast._tcp.local"
DEFAULT_PORT = 8009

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


def devices_from(records: List[Record]) -> List[Dict[str, object]]:
    """Cast devices named by PTR records for the Cast service: their IPv4
    address and port (from SRV and A records), and their ID, friendly name,
    model and capability bits (from TXT ``id``, ``fn``, ``md`` and ``ca``)."""
    instances = [str(data) for name, rtype, data in records if rtype == TYPE_PTR and name == SERVICE]
    by_name: Dict[Tuple[str, int], List[object]] = {}
    for name, rtype, data in records:
        by_name.setdefault((name, rtype), []).append(data)
    found = []
    for instance in instances:
        key = instance.lower()
        srv = by_name.get((key, TYPE_SRV))
        if not srv:
            continue
        port, target = srv[0]  # type: ignore[misc]
        addresses = by_name.get((str(target).lower(), TYPE_A)) or []
        if not addresses:
            continue
        txt: Dict[str, str] = {}
        for strings in by_name.get((key, TYPE_TXT)) or []:
            for s in strings:  # type: ignore[attr-defined]
                k, _, v = s.partition("=")
                txt[k] = v
        found.append(
            {
                "address": str(addresses[0]),
                "port": int(port),
                "id": txt.get("id", ""),
                "name": txt.get("fn") or instance.split(".")[0],
                "model": txt.get("md", ""),
                "capabilities": int(txt["ca"]) if txt.get("ca", "").isdigit() else 0,
            }
        )
    return found


def local_addresses() -> List[str]:
    """This computer's IPv4 addresses, other than loopback."""
    try:
        infos = socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET)
    except OSError:
        return []
    return sorted({str(info[4][0]) for info in infos if not str(info[4][0]).startswith("127.")})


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
        sock.sendto(query, address)


def discover(timeout: float = 3.0, address: Tuple[str, int] = MDNS_ADDRESS) -> List[Dict[str, object]]:
    """Asks for Cast devices and collects answers until ``timeout`` passes.

    Returns one entry per device, ``{"address", "port", "id", "name",
    "model", "capabilities"}``, sorted by name. ``address`` is overridable for tests.
    """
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
            for device in devices_from(records):
                devices.setdefault(str(device["id"] or device["address"]), device)
        return sorted(devices.values(), key=lambda d: (str(d["name"]).lower(), str(d["address"])))
    finally:
        sock.close()


if __name__ == "__main__":
    found = discover()
    for d in found:
        print(f"{d['address']}:{d['port']}  {d['name']}  ({d['model'] or 'unknown model'}, id {d['id'] or '?'})")
    if not found:
        print("no Cast device answered on the local network", file=sys.stderr)
        sys.exit(1)
