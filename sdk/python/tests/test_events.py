"""L1: ``Context.publish_event`` sends ``message/publish`` bound to its
instance, and a refusal from the host reaches the plugin typed.

    python -m unittest discover -s sdk/python/tests
"""

import asyncio
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import portos_sdk  # noqa: E402


class FakeHost:
    def __init__(self, refuse=None):
        self.refuse = refuse
        self.calls = []

    async def request(self, method, params, timeout):
        self.calls.append((method, params))
        if self.refuse:
            raise self.refuse
        return {"accepted": True}


class PublishEventTests(unittest.TestCase):
    def test_the_event_is_sent_for_this_instance(self):
        host = FakeHost()
        ctx = portos_sdk.Context(host, "porch", ".")
        asyncio.run(ctx.publish_event("bell", "doorbell/pressed", {"count": 1}))
        asyncio.run(ctx.publish_event("bell", "doorbell/pressed"))
        self.assertEqual(
            host.calls,
            [
                ("message/publish", {"instanceId": "porch", "nativeId": "bell", "name": "doorbell/pressed", "body": {"count": 1}}),
                ("message/publish", {"instanceId": "porch", "nativeId": "bell", "name": "doorbell/pressed", "body": {}}),
            ],
        )

    def test_a_refusal_from_the_host_reaches_the_plugin_typed(self):
        refusal = portos_sdk.RpcError(portos_sdk.DENIED, "not shared", reason="NOT_SHARED")
        ctx = portos_sdk.Context(FakeHost(refuse=refusal), "porch", ".")
        with self.assertRaises(portos_sdk.RpcError) as e:
            asyncio.run(ctx.publish_event("bell", "doorbell/pressed"))
        self.assertIs(e.exception, refusal)


if __name__ == "__main__":
    unittest.main()
