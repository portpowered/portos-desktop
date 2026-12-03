"""Pairs with a Hue bridge and prints a new application key on stdout.

    python pair.py 192.168.1.20 | portos secrets set hue application-key

Press the round link button on the bridge first, then run this within 30
seconds; it keeps asking for up to ``--wait`` seconds. Progress goes to
stderr, so stdout carries only the key.

Exit codes: 0 paired, 1 the bridge is unreachable or refused, 2 usage,
3 the link button was not pressed in time.
"""

import argparse
import socket
import sys
import time

from hue_bridge import LINK_BUTTON_NOT_PRESSED, Bridge, BridgeError


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Create a Philips Hue application key for Port OS.")
    parser.add_argument("bridge", help="the bridge's address, e.g. 192.168.1.20 (find it in the Hue app)")
    parser.add_argument("--wait", type=float, default=30.0, help="seconds to keep trying (default 30)")
    parser.add_argument("--interval", type=float, default=1.0, help=argparse.SUPPRESS)
    args = parser.parse_args(argv)

    bridge = Bridge(args.bridge)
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
        print("pair: paired", file=sys.stderr)
        return 0


if __name__ == "__main__":
    sys.exit(main())
