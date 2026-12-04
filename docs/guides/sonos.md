# Sonos speakers from the command line

The `sonos` plugin makes every Sonos player on your network a Port OS device. Each one is a `speaker` (volume and mute) and a `media-player` (play, pause, stop, next and previous). You can then control them with `portos devices control`, from a daemon, or from an AI coding tool through `portos mcp`. Everything stays on your network: the plugin finds players with SSDP and talks to each one's local UPnP API on port 1400, never through a Sonos service or account.

> **Status (development builds).** The plugin is in this repository (`plugins/sonos`) and runs with the system Python (3.9 or newer, standard library only). Packaged, signed releases with a managed Python arrive with M6. Until then, install it from a checkout as shown below.

## 1. Install the plugin

From a checkout of this repository, put the plugin and the Port OS Python SDK together in one release directory, then install it:

```sh
portos init
mkdir sonos-release
cp -r plugins/sonos/. sonos-release/
cp -r sdk/python/portos_sdk sonos-release/portos_sdk
portos plugin install --from sonos-release
```

Development builds run only plugins you allow. In `config/portos.toml`, allow unsigned plugins (or [sign the release](cli.md#plugin-signatures)) and the system Python:

```toml
[plugins]
allow_unsigned = true

[runtimes.python]
allow_system_python = true
```

## 2. Create the instance

There is nothing to pair: Sonos players accept commands from anything on the local network. Write `config/instances.d/sonos.toml`:

```toml
schema_version = 1

[instance]
id = "sonos"
plugin = "sonos"
version = "0.1.0"

[config]
```

With an empty `[config]` the plugin finds players itself. To list players from the command line first, run `python sonos-release/sonos_discovery.py`.

| Key | Default | Meaning |
|---|---|---|
| `hosts` | none | Addresses of the players to use, such as `["192.168.1.40"]` or `["192.168.1.40:1400"]`. When set, the plugin does not look for players. Use it on networks that block SSDP. |
| `discovery_timeout_ms` | `3000` | How long to wait for players to answer the SSDP search. |
| `request_timeout_ms` | `5000` | How long to wait for a player. |
| `poll_interval_ms` | `15000` | How often to look for players and read their state, to pick up changes made elsewhere, such as in the Sonos app or with a player's buttons. `0` turns polling off. |

## 3. Control your players

```sh
portos devices list
portos devices show "Living Room"
portos devices control "Living Room" speaker set-volume --body '{"volume": 20}'
portos devices control "Living Room" speaker adjust-volume --body '{"volumeDelta": -5}'
portos devices control "Living Room" speaker set-mute --body '{"mute": true}'
portos devices control "Living Room" media-player pause
portos devices control "Living Room" media-player next
```

Without a daemon, each command starts the plugin, finds the players, runs and stops again, which takes a few seconds. Run `portos daemon` to keep it warm.

| Interface | Messages (body) | Attributes |
|---|---|---|
| `speaker` | `set-volume` (`{"volume": 0-100}`), `adjust-volume` (`{"volumeDelta": -100-100}`), `set-mute` (`{"mute": true}`) | `volume` (percent), `muted` |
| `media-player` | `play`, `pause`, `stop`, `next`, `previous` | `playback-state` (`PLAYING`, `PAUSED`, `STOPPED`, `LOADING`), `now-playing` (`active`, and the title when something plays) |

- A player is named after its room, as in the Sonos app. A bonded satellite, such as a Sub, surround speakers or the second speaker of a stereo pair, is part of its room and not a device of its own. A Sonos Bridge or Boost is not listed.
- Volume and mute are each player's own, also when players are grouped.
- `play`, `pause`, `stop`, `next` and `previous` act on what the player's group plays, also when it was started from the Sonos app. The plugin sends them to the group's coordinator, so a command to any player in a group controls the whole group, as the Sonos app does. `playback-state` and `now-playing` are the group's.
- `play` and `pause` with nothing to resume or pause fail with `CONFLICT`, and the player changes nothing. `stop` with nothing playing succeeds. `next` and `previous` on a source without tracks, such as a radio station or a TV input, fail with `CONFLICT`.
- Playing a URL (`play-uri`) is not supported.

Each player is a `SPEAKER`, made by `Sonos`, with the model the player reports, such as `Sonos Roam 2`.

A player's ID comes from its Sonos ID, for example `sonos/rincon_000e58a0b1c201400`. It stays the same when the player gets a new IP address or you rename its room. A player that stops answering is listed as `unavailable`; a player that answered once stays listed until the daemon restarts, because SSDP answers are easily lost on Wi-Fi.

From an AI coding tool, add `portos mcp` as described in the [CLI guide](cli.md#use-from-an-ai-coding-tool-portos-mcp); the players appear to it as devices.

## Share with Port OS Cloud

To control your players through Port OS Cloud, [link this computer](connect-to-port-os.md), turn on the device client and share the instance:

```sh
portos cloud publish sonos
```

While the daemon is connected, each player's volume, mute and playback are sent to Port OS Cloud when the connection opens and whenever they change. `portos cloud unpublish sonos` stops sharing them.

## Troubleshooting

The plugin's typed errors are in the [error reference](../reference/errors.md#sonos).

| What you see | Why | What to do |
|---|---|---|
| No Sonos players in `portos devices list`, and the instance is `degraded` | No player answered the SSDP search. Some routers and guest networks block it, and a VPN can take the search to another network. | Check that the computer is on the same network as the players, then set `hosts`. |
| Exit code 1, `DEVICE_UNREACHABLE` | The player is off, out of battery, asleep, or changed its address. Nothing was sent. | Wake it, for example with its play button. With `hosts`, check the address. |
| Exit code 7, `NO_MEDIA_SESSION` | `play` or `pause` with nothing to resume or pause. | Start something in the Sonos app first. |
| Exit code 7, `UPNP_ERROR_701` | `next` or `previous` on a source that has no next or previous track. | Nothing to do; the player changed nothing. |
| Exit code 1, `UPNP_ERROR_` and a number | The player refused the command with that UPnP error code. It changed nothing. | Check the player in the Sonos app. |
| Exit code 6 | The player stopped answering after it received the command. It may have acted. | Check with `portos devices show` before retrying. |

## Limits

- Group volume is not exposed yet: `set-volume` sets one player, not the whole group.
- Grouping and ungrouping players, and choosing what to play, are done in the Sonos app.
- A player whose volume is fixed (a Port or Amp with fixed line-out) still lists `speaker`, and its volume commands may fail with a `UPNP_ERROR_` reason.
- Sonos players accept local commands without authentication, so anything on your network can control them. That is the same trust the Sonos app has.
