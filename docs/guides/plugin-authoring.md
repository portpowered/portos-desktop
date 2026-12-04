# Writing a plugin in Python

A plugin connects Port OS to devices it does not know about. This guide builds a small plugin, a lamp that keeps its state in a file, then installs it and controls it with `portos`. Every step is run by the docs tests, so the commands and output here are what you will see.

> **Status (development builds).** Python plugins run with the system Python (3.9 or newer) until the managed runtime arrives (M6). The plugin protocol and SDK may still change before Release 2; the [Philips Hue plugin](../../plugins/philips-hue) is a complete example that tracks them.

## How a plugin works

A plugin is a release directory with a manifest (`plugin.toml`) and a worker. For each configured instance, the runtime starts one worker process and talks to it with JSON-RPC over stdin and stdout. The worker reports its devices, which are called *routes*: each has a native ID, a name, the capability interfaces it offers, such as `power`, and attributes, such as `power = ON`. Port OS sends it messages such as `power/turn-off`.

The Python SDK (`portos_sdk`, in `sdk/python` in this repository) handles the protocol, so a worker is one class. The SDK uses only the standard library.

## 1. Create the release directory

From a checkout of this repository:

```sh test
portos init
mkdir my-lamp
cp -r sdk/python/portos_sdk my-lamp/portos_sdk
```

The worker imports `portos_sdk` from beside itself; there is nothing to `pip install`.

## 2. Write the manifest

`my-lamp/plugin.toml`:

```toml file=./my-lamp/plugin.toml
manifest_version = 1

[plugin]
id = "my-lamp"
version = "0.1.0"
name = "My lamp"

[protocol]
minimum = 1
maximum = 1
transport = "stdio-jsonrpc"

[runtime]
kind = "python"
python = "3.9"
entrypoint = "worker.py"

[instance]
config_schema = "config.schema.json"
```

