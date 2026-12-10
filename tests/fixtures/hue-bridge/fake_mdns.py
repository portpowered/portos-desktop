"""A fake mDNS responder for Hue discovery tests: answers ``_hue._tcp.local``
PTR queries on a loopback UDP port with a unicast reply, the way a bridge
answers a legacy-unicast query. Replies use DNS name compression, as real
responders do, and each query also gets one junk packet and a duplicate
reply, which the client must ignore or merge.
"""

import socket
import struct
import threading
from typing import List, Tuple

SERVICE = "_hue._tcp.local"


def _name(name: str) -> bytes:
    return b"".join(bytes([len(label)]) + label.encode() for label in name.split(".")) + b"\x00"


def _label(text: str) -> bytes:
    raw = text.encode()
    return bytes([len(raw)]) + raw


def _record(name: bytes, rtype: int, data: bytes) -> bytes:
    return name + struct.pack("!HHIH", rtype, 0x8001, 120, len(data)) + data


def reply(query_id: int, bridges: List[Tuple[str, str, str]]) -> bytes:
    """``bridges``: (instance name, IPv4 address, bridge ID)."""
    service = b"\xc0\x0c"  # Pointer to the echoed question's name.
    answers, extra = [], []
    for instance, address, bridge_id in bridges:
        instance_name = _label(instance) + service
        answers.append(_record(service, 12, instance_name))
        target = _name(f"{bridge_id}.local")
        extra.append(_record(instance_name, 33, struct.pack("!HHH", 0, 0, 443) + target))
        extra.append(_record(instance_name, 16, _label(f"bridgeid={bridge_id}") + _label("modelid=BSB002")))
        extra.append(_record(target, 1, socket.inet_aton(address)))
    header = struct.pack("!HHHHHH", query_id, 0x8400, 1, len(answers), 0, len(extra))
    question = _name(SERVICE) + struct.pack("!HH", 12, 1)
    return header + question + b"".join(answers) + b"".join(extra)


class FakeResponder:
    def __init__(self, bridges: List[Tuple[str, str, str]]) -> None:
        self.bridges = bridges
        self.queries: List[bytes] = []
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", 0))
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.stopped = False

    @property
    def address(self) -> Tuple[str, int]:
        return self.sock.getsockname()

    def start(self) -> "FakeResponder":
        self.thread.start()
        return self

    def stop(self) -> None:
        # On Linux, closing the socket does not wake a thread blocked in
        # recvfrom(), and stop() would wait out the whole join timeout. An
        # empty datagram to itself wakes it on every system.
        self.stopped = True
        try:
            self.sock.sendto(b"", self.address)
        except OSError:
            pass
        self.thread.join(5)
        self.sock.close()

    def _serve(self) -> None:
        while True:
            try:
                packet, sender = self.sock.recvfrom(9000)
            except OSError:
                return
            if self.stopped:
                return
            self.queries.append(packet)
            query_id = struct.unpack("!H", packet[:2])[0]
            try:
                self.sock.sendto(b"\x00\x01junk", sender)
                self.sock.sendto(reply(query_id, self.bridges), sender)
                self.sock.sendto(reply(query_id, self.bridges), sender)
            except OSError:
                return
