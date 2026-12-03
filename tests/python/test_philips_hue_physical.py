"""Physical-bridge smoke test for the Philips Hue plugin (architecture plan
M7). Skipped unless you point it at a real bridge:

    PORTOS_HUE_BRIDGE=192.168.1.20 PORTOS_HUE_KEY=<application key> \\
        python -m unittest discover -s tests/python -p "test_philips_hue_physical.py" -v

Read-only by default: it starts the worker, enumerates the lights and reads
each one's attributes. Set ``PORTOS_HUE_LIGHT`` to a light's exact name to
also switch that light to the opposite power state and back; it restores
the original state even when a check fails.
"""

import os
import re
import time
import unittest

from test_philips_hue import PREFIX, Worker

BRIDGE = os.environ.get("PORTOS_HUE_BRIDGE", "")
KEY = os.environ.get("PORTOS_HUE_KEY", "")
LIGHT = os.environ.get("PORTOS_HUE_LIGHT", "")
NATIVE_ID = re.compile(r"^[a-z0-9][a-z0-9_-]{0,62}$")


@unittest.skipUnless(BRIDGE and KEY, "set PORTOS_HUE_BRIDGE and PORTOS_HUE_KEY to test a real bridge")
class PhysicalBridgeTests(unittest.TestCase):
    def setUp(self):
        self.worker = Worker(self, secret=KEY)
        started = self.worker.start({"bridge_host": BRIDGE, "poll_interval_ms": 0})
        self.assertEqual(started.get("result"), {}, started)
        self.routes = self.worker.call("routes/enumerate", {"instanceId": "hue"})["result"]["routes"]

    def attributes(self, native):
        reply = self.worker.call("attributes/query", {"instanceId": "hue", "nativeId": native})
        self.assertIn("result", reply, reply)
        return reply["result"]["attributes"]

    def test_every_light_is_a_valid_route_with_readable_attributes(self):
        self.assertTrue(self.routes, "the bridge reported no lights")
        for r in self.routes:
            self.assertRegex(r["nativeId"], NATIVE_ID)
            interfaces = [i["name"][len(PREFIX) :] for i in r["interfaces"]]
            self.assertEqual(interfaces[0], "power", r)
            attrs = self.attributes(r["nativeId"])
            self.assertIn(attrs["power"]["value"], ("ON", "OFF"))
            if "brightness" in interfaces:
                self.assertTrue(0 <= attrs["brightness"]["value"] <= 100, attrs)
        self.assertEqual(len({r["nativeId"] for r in self.routes}), len(self.routes), "native IDs must be unique")

    @unittest.skipUnless(LIGHT, "set PORTOS_HUE_LIGHT to a light's name to test switching it")
    def test_switching_a_light_and_restoring_it(self):
        matches = [r for r in self.routes if r["displayName"] == LIGHT]
        self.assertEqual(len(matches), 1, f"expected one light named {LIGHT!r}")
        native = matches[0]["nativeId"]
        original = self.attributes(native)["power"]["value"]
        flipped = "OFF" if original == "ON" else "ON"

        def switch(value):
            reply = self.worker.dispatch(native, "power/turn-on" if value == "ON" else "power/turn-off")
            self.assertEqual(reply.get("result"), {"outcome": "completed"}, reply)

        def settles_at(value, deadline_s=10):
            deadline = time.monotonic() + deadline_s
            while time.monotonic() < deadline:
                if self.attributes(native)["power"]["value"] == value:
                    return True
                time.sleep(0.2)  # Polling a real device's state, not waiting for our own code.
            return False

        self.addCleanup(lambda: self.worker.dispatch(native, "power/turn-on" if original == "ON" else "power/turn-off"))
        switch(flipped)
        self.assertTrue(settles_at(flipped), f"{LIGHT} did not report {flipped}")
        switch(original)
        self.assertTrue(settles_at(original), f"{LIGHT} did not report {original}")


if __name__ == "__main__":
    unittest.main()
