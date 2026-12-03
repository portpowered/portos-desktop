"""Pairs with a Hue bridge and prints a new application key on stdout.

    python pair.py | portos secrets set hue application-key
    python pair.py 192.168.1.20 | portos secrets set hue application-key
    python pair.py --discover

Press the round link button on the bridge first, then run this within 30
seconds; it keeps asking for up to ``--wait`` seconds. Without an address it
looks for bridges on the local network (mDNS) and pairs with the only one
it finds. Progress, and the ``bridge_host`` to put in the instance config,
go to stderr, so stdout carries only the key. ``--discover`` lists bridges
on stdout, one address per line, and pairs with nothing.

Exit codes: 0 paired (or listed), 1 the bridge is unreachable or refused, or
no bridge was found, 2 usage or several bridges found, 3 the link button
was not pressed in time.
"""

import argparse
import socket
import sys
import time

from hue_bridge import LINK_BUTTON_NOT_PRESSED, Bridge, BridgeError
from hue_discovery import MDNS_ADDRESS, describe, discover


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Create a Philips Hue application key for Port OS.")
    parser.add_argument("bridge", nargs="?", help="the bridge's address, e.g. 192.168.1.20; found on the local network if omitted")
    parser.add_argument("--discover", action="store_true", help="list bridges on the local network and exit")
    parser.add_argument("--wait", type=float, default=30.0, help="seconds to keep trying (default 30)")
    parser.add_argument("--discovery-timeout", type=float, default=3.0, help="seconds to listen for bridges (default 3)")
    parser.add_argument("--interval", type=float, default=1.0, help=argparse.SUPPRESS)
    parser.add_argument("--mdns", default=None, help=argparse.SUPPRESS)  # host:port, for tests
    args = parser.parse_args(argv)

    host = args.bridge
    if args.discover or not host:
        mdns = MDNS_ADDRESS
        if args.mdns:
            mdns_host, _, port = args.mdns.rpartition(":")
            mdns = (mdns_host, int(port))
        bridges = discover(args.discovery_timeout, mdns)
        if args.discover:
            for bridge in bridges:
                print(bridge["address"])
            if not bridges:
                print("pair: no Hue bridge answered on the local network", file=sys.stderr)
            return 0 if bridges else 1
        if not bridges:
            print("pair: no Hue bridge answered on the local network; pass its address (see the Hue app)", file=sys.stderr)
            return 1
        if len(bridges) > 1:
            print("pair: found several bridges; pass the address of the one to pair with:", file=sys.stderr)
            for bridge in bridges:
                print(f"  {describe(bridge)}", file=sys.stderr)
            return 2
        host = bridges[0]["address"]
        print(f"pair: found the bridge at {describe(bridges[0])}", file=sys.stderr)

    bridge = Bridge(host)
    device_type = f"portos#{socket.gethostname()[:19]}"
    deadline = time.monotonic() + args.wait
    told = False
    while True:
        try:
            key = bridge.pair(device_type)
        except BridgeError as e:
            if e.hue_type != LINK_BUTTON_NOT_PRESSED:
                print(f"pair: {e.message}", file=sys.stderr)
                return 1
            if time.monotonic() >= deadline:
                print("pair: the link button was not pressed in time; press it and run this again", file=sys.stderr)
                return 3
            if not told:
                print("pair: press the link button on the Hue bridge...", file=sys.stderr)
                told = True
            time.sleep(args.interval)
            continue
        print(key)
        print(f'pair: paired; use bridge_host = "{host}" in the instance config', file=sys.stderr)
        return 0


if __name__ == "__main__":
    sys.exit(main())
