"""L1: discovery never blocks on resolving this computer's own name.

Each discovery plugin (AirPlay, Google Cast, IPP, Hue, Roku, Sonos) looks up
its own IPv4 addresses to send multicast out of every interface. Resolving
the host name stalled for minutes on macOS CI runners, so the lookup runs
on a thread with a bounded wait. These tests inject a resolver that blocks
until released and check that callers come back in bounded time. Standard
library only:

    python -m unittest discover -s tests/python -p "test_local_addresses.py"
"""

import importlib.util
import sys
import threading
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
# Importing from the plugin directories must not leave bytecode in them:
# the directories are what get installed and signed.
sys.dont_write_bytecode = True

MODULES = {
    "airplay_discovery": REPO / "plugins" / "airplay",
    "cast_discovery": REPO / "plugins" / "google-cast",
    "ipp_discovery": REPO / "plugins" / "ipp-printer",
    "hue_discovery": REPO / "plugins" / "philips-hue",
    "roku_discovery": REPO / "plugins" / "roku",
    "sonos_discovery": REPO / "plugins" / "sonos",
}

# Far below the minutes a stalled resolver takes, far above a busy CI
# runner's scheduling noise.
BOUND = 5.0


def load(name, directory):
    if name in sys.modules:
        return sys.modules[name]
    sys.path.insert(0, str(directory))  # sonos_discovery imports sonos_upnp
    spec = importlib.util.spec_from_file_location(name, directory / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


class StalledResolver:
    """A resolver that answers ``answers`` in turn, blocking on each until
    released (all of them unless ``release`` is called first)."""

    def __init__(self, test, *answers, blocked=True):
        self.answers = list(answers)
        self.calls = 0
        self.gate = threading.Event()
        if not blocked:
            self.gate.set()
        test.addCleanup(self.gate.set)  # Lets the daemon thread finish.

    def __call__(self):
        self.calls += 1
        self.gate.wait()
        answer = self.answers.pop(0) if self.answers else []
        if isinstance(answer, Exception):
            raise answer
        return answer


def wait_for(predicate, deadline_s=BOUND):
    deadline = time.monotonic() + deadline_s
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.01)
    return predicate()


class AddressLookupTest(unittest.TestCase):
    def each(self):
        for name, directory in MODULES.items():
            with self.subTest(module=name):
                yield load(name, directory)

    def test_wait_is_bounded_by_the_timeout(self):
        for module in self.each():
            self.assertLessEqual(module.LOOKUP_TIMEOUT, 1.0)
            resolver = StalledResolver(self, ["192.0.2.7"])
            lookup = module.AddressLookup(resolver, timeout=0.2)
            start = time.monotonic()
            self.assertEqual(lookup.addresses(), [])
            self.assertLess(time.monotonic() - start, BOUND)

    def test_a_stalled_lookup_is_not_started_again_and_its_late_answer_is_used(self):
        for module in self.each():
            resolver = StalledResolver(self, ["192.0.2.7"])
            lookup = module.AddressLookup(resolver, timeout=0.2)
            self.assertEqual(lookup.addresses(), [])
            self.assertEqual(lookup.addresses(), [])
            self.assertEqual(resolver.calls, 1)
            resolver.gate.set()
            self.assertEqual(wait_for(lookup.addresses), ["192.0.2.7"])

    def test_the_last_answer_stands_while_a_new_lookup_stalls(self):
        for module in self.each():
            resolver = StalledResolver(self, ["192.0.2.7"], ["192.0.2.8"], blocked=False)
            lookup = module.AddressLookup(resolver, timeout=0.2)
            self.assertEqual(lookup.addresses(), ["192.0.2.7"])
            resolver.gate.clear()
            start = time.monotonic()
            self.assertEqual(lookup.addresses(), ["192.0.2.7"])
            self.assertLess(time.monotonic() - start, BOUND)

    def test_a_failed_lookup_means_no_addresses(self):
        for module in self.each():
            resolver = StalledResolver(self, OSError("no resolver"), blocked=False)
            lookup = module.AddressLookup(resolver, timeout=1.0)
            self.assertEqual(lookup.addresses(), [])

    def test_local_addresses_goes_through_the_bounded_lookup(self):
        for module in self.each():
            resolver = StalledResolver(self, ["192.0.2.7"])
            saved = module._LOCAL
            module._LOCAL = module.AddressLookup(resolver, timeout=0.2)
            try:
                start = time.monotonic()
                self.assertEqual(module.local_addresses(), [])
                self.assertLess(time.monotonic() - start, BOUND)
            finally:
                module._LOCAL = saved


if __name__ == "__main__":
    unittest.main()
