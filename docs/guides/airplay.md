# AirPlay receivers from the command line

The `airplay` plugin makes every AirPlay receiver on your network a Port OS device: an Apple TV, a HomePod, an AirPlay speaker such as a Sonos, a TV with AirPlay, a Fire TV, or a Mac. Each one reports whether it can be reached, with its name, manufacturer and model. You can then see them with `portos devices list`, from a daemon, or from an AI coding tool through `portos mcp`. Everything stays on your network: the plugin finds receivers with mDNS and reads what they say about themselves directly, never through an Apple service.

**The plugin only finds receivers and reports whether they can be reached.** It cannot change the volume, play, pause or stream anything. An AirPlay 2 receiver accepts those commands only from a sender that has paired with it the way HomeKit accessories pair (SRP-6a, Ed25519 and X25519 keys) and then talks over a session encrypted with ChaCha20-Poly1305. That is not practical in a plugin that uses only Python's standard library, so it is left out rather than half done. To control a receiver, use a plugin for its own protocol where there is one, such as the [Google Cast plugin](google-cast.md) for a TV that also has Chromecast built in.

> **Status (development builds).** The plugin is in this repository (`plugins/airplay`) and runs with the system Python (3.9 or newer, standard library only). Packaged, signed releases with a managed Python arrive with M6. Until then, install it from a checkout as shown below.

## 1. Install the plugin

From a checkout of this repository, put the plugin and the Port OS Python SDK together in one release directory, then install it:

```sh
portos init
mkdir airplay-release
cp -r plugins/airplay/. airplay-release/
cp -r sdk/python/portos_sdk airplay-release/portos_sdk
portos plugin install --from airplay-release
```

Development builds run only plugins you allow. In `config/portos.toml`, allow unsigned plugins (or [sign the release](cli.md#plugin-signatures)) and the system Python:

```toml
[plugins]
allow_unsigned = true

[runtimes.python]
allow_system_python = true
```

## 2. Create the instance

There is nothing to pair: receivers announce themselves on the local network and answer anyone who asks what they are. Write `config/instances.d/airplay.toml`:

```toml
schema_version = 1

[instance]
id = "airplay"
plugin = "airplay"
version = "0.1.0"

[config]
```

With an empty `[config]` the plugin finds receivers itself. To list receivers from the command line first, run `python airplay-release/airplay_discovery.py`.

| Key | Default | Meaning |
|---|---|---|
| `hosts` | none | Addresses of the receivers to use, such as `["192.168.1.40"]` or `["192.168.1.40:7000"]`. When set, the plugin does not look for receivers. Use it on networks that block mDNS. |
| `discovery_timeout_ms` | `3000` | How long to wait for receivers to answer the mDNS query. |
| `request_timeout_ms` | `5000` | How long to wait for a receiver. |
| `poll_interval_ms` | `30000` | How often to look for receivers and check that each one can be reached. `0` turns polling off. |

## 3. See your receivers

```sh
portos devices list --interface connectivity
portos devices show "Living Room"
```

Without a daemon, each command starts the plugin, finds the receivers, runs and stops again, which takes a few seconds. Run `portos daemon` to keep it warm and to have changes reported as they happen.

| Interface | Messages | Attributes |
|---|---|---|
| `connectivity` | none | `reachability` (`OK` or `UNREACHABLE`) |

- `portos devices show` checks the receiver there and then. A receiver that cannot be reached fails with `DEVICE_UNREACHABLE` instead of showing `UNREACHABLE`; `portos devices list` shows it as `unavailable`.
- With polling on, a receiver that becomes unreachable, or reachable again, is reported within one poll interval.

### Name, manufacturer and model

The plugin asks each receiver for `GET /info` on its AirPlay port (usually 7000), which answers with a property list that gives its name, manufacturer, model and device ID. The request changes nothing on the receiver. Some receivers, such as a Mac or a receiver that asks for a password, refuse it (HTTP 403); then the plugin uses what the receiver announces over mDNS instead. Apple's own receivers often name no manufacturer; when the model starts with `AppleTV`, `AudioAccessory`, `MacBook`, `iMac` or `Mac`, the manufacturer is `Apple`.

Each receiver says what kind of device it is, from its model and manufacturer. Port OS Cloud uses it when you share the instance.

| Receiver | Model or manufacturer | Kind |
|---|---|---|
| Apple TV | model `AppleTV...` | `STREAMING_DEVICE` |
| HomePod | model `AudioAccessory...` | `SPEAKER` |
| Mac | model `Mac...`, `MacBook...` or `iMac...` | `COMPUTER` |
| Fire TV | model `AFT...`, or manufacturer Amazon | `STREAMING_DEVICE` |
| AirPlay speaker or AV receiver | Sonos, Bose, Bang & Olufsen, Bowers & Wilkins, Bluesound, Denon, Marantz, Yamaha, Libratone, Harman, JBL, Polk, Naim, Devialet, Klipsch and others | `SPEAKER` |
| Roku TV | manufacturer Roku, and a model that says TV | `TELEVISION` |
| Roku player | manufacturer Roku | `STREAMING_DEVICE` |
| TV with AirPlay | TCL, Samsung, LG, Sony, Vizio, Hisense, Philips, Panasonic, Toshiba, Sharp, Insignia and others, or a model that says TV | `TELEVISION` |
| Anything else | | `SPEAKER` |

A receiver's ID comes from its AirPlay device ID, for example `airplay/aa-bb-cc-00-11-22`. It stays the same when the receiver gets a new IP address or a new name. A receiver given in `hosts` that cannot be reached when the plugin starts has no device ID yet, so it is named by its address, such as `airplay/host-192-168-1-40-7000`, until it answers. A discovered receiver that stops answering is listed as `unavailable`, and stays listed until the daemon restarts, because mDNS answers are easily lost on Wi-Fi.

From an AI coding tool, add `portos mcp` as described in the [CLI guide](cli.md#use-from-an-ai-coding-tool-portos-mcp); the receivers appear to it as devices.

## Troubleshooting

The plugin's typed errors are in the [error reference](../reference/errors.md#device_unreachable).

| What you see | Why | What to do |
|---|---|---|
| No AirPlay receivers in `portos devices list`, and the instance is `degraded` | No receiver answered the mDNS query. Some routers and guest networks block it, and a VPN can take the query to another network. | Check that the computer is on the same network as the receivers, then set `hosts`. |
| Exit code 1, `DEVICE_UNREACHABLE` | The receiver is off, asleep without network standby, or changed its address. | Turn it on. With `hosts`, check the address. |
| Exit code 7, `NOT_FOUND` | No receiver has that ID or name. | Use `portos devices list` and pass a route ID. |
| A receiver is named by its address and has no model | It was given in `hosts`, and could not be reached when the plugin looked. | Turn it on; it is described the next time the plugin looks. |

## Limits

- Discovery and reachability only: no volume, playback, streaming or screen mirroring, because AirPlay 2 control needs HomeKit pairing and an encrypted session (see the start of this guide).
- A receiver is reachable when it accepts a connection on its AirPlay port. That says the receiver is on the network, not that it would play: a TV in standby may still accept connections.
- Discovery uses IPv4 only. A receiver that announces only an IPv6 address is not found.
- AirPlay speaker groups and stereo pairs are not exposed; each receiver is its own Port OS device.
