"""L1: ``Context.store_media`` follows the media contract (architecture plan
§10): ``media/create``, write the host-owned file, ``media/commit`` with the
SHA-256. The host side is a fake that checks what a real host checks.

    python -m unittest discover -s sdk/python/tests
"""

import asyncio
import hashlib
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import portos_sdk  # noqa: E402

PNG = b"\x89PNG\r\n\x1a\nnot really an image"


class FakeHost:
    """Answers media requests the way the host's store does."""

    def __init__(self, test, refuse=None):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)
        self.refuse = refuse
        self.calls = []
        self.pending = {}

    async def request(self, method, params, timeout):
        self.calls.append((method, params))
        if method == "media/create":
            if self.refuse:
                raise self.refuse
            media_id = f"{len(self.calls):032x}"
            path = self.dir / media_id
            path.write_bytes(b"")
            self.pending[media_id] = params
            return {"mediaId": media_id, "path": str(path)}
        if method == "media/commit":
            declared = self.pending.pop(params["mediaId"])
            data = (self.dir / params["mediaId"]).read_bytes()
            if declared["instanceId"] != params["instanceId"] or len(data) != declared["byteLength"]:
                raise portos_sdk.RpcError(portos_sdk.INVALID_PARAMS, "mismatch", reason="MEDIA_MISMATCH")
            if hashlib.sha256(data).hexdigest() != params["sha256"]:
                raise portos_sdk.RpcError(portos_sdk.INVALID_PARAMS, "sha mismatch", reason="MEDIA_MISMATCH")
            return {
                "mediaId": params["mediaId"],
                "mimeType": declared["mimeType"],
                "byteLength": len(data),
                "sha256": params["sha256"],
                "url": "portos-media:" + params["mediaId"],
                "expiresAt": 0,
            }
        raise AssertionError(method)


class StoreMediaTests(unittest.TestCase):
    def test_bytes_are_written_to_the_destination_and_committed_with_their_hash(self):
        host = FakeHost(self)
        ctx = portos_sdk.Context(host, "camera", str(host.dir), media=True)
        self.assertTrue(ctx.supports_media())
        obj = asyncio.run(ctx.store_media("image/png", PNG))
        self.assertEqual(obj["url"], "portos-media:" + obj["mediaId"])
        self.assertEqual((obj["mimeType"], obj["byteLength"]), ("image/png", len(PNG)))
        self.assertEqual([m for m, _ in host.calls], ["media/create", "media/commit"])
        self.assertEqual(host.calls[0][1], {"instanceId": "camera", "mimeType": "image/png", "byteLength": len(PNG)})
        self.assertEqual(host.calls[1][1]["sha256"], hashlib.sha256(PNG).hexdigest())
        self.assertEqual((host.dir / obj["mediaId"]).read_bytes(), PNG)

    def test_a_host_without_a_store_is_unsupported_and_nothing_is_sent(self):
        host = FakeHost(self)
        ctx = portos_sdk.Context(host, "camera", str(host.dir))
        self.assertFalse(ctx.supports_media())
        with self.assertRaises(portos_sdk.RpcError) as e:
            asyncio.run(ctx.store_media("image/png", PNG))
        self.assertEqual(e.exception.code, portos_sdk.UNSUPPORTED)
        self.assertEqual(host.calls, [])

    def test_a_refusal_from_the_host_reaches_the_plugin_typed(self):
        refusal = portos_sdk.RpcError(portos_sdk.OVERLOADED, "quota", reason="MEDIA_QUOTA_EXCEEDED")
        host = FakeHost(self, refuse=refusal)
        ctx = portos_sdk.Context(host, "camera", str(host.dir), media=True)
        with self.assertRaises(portos_sdk.RpcError) as e:
            asyncio.run(ctx.store_media("image/png", PNG))
        self.assertIs(e.exception, refusal)

    def test_the_handshake_capability_reaches_the_context(self):
        class Camera(portos_sdk.Instance):
            async def start(self, ctx, config):
                self.ctx = ctx

        async def start(capabilities):
            camera = Camera()
            worker = portos_sdk._Worker(camera, "1.0.0")
            init = {"supportedProtocolVersions": [1], "hostVersion": "t", "generationId": "g"}
            if capabilities is not None:
                init["hostCapabilities"] = capabilities
            await worker._call("initialize", init)
            await worker._call("instance/start", {"instanceId": "camera", "dataDirectory": ".", "config": {}})
            return camera.ctx.supports_media()

        self.assertTrue(asyncio.run(start({"media": True})))
        self.assertFalse(asyncio.run(start({"media": "yes"})))
        self.assertFalse(asyncio.run(start(None)))


if __name__ == "__main__":
    unittest.main()
