# Add a new integration

An integration teaches Port OS a new kind of device or service, such as a brand of TV or a printer protocol. In this repository, each one is a Python plugin in `plugins/<id>/`. It runs inside the existing runtime, which already does the rest: it starts and supervises workers, checks their settings, and serves their devices to the CLI, local MCP, the local API and Port OS Cloud. A new integration usually changes no Rust code.

This guide is the path for adding one to this repository. [Writing a plugin in Python](plugin-authoring.md) teaches the SDK with a toy lamp; read it first if you have not written a plugin before.

## What you write

| You write | Where |
|---|---|
| The plugin: manifest, settings schema, worker, and the device protocol | `plugins/<id>/` |
| A fake device that speaks the same protocol, for tests | `tests/fixtures/<id>-device/` |
| Tests that drive the worker against the fake | `tests/python/test_<id>.py` |
| A guide for people who use it | `docs/guides/<id>.md` |

The runtime gives you the rest without any code: process supervision and restarts, settings validation, `portos devices`, `portos mcp`, secrets, a media store, sharing with Port OS Cloud, and attribute sync.

## 1. Start from the closest plugin

Copy the plugin that is most like your device, and rename it:

| Plugin | Copy it when your device... |
|---|---|
| [`roku`](../../plugins/roku) | ...is found on the local network (SSDP) and has a simple HTTP API. This is the smallest complete example. |
| [`sonos`](../../plugins/sonos) | ...speaks UPnP/SOAP, or groups devices that share some state. |
| [`google-cast`](../../plugins/google-cast) | ...is found with mDNS and speaks a binary protocol over TLS. |
| [`philips-hue`](../../plugins/philips-hue) | ...sits behind a hub or account that needs pairing and a stored secret. |
| [`airplay`](../../plugins/airplay) | ...can only be found and checked for reachability, not controlled. |
| [`ipp-printer`](../../plugins/ipp-printer) | ...does things with lasting effects that users must turn on first, such as printing. |

Every plugin has the same files:

| File | What it holds |
|---|---|
| `plugin.toml` | The manifest: `id`, `version`, `[runtime] kind = "python"`, and `[permissions] local_network = true` for devices on the network. The [configuration reference](../reference/config.md#pluginsidversionplugintoml) lists every key. |
| `config.schema.json` | A JSON Schema for the instance's `[config]`. Port OS checks it before the worker starts, so give every key a `description` and a range, and set `"additionalProperties": false`. |
| `<id>_<protocol>.py` | The device protocol: discovery, requests, parsing. It does not import the SDK, so tests and command-line tools can use it alone. |
| `worker.py` | The plugin itself: it maps the protocol onto Port OS routes, attributes and messages. |

Use only the Python standard library (3.9 or newer). Plugins are installed by copying a directory, so there is nothing to `pip install`; a new dependency needs a reason in the change description.

## 2. Map the device to Port OS

Port OS describes every device with *capability interfaces* from the Port OS catalog, such as `power`, `speaker`, `media-player` or `printer`. Each one has attributes (state, such as `power`) and messages (commands, such as `power/turn-off`). Use the catalog's interfaces rather than inventing your own: they are what the CLI, AI assistants and Port OS Cloud understand.

- **Interfaces and attributes.** `crates/portos-domain/src/catalog.rs` lists every attribute in the catalog. The full definitions, including value schemas and message bodies, are the YAML files in `api/ci/<interface>/1.0/` of the Port OS backend. Report attribute values exactly as the schema says, for example `{"value": "ON"}` for `power`.
- **Your own attributes.** An attribute the catalog does not define for one of the route's interfaces stays on this computer. `portos devices show` displays it, but Port OS Cloud never receives it. This is a good place for details only your plugin knows.
- **A missing interface.** If the catalog has nothing that fits, the interface has to be added to the Port OS backend first, as the `printer` interface was.
- **Reachability.** Add `connectivity` and report `reachability` as `OK` or `UNREACHABLE`, so people can tell an offline device from a missing value.
- **Native IDs.** Each device's native ID must stay the same across restarts, IP address changes and rediscovery. Use a serial number or UUID, never an address.
- **What it is.** Give `route()` the device's `ontological_types` (from the catalog, such as `["TELEVISION"]`, most specific first), its `manufacturer` and `model`, and its `mac_addresses`. `neighbor_mac(host)` reads a MAC address from this computer's neighbor table. Port OS uses MAC addresses to tell that two routes, perhaps from two different providers, are the same device.

## 3. Write the worker

Every network plugin here follows the same pattern:

1. `start` finds the devices and reads them, then starts a background poll.
2. `enumerate_routes` and `query_attributes` answer from what was read.
3. A command goes to the device, reads it back, and publishes the new state.
4. The poll finds devices that come and go, and changes made elsewhere, such as with a remote or a phone app. It calls `routes_changed` and `publish_attributes` only when something changed.

This skeleton is a device with a power switch. `my_device_api` stands for your protocol module: `discover` returns the devices found, `read_state` reads one, and `send` sends a command. Each raises `DeviceError` with `sent` set to whether the request may have reached the device.

```python
"""Port OS plugin for My Device."""

import asyncio
import sys
from typing import Any, Dict, Optional

import my_device_api
from my_device_api import DeviceError
from portos_sdk import NOT_FOUND, OUTCOME_UNKNOWN, UNAVAILABLE, Instance, RpcError, message, route, run

VERSION = "0.1.0"


class MyDevice(Instance):
    def __init__(self) -> None:
        self.ctx: Any = None
        self.devices: Dict[str, Dict[str, Any]] = {}  # native ID -> what discovery found
        self.states: Dict[str, Optional[Dict[str, Any]]] = {}  # None while it does not answer
        self.timeout = 5.0
        self.revision = 1
        self.routes_revision = 1
        self.poller: Optional["asyncio.Task[None]"] = None

    async def start(self, ctx, config):
        self.ctx = ctx
        self.timeout = config.get("request_timeout_ms", 5000) / 1000
        await self.refresh()
        interval = config.get("poll_interval_ms", 15000) / 1000
        if interval > 0:
            self.poller = asyncio.ensure_future(self.poll(interval))

    async def stop(self):
        if self.poller is not None:
            self.poller.cancel()

    async def health(self):
        if not self.devices:
            return {"status": "degraded", "detail": "no device answered on the local network"}
        return {"status": "ok"}

    # Reading devices

    async def refresh(self) -> None:
        for device in await asyncio.to_thread(my_device_api.discover, self.timeout):
            self.devices[device["serial"]] = device  # a device that missed one round is kept
        for native in self.devices:
            await self.read(native)

    async def read(self, native: str) -> None:
        try:
            self.states[native] = await asyncio.to_thread(my_device_api.read_state, self.devices[native]["host"], self.timeout)
        except DeviceError:
            self.states[native] = None

    def attributes(self, native: str) -> Dict[str, Any]:
        state = self.states.get(native)
        result: Dict[str, Any] = {"reachability": {"value": "OK" if state is not None else "UNREACHABLE"}}
        if state is not None:
            result["power"] = {"value": "ON" if state["on"] else "OFF"}
        return result

    def device_route(self, native: str) -> Dict[str, Any]:
        device = self.devices[native]
        return route(
            native,
            device["name"],
            {"power": "1.0", "connectivity": "1.0"},
            attributes=self.attributes(native),
            availability="ready" if self.states.get(native) is not None else "unavailable",
            manufacturer=device.get("manufacturer"),
            model=device.get("model"),
            mac_addresses=[device.get("mac")],
        )

    async def enumerate_routes(self):
        return [self.device_route(native) for native in self.devices]

    async def query_attributes(self, native_id, names):
        self.find(native_id)
        await self.read(native_id)
        return self.attributes(native_id)

    def find(self, native: str) -> Dict[str, Any]:
        if native not in self.devices:
            raise RpcError(NOT_FOUND, f"no device {native!r}")
        return self.devices[native]

    # Commands

    @message("power/turn-on")
    async def turn_on(self, native_id, msg):
        await self.command(native_id, "on")

    @message("power/turn-off")
    async def turn_off(self, native_id, msg):
        await self.command(native_id, "off")

    async def command(self, native: str, command: str) -> None:
        device = self.find(native)
        try:
            await asyncio.to_thread(my_device_api.send, device["host"], command, self.timeout)
        except DeviceError as e:
            if e.sent:
                # It may have acted: never invite a retry.
                raise RpcError(OUTCOME_UNKNOWN, f"{device['name']}: {e}") from None
            raise RpcError(UNAVAILABLE, f"{device['name']}: {e}", reason="DEVICE_UNREACHABLE") from None
        await self.read(native)
        self.revision += 1
        await self.ctx.publish_attributes(native, self.revision, self.attributes(native))

    # Changes made elsewhere

    async def poll(self, interval: float) -> None:
        while True:
            await asyncio.sleep(interval)
            before = {native: self.attributes(native) for native in self.devices}
            try:
                await self.refresh()
            except Exception as e:  # noqa: BLE001 - keep polling whatever one round hit
                print(f"my-device: poll failed: {e}", file=sys.stderr)
                continue
            if set(before) != set(self.devices):
                self.routes_revision += 1
                await self.ctx.routes_changed(self.routes_revision)
            for native in self.devices:
                if native in before and before[native] != self.attributes(native):
                    self.revision += 1
                    await self.ctx.publish_attributes(native, self.revision, self.attributes(native))


if __name__ == "__main__":
    run(MyDevice(), VERSION)
```

Rules every integration follows:

- **Never block the event loop.** Run network calls with `asyncio.to_thread`, and give each a timeout from the instance's settings.
- **Errors are typed.** Raise `RpcError(code, message, reason=...)` with a code from `portos_sdk`: `NOT_FOUND`, `UNAVAILABLE` (with a reason such as `DEVICE_UNREACHABLE`), `INVALID_PARAMS` for a bad message body (and send nothing), `CONFLICT`, `DENIED`. Every new `reason` needs an entry in [the error reference](../reference/errors.md), or the docs tests fail.
- **`OUTCOME_UNKNOWN`** is for a command that may have reached the device when you cannot tell whether it acted, for example because the answer was lost. Never raise an error that invites a retry in that case.
- **Lasting effects are opt-in.** Anything that spends something or cannot be undone, such as printing, stays off until the instance's settings allow it. The IPP plugin's `allow_print` is the model. Leave its messages out of the route while the setting is off.
- **Secrets** are declared in the manifest and read with `await ctx.secret(name)`. Never log them or put them in attributes.
- **Commands answer with a response message** when the interface defines one: return `{"header": {"namespace": ..., "name": "<message>-response", "version": "1.0"}, "body": {...}}` from the handler. Otherwise, return `None`.

[Writing a plugin in Python](plugin-authoring.md#going-further) covers settings checks, progress, events and media.

## 4. Test it against a fake device

Write a fake device in `tests/fixtures/<id>-device/fake_<id>.py`. It serves the device's protocol on `127.0.0.1`, records what it receives, and can be told to fail: refuse, hang up after a request, or stop answering. Write it from the protocol, not from your plugin's code, so the two cannot share a mistake.

Then copy the `Worker` helper from [`tests/python/test_roku.py`](../../tests/python/test_roku.py) into `tests/python/test_<id>.py`. It runs `worker.py` as a real subprocess, with the SDK beside it, and drives it over stdio the way the runtime does. Test at least:

- the routes, with their interfaces, attributes and native IDs;
- each message reaching the device, and a bad body sending nothing;
- a device that does not answer (`UNAVAILABLE`), and an answer lost after sending (`OUTCOME_UNKNOWN`);
- polling picking up a change made on the fake;
- discovery against a fake responder, including junk and duplicate replies.

```sh
python -m unittest discover -s tests/python -p "test_<id>.py"
```

Wait for state with a deadline loop, not a fixed sleep. Give each test its own temporary directory and ports, and stop every process you start. [TESTING.md](../development/TESTING.md) has the rules and a row per plugin suite; add yours.

## 5. Try it in the runtime

Put the plugin and the SDK together in one release directory, install it, and create an instance:

```sh
mkdir my-device-release
cp -r plugins/my-device/. my-device-release/
cp -r sdk/python/portos_sdk my-device-release/portos_sdk
portos plugin install --from my-device-release
portos instances create my-device --plugin my-device --version 0.1.0 --config '{}'
portos devices list
portos devices control "Desk lamp" power turn-off
```

Development builds need `allow_unsigned = true` and `allow_system_python = true` in `config/portos.toml`; see [getting started](getting-started.md#3-install-a-plugin). After a change, install the release again with `--force` and run `portos instances restart my-device`. With a daemon running, `portos events` shows each attribute the worker publishes, and `portos logs` shows what it prints on stderr.

## 6. Share it with Port OS Cloud

`portos cloud publish <instance>` shares an instance's devices, but Port OS Cloud admits a route only when a *Port OS Device profile* fits it. The profiles are in `PROFILES` in `crates/portos-runtime/src/cloud.rs`: `computer`, `media` (speakers, TVs, streaming devices) and `printer`. A route fits a profile when one of its ontological types is the profile's, or else when it has one of the profile's interfaces other than `connectivity`. Only the profile's interfaces are declared, and only their catalog attributes are sent.

A device that fits an existing profile, such as another kind of speaker, needs nothing more. A new kind of device, such as a lamp with `power`, stays on this computer until it has a profile. That is a change to `cloud.rs` and to the Port OS backend's Port OS Device plugin, made together.

## 7. Document it and land it

- Write `docs/guides/<id>.md`. Cover installing, the instance settings (a table of every key, its default and its meaning), the devices that appear, their attributes and messages, the limits, and troubleshooting. Tag the install steps `sh test` so the docs tests run them. To validate the guide's TOML examples, the docs tests need to know how to install the plugin: add its ID to `install_plugin` in `crates/portos/tests/docs.rs`.
- Link the guide from the README's documentation list and from [getting started](getting-started.md#python-plugins-from-this-repository).
- Add an entry per new error reason to [the error reference](../reference/errors.md), and a line to `CHANGELOG.md`.
- Run the whole gate: `cargo build --workspace`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`, and the Python suites with `python -m unittest discover -s tests/python`.

## Checklist

- [ ] `plugins/<id>/` with `plugin.toml`, `config.schema.json`, a protocol module and `worker.py`, using only the standard library
- [ ] Catalog interfaces and attributes, with `connectivity/reachability` and stable native IDs
- [ ] Manufacturer, model and MAC addresses on each route
- [ ] Typed errors, `OUTCOME_UNKNOWN` for lost answers, and lasting effects behind a setting
- [ ] A fake device and `tests/python/test_<id>.py`, with a row in TESTING.md
- [ ] A guide, error reference entries, and a CHANGELOG line
- [ ] `install_plugin` in `crates/portos/tests/docs.rs`
- [ ] A Port OS Device profile, if the device should reach Port OS Cloud and no existing profile fits
- [ ] The full gate passes