The [configuration reference](../reference/config.md#pluginsidversionplugintoml) lists every manifest key, including `[permissions]` for plugins that use the local network or secrets.

## 3. Describe the instance settings

Port OS checks each instance's `[config]` table against this JSON Schema before it starts the worker, so the worker gets only settings it understands. `my-lamp/config.schema.json`:

```json file=./my-lamp/config.schema.json
{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "name": { "type": "string", "minLength": 1 }
  }
}
```

## 4. Write the worker

`my-lamp/worker.py`:

```python file=./my-lamp/worker.py
"""A lamp that keeps its state in a file."""

import json
import os

from portos_sdk import NOT_FOUND, Instance, RpcError, message, route, run


class Lamp(Instance):
    async def start(self, ctx, config):
        self.ctx = ctx
        self.name = config.get("name", "Lamp")
        self.state_file = os.path.join(ctx.data_directory, "state.json")
        try:
            with open(self.state_file, encoding="utf-8") as f:
                self.on = json.load(f)["on"]
        except (OSError, ValueError, KeyError):
            self.on = True
        self.revision = 1

    async def enumerate_routes(self):
        return [route("lamp", self.name, {"power": "1.0"}, attributes=self.attributes())]

    async def query_attributes(self, native_id, names):
        if native_id != "lamp":
            raise RpcError(NOT_FOUND, f"no device {native_id!r}")
        return self.attributes()

    @message("power/turn-on")
    async def turn_on(self, native_id, msg):
        await self.set_power(True)

    @message("power/turn-off")
    async def turn_off(self, native_id, msg):
        await self.set_power(False)

    async def set_power(self, on):
        self.on = on
        with open(self.state_file, "w", encoding="utf-8") as f:
            json.dump({"on": on}, f)
        self.revision += 1
        await self.ctx.publish_attributes("lamp", self.revision, self.attributes())

    def attributes(self):
        return {"power": {"value": "ON" if self.on else "OFF"}}


if __name__ == "__main__":
    run(Lamp(), "0.1.0")
```

- `start` gets the instance's `[config]`. Return from it only when the routes can be listed. Raise `RpcError(INVALID_CONFIG, ...)` for settings the schema cannot catch.
- `enumerate_routes` returns every device. The native ID (`lamp`) must stay the same across restarts; Port OS combines it with the instance ID into the route ID `desk/lamp`.
- A `@message` handler returns `None` when the action completed.
- `publish_attributes` tells Port OS the new state. Increase the revision each time.
- `ctx.data_directory` is private to the instance and kept across restarts. Without a daemon, each `portos` command starts the worker again, so state the device does not report itself belongs there.

## 5. Install it

Development builds load only signed plugins and do not run the system Python unless you allow it. Add to `config/portos.toml`:

```toml file=config/portos.toml
[plugins]
allow_unsigned = true

[runtimes.python]
allow_system_python = true
```

Then install the release directory:

```sh test
portos plugin install --from my-lamp
portos plugin list                   # -> my-lamp 0.1.0
```

To distribute a plugin, sign it instead of allowing unsigned plugins; see [plugin signatures](cli.md#plugin-signatures).

## 6. Create an instance

`config/instances.d/desk.toml`:

```toml file=config/instances.d/desk.toml
schema_version = 1

[instance]
id = "desk"
plugin = "my-lamp"
version = "0.1.0"

[config]
name = "Desk lamp"
```

## 7. Try it

```sh test
portos config validate                         # -> Configuration is valid (1 instance).
portos devices list                            # -> desk/lamp
portos devices control "Desk lamp" power turn-off
portos devices show "Desk lamp"                # -> power = OFF
```

The lamp is now a Port OS device like any other: `portos daemon` keeps it running, and `portos mcp` offers it to AI coding tools (see the [CLI guide](cli.md)).

## Going further

- **Errors.** Raise `RpcError(code, message, reason=...)` with a code from `portos_sdk` (`UNAVAILABLE`, `DENIED`, `NOT_FOUND`, `UNSUPPORTED`, ...). The [error reference](../reference/errors.md) says what each means to users. If a command may have reached the device but you cannot tell whether it acted, for example because the connection dropped after sending, raise `OUTCOME_UNKNOWN`, never an error that invites a retry.
- **Secrets.** Declare names in the manifest (`[permissions] secrets = ["api-key"]`), read them with `await ctx.secret("api-key")`, and have users store them with `portos secrets set <instance> api-key`, which reads the value from stdin.
- **Images.** Return large images by URL instead of inline: `obj = await ctx.store_media("image/png", data)` hands the bytes to the host's media store and returns an object whose `url` is a `portos-media:` URL that local clients read with `media/get`. Only PNG, JPEG and WebP up to 32 MiB are stored, objects expire after 15 minutes, and `ctx.supports_media()` is false on a host without a store (then `store_media` raises `UNSUPPORTED`).
- **The network.** Set `[permissions] local_network = true` if the worker talks to devices on the local network.
- **Health.** Override `async def health(self)` to return `{"status": "degraded", "detail": "..."}` while the instance cannot do its job, such as when the device stops answering. The runtime asks every 30 seconds and shows the detail in `portos instances list`; return `{"status": "ok"}` once it recovers.
- **Events.** For something that happens rather than a value that changes, such as a doorbell press, call `await self.ctx.publish_event(native_id, "doorbell/pressed", body)`. It returns once Port OS has stored the event for Port OS Cloud, and raises an `RpcError` when it cannot, for example because the instance is not shared.
- **Checks the schema cannot make.** Override `async def validate_config(self, config)` and raise `RpcError(INVALID_CONFIG, "...")` to refuse settings, such as two lights with one ID. It runs before `start`, and the instance shows the reason in `portos instances list` until its settings change.
- **Slow commands.** Call `await self.ctx.progress("waiting for the device", 0.5)` from a message handler; `portos events` shows it while the command runs.
- **Changes made elsewhere.** Poll the device or listen for its events in a background task, call `publish_attributes` when something changes, and call `ctx.routes_changed(revision)` when devices appear or disappear.
- **Tests.** Drive the worker over stdio from `unittest`, against a fake device, as [`tests/python/test_philips_hue.py`](../../tests/python/test_philips_hue.py) does with a fake bridge.
- **The SDK.** Its [README](../../sdk/python/README.md) covers packaging details; the API is documented in `portos_sdk/__init__.py`.
- **A real device.** [Adding an integration](add-an-integration.md) is the path for a plugin in this repository: a template plugin, mapping to the catalog, a fake device for tests, and sharing with Port OS Cloud.
