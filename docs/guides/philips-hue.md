# Philips Hue lights from the command line

The `philips-hue` plugin makes every light on a Hue bridge a Port OS device. You can then switch, dim and color your lights with `portos devices control`, from a daemon, or from an AI coding tool through `portos mcp`. Everything stays on your network: the plugin talks only to the bridge address you configure, never to the Hue cloud.

> **Status (development builds).** The plugin is in this repository (`plugins/philips-hue`) and runs with the system Python (3.9 or newer). Packaged, signed releases with a managed Python arrive with M6. Until then, install it from a checkout as shown below.

## 1. Install the plugin

From a checkout of this repository, put the plugin and the Port OS Python SDK together in one release directory, then install it:

```sh test
portos init
mkdir hue-release
cp -r plugins/philips-hue/. hue-release/
cp -r sdk/python/portos_sdk hue-release/portos_sdk
portos plugin install --from hue-release
```

Development builds run only plugins you allow. In `config/portos.toml`, allow unsigned plugins (or [sign the release](cli.md#plugin-signatures)) and the system Python:

```toml file=config/portos.toml
[plugins]
allow_unsigned = true

[runtimes.python]
allow_system_python = true
```

## 2. Pair with the bridge

Press the round link button on top of the bridge and, within 30 seconds, run:

```sh
python hue-release/pair.py | portos secrets set hue application-key
```

`pair.py` finds the bridge on your local network (mDNS), asks it for a new application key and prints the key; `portos secrets set` stores it for the instance `hue` without echoing it. `pair.py` also prints the line to use in step 3, such as `bridge_host = "192.168.1.20"`, on the terminal.

- If the button was not pressed in time, `pair.py` exits with code 3: press it and run the command again.
- If several bridges answer, it lists them and exits with code 2. Pass the address of the one you want: `python hue-release/pair.py 192.168.1.20 | ...`.
- If none answers (some networks block mDNS), it exits with code 1. Find the address in the Hue app's bridge settings or your router's device list, and pass it as above.
- `python hue-release/pair.py --discover` only lists the bridges it finds.

The key is stored in `private/secrets/hue/application-key` in your Port OS home until operating-system key stores are supported. Anyone who can read that file can control your lights.

## 3. Create the instance

Write `config/instances.d/hue.toml`:

```toml
schema_version = 1

[instance]
id = "hue"
plugin = "philips-hue"
version = "0.1.0"

[config]
bridge_host = "192.168.1.20"
```

| Key | Default | Meaning |
|---|---|---|
| `bridge_host` | required | The bridge's address, or `host:port`. |
| `request_timeout_ms` | `5000` | How long to wait for the bridge. |
| `poll_interval_ms` | `10000` | How often to read the lights for changes made elsewhere, such as in the Hue app or with a wall switch. `0` turns polling off. |

Check it with `portos doctor`, which also confirms the key is stored.

## 4. Control your lights

```sh
portos devices list
portos devices control "Living room" power turn-off
portos devices control "Living room" brightness set-brightness --body '{"brightness": 40}'
portos devices control "Living room" color set-color --body '{"color": {"hue": 240, "saturation": 100, "brightness": 60}}'
portos devices control "Living room" color-temperature set-color-temperature --body '{"colorTemperatureInKelvin": 2700}'
portos devices show "Living room"
```

Without a daemon, each command starts the plugin, runs and stops again, which takes a moment. Run `portos daemon` to keep it warm; the daemon also polls the bridge so `devices show` reflects changes made elsewhere.

Each light offers the interfaces it supports: every light has `power`, dimmable lights add `brightness`, white-ambiance lights add `color-temperature`, and color lights add `color`.

| Interface | Messages (body) | Attributes |
|---|---|---|
| `power` | `turn-on`, `turn-off` | `power` (`ON` or `OFF`) |
| `brightness` | `set-brightness` (`{"brightness": 0-100}`; 0 turns the light off), `adjust-brightness` (`{"brightnessDelta": -100-100}`) | `brightness` (percent) |
| `color` | `set-color` (`{"color": {"hue": 0-360, "saturation": 0-100, "brightness": 0-100}}`) | `color` |
| `color-temperature` | `set-color-temperature` (`{"colorTemperatureInKelvin": n}`), `set-relative-color-temperature` (`{"percent": 0-100}`, 0 is warmest), `increase-color-temperature`, `decrease-color-temperature` (one tenth of the light's range) | `color-temperature-in-kelvin`, `relative-color-temperature` |

Values outside what a light can do are clamped to its range. Setting a brightness, color or color temperature also turns the light on.

A light's device ID comes from its Zigbee unique ID, for example `hue/00-17-88-01-00-aa-bb-01-0b`. It stays the same when the bridge renumbers lights or gets a new IP address. A light the bridge reports as unreachable is listed as `unavailable`.

From an AI coding tool, add `portos mcp` as described in the [CLI guide](cli.md#use-from-an-ai-coding-tool-portos-mcp); the lights appear to it as devices.

## Troubleshooting

Start with `portos doctor`: it reports invalid configuration and a missing application key before you run a command. The plugin's typed errors are in the [error reference](../reference/errors.md#philips-hue).

| What you see | Why | What to do |
|---|---|---|
| Exit code 7 and `warning: hue: ... no Hue application key` | The instance has no key, so it could not start. | Pair (step 2). |
| Exit code 7 and `... rejected the application key` | The key was deleted on the bridge, or belongs to another bridge. | Pair again. |
| `cannot reach the Hue bridge`: exit code 7 with a warning when the instance starts, or exit code 1 for a command to a running daemon | Wrong `bridge_host`, or the bridge is off or on another network. Nothing was sent. | Check the address in the Hue app. |
| Exit code 6 | The bridge stopped answering after it received the command. The light may have changed. | Check with `portos devices show` before retrying. |
| Exit code 1, `does not support` | The light lacks that interface (for example color on a white-only bulb). | See `portos devices show`. |

## Check a real bridge

A smoke test drives the plugin against your bridge. It only reads, unless you also name a light, which it switches to the opposite state and back:

```sh
PORTOS_HUE_BRIDGE=192.168.1.20 PORTOS_HUE_KEY=$(cat <home>/private/secrets/hue/application-key) PORTOS_HUE_LIGHT="Hallway"   python -m unittest discover -s tests/python -p "test_philips_hue_physical.py" -v
```

## Limits

- The plugin uses the bridge's local API over plain HTTP on your network (Hue API v1). Discovery happens only when you run `pair.py`; the plugin itself always uses the configured `bridge_host`, so if the bridge's address changes, update `bridge_host`. A DHCP reservation on your router avoids that.
- One bridge per instance. Create another instance file, with its own `id` and key, for a second bridge.
- Rooms, zones and scenes are not exposed yet; each light is its own device.
