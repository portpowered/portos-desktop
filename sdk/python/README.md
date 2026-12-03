# Port OS Python plugin SDK

`portos_sdk` lets you write a Port OS plugin worker in Python. It handles the plugin protocol: newline-delimited JSON-RPC 2.0 on stdio, the handshake, instance binding, concurrent requests, host requests such as secrets and media, and shutdown. It uses only the standard library and needs Python 3.9 or newer.

Start with the [plugin-authoring guide](../../docs/guides/plugin-authoring.md), which builds, installs and controls a plugin step by step.

> **Status.** The SDK runs with the system Python for development (`[runtimes.python] allow_system_python = true`). The managed, locked `uv` runtime and wheel distribution arrive in M6.

## A plugin

```python
from portos_sdk import Instance, message, route, run


class Light(Instance):
    async def start(self, ctx, config):
        self.ctx = ctx
        self.on = True

    async def enumerate_routes(self):
        return [route("lamp", "Lamp", {"power": "1.0"}, attributes={"power": {"value": "ON" if self.on else "OFF"}})]

    @message("power/turn-off")
    async def turn_off(self, native_id, msg):
        self.on = False
        await self.ctx.publish_attributes(native_id, 2, {"power": {"value": "OFF"}})


if __name__ == "__main__":
    run(Light(), "0.1.0")
```

A handler returns `None` when the action completed, or a response message. Raise `RpcError(code, message)` with a code such as `NOT_FOUND` or `UNSUPPORTED` for a typed failure. Print diagnostics to stderr; stdout is reserved for the protocol.

Optional: override `validate_config(config)` to refuse settings the schema cannot (raise `RpcError(INVALID_CONFIG, ...)`; it runs before `start`), and `health()` to report a problem. From a message handler, `await ctx.progress("message", fraction)` reports how a slow command is going. The [plugin protocol reference](../../docs/reference/plugin-protocol.md) has every method.

## Packaging

Put the script and `plugin.toml` in the release directory, with `portos_sdk/` copied beside the script:

```toml
[runtime]
kind = "python"
python = "3.9"          # minimum version
entrypoint = "worker.py"
```

The runtime starts it as `python -E -s -B worker.py` with the instance data directory as the working directory. See the [configuration reference](../../docs/reference/config.md) for every manifest key and [`tests/fixtures/plugins/mock-light-python`](../../tests/fixtures/plugins/mock-light-python) for a complete plugin.

## Tests

```sh
python -m unittest discover -s sdk/python/tests
```
