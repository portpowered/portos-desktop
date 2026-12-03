"""Python mock light: the Python twin of the native mock light fixture
(crates/portos-testkit/src/mock_light.rs). Never published.

Config: ``lights = [{id, name}]`` (default: living-room, kitchen),
``fail_start``, ``exit_on_dispatch`` (simulates a crash mid-command),
``dispatch_delay_ms``. Power state persists in the instance data directory.
``config/validate`` refuses two lights with one ID; a delayed command
reports ``request/progress`` before it waits.
"""

import asyncio
import json
import os

from portos_sdk import INVALID_CONFIG, NOT_FOUND, Instance, RpcError, message, route, run


class MockLight(Instance):
    async def validate_config(self, config):
        seen = set()
        for light in config.get("lights", []):
            if light["id"] in seen:
                raise RpcError(INVALID_CONFIG, f"two lights have the ID {light['id']!r}")
            seen.add(light["id"])

    async def start(self, ctx, config):
        if config.get("fail_start"):
            raise RpcError(INVALID_CONFIG, "fail_start requested by test config")
        self.ctx = ctx
        self.lights = [(l["id"], l["name"]) for l in config.get("lights", [])] or [
            ("living-room", "Living room"),
            ("kitchen", "Kitchen"),
        ]
        self.exit_on_dispatch = bool(config.get("exit_on_dispatch"))
        self.delay = config.get("dispatch_delay_ms", 0) / 1000
        self.state_file = os.path.join(ctx.data_directory, "state.json")
        try:
            with open(self.state_file, encoding="utf-8") as f:
                saved = json.load(f)
        except (OSError, ValueError):
            saved = {}
        self.power = {light_id: saved.get(light_id, True) for light_id, _ in self.lights}
        self.revision = 1

    async def enumerate_routes(self):
        return [
            route(light_id, name, {"power": "1.0"}, attributes=attrs(self.power[light_id]))
            for light_id, name in self.lights
        ]

    async def query_attributes(self, native_id, names):
        if native_id not in self.power:
            raise RpcError(NOT_FOUND, f"no light {native_id!r}")
        return attrs(self.power[native_id])

    @message("power/turn-on")
    async def turn_on(self, native_id, msg):
        await self.set_power(native_id, True)

    @message("power/turn-off")
    async def turn_off(self, native_id, msg):
        await self.set_power(native_id, False)

    async def set_power(self, native_id, on):
        if self.delay:
            await self.ctx.progress("waiting", 0.0)
            await asyncio.sleep(self.delay)
        if self.exit_on_dispatch:
            os._exit(3)
        if native_id not in self.power:
            raise RpcError(NOT_FOUND, f"no light {native_id!r}")
        self.power[native_id] = on
        self.revision += 1
        with open(self.state_file, "w", encoding="utf-8") as f:
            json.dump(self.power, f)
        await self.ctx.publish_attributes(native_id, self.revision, attrs(on))


def attrs(on):
    return {"power": "on" if on else "off"}


if __name__ == "__main__":
    run(MockLight(), "0.1.0")
