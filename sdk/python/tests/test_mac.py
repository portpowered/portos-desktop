"""L1: MAC addresses on routes. ``normalize_mac`` keeps only addresses that
name a device's hardware, in one form; ``route`` carries each once; and the
neighbor-table readers find a host's address on Windows, macOS and Linux.

    python -m unittest discover -s sdk/python/tests
"""

import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import portos_sdk  # noqa: E402
from portos_sdk import normalize_mac, route  # noqa: E402

WINDOWS = """
Interface: 192.0.2.85 --- 0x3
  Internet Address      Physical Address      Type
  192.0.2.86            00-0e-58-a0-b1-c2     dynamic
  192.0.2.8             00-00-00-00-00-00     invalid
  192.0.2.255           ff-ff-ff-ff-ff-ff     static
"""

MACOS = """? (192.0.2.86) at 00:0e:58:a0:b1:c2 on en0 ifscope [ethernet]
? (192.0.2.9) at 0:11:2:33:44:5 on en0 ifscope [ethernet]
? (192.0.2.7) at (incomplete) on en0 ifscope [ethernet]
"""

LINUX = """IP address       HW type     Flags       HW address            Mask     Device
192.0.2.86       0x1         0x2         00:0e:58:a0:b1:c2     *        wlan0
192.0.2.7        0x1         0x0         00:00:00:00:00:00     *        wlan0
"""


class NormalizeMac(unittest.TestCase):
    def test_hardware_addresses_come_out_in_one_form(self):
        for raw in ("00:0e:58:A0:B1:C2", "00-0e-58-a0-b1-c2", "000e58A0B1C2", " 00:0e:58:a0:b1:c2 "):
            self.assertEqual(normalize_mac(raw), "00:0e:58:a0:b1:c2", raw)
        self.assertEqual(normalize_mac("0:11:2:33:44:5"), "00:11:02:33:44:05", "macOS drops leading zeros")

    def test_addresses_that_name_no_hardware_are_refused(self):
        for raw in (
            "00:00:00:00:00:00",  # what a TV says when it hides its address
            "09:00:00:00:00:71",  # group (multicast) bit set
            "a2:00:00:00:00:72",  # locally administered: a private address
            "ff:ff:ff:ff:ff:ff",
            "00:0e:58:a0:b1",
            "00:0e:58:a0:b1:c2:00",
            "00:0e:58:a0:b1:zz",
            "rincon_000e58a0b1c201400",
            "",
            None,
        ):
            self.assertIsNone(normalize_mac(raw), raw)


class RouteMacAddresses(unittest.TestCase):
    def test_each_hardware_address_is_carried_once(self):
        r = route("x", "X", {"power": "1.0"}, mac_addresses=["00-0e-58-A0-B1-C2", None, "00:00:00:00:00:00", "000e58a0b1c2", "00:1a:11:00:00:75"])
        self.assertEqual(r["macAddresses"], ["00:0e:58:a0:b1:c2", "00:1a:11:00:00:75"])

    def test_an_interface_can_name_some_messages_and_a_configuration(self):
        r = route("x", "X", {"power": "1.0", "printer": {"version": "1.0", "messages": ("get-job",), "configuration": {"supportedSides": ["ONE_SIDED"]}}})
        self.assertEqual(r["interfaces"][0], {"name": "port1/systems/zero/capability-interfaces/power", "version": "1.0"})
        self.assertEqual(
            r["interfaces"][1],
            {
                "name": "port1/systems/zero/capability-interfaces/printer",
                "version": "1.0",
                "messages": ["get-job"],
                "configuration": {"supportedSides": ["ONE_SIDED"]},
            },
        )

    def test_no_field_without_a_hardware_address(self):
        self.assertNotIn("macAddresses", route("x", "X", {"power": "1.0"}, mac_addresses=["09:00:00:00:00:71"]))
        self.assertNotIn("macAddresses", route("x", "X", {"power": "1.0"}))


class NeighborTable(unittest.TestCase):
    def test_each_platforms_table_gives_the_hosts_address(self):
        for table in (WINDOWS, MACOS, LINUX):
            self.assertEqual(portos_sdk._parse_neighbors(table, "192.0.2.86"), "00:0e:58:a0:b1:c2")
            self.assertIsNone(portos_sdk._parse_neighbors(table, "192.0.2.7"), "incomplete or zero entries name nothing")
            self.assertIsNone(portos_sdk._parse_neighbors(table, "192.0.2.200"), "no entry")
        self.assertEqual(portos_sdk._parse_neighbors(MACOS, "192.0.2.9"), "00:11:02:33:44:05")
        self.assertIsNone(portos_sdk._parse_neighbors(WINDOWS, "192.0.2.8"))
        self.assertIsNone(portos_sdk._parse_neighbors(WINDOWS, "192.0.2.255"), "broadcast is a group address")

    def test_only_an_ipv4_host_on_the_network_is_looked_up_and_answers_are_kept(self):
        portos_sdk._NEIGHBORS.clear()
        with mock.patch.object(portos_sdk, "_read_neighbors", return_value=WINDOWS) as read:
            for host in ("127.0.0.1", "printer.local", "::1", "224.0.0.251", "0.0.0.0"):
                self.assertIsNone(portos_sdk.neighbor_mac(host), host)
            read.assert_not_called()
            self.assertEqual(portos_sdk.neighbor_mac("192.0.2.86"), "00:0e:58:a0:b1:c2")
            self.assertEqual(portos_sdk.neighbor_mac("192.0.2.86"), "00:0e:58:a0:b1:c2")
            self.assertIsNone(portos_sdk.neighbor_mac("192.0.2.200"))
            self.assertIsNone(portos_sdk.neighbor_mac("192.0.2.200"))
            self.assertEqual(read.call_count, 2, "hits and misses are both kept for a while")
        portos_sdk._NEIGHBORS.clear()


if __name__ == "__main__":
    unittest.main()
