# Roku TVs and streaming players from the command line

The `roku` plugin makes every Roku device on your network a Port OS device: a Roku TV, a Roku streaming stick or box, or a Roku soundbar. Each one is an `application-launcher` (start and leave apps) and a `media-player` (play, pause, rewind, fast-forward). A Roku TV is also a `speaker` (volume up and down) and has `power`; a Roku soundbar is also a `speaker`. You can then control them with `portos devices control`, from a daemon, or from an AI coding tool through `portos mcp`. Everything stays on your network: the plugin finds devices with SSDP and talks to them directly over Roku's External Control Protocol (ECP, HTTP on port 8060), never through a Roku service.

> **Status (development builds).** The plugin is in this repository (`plugins/roku`) and runs with the system Python (3.9 or newer, standard library only). Packaged, signed releases with a managed Python arrive with M6. Until then, install it from a checkout as shown below.

## 1. Let the Roku be controlled over the network

Recent Roku OS versions decide with a setting whether apps on your network may control the device. On each Roku, with its remote:

1. Open **Settings › System › Advanced system settings › Control by mobile apps**.
2. Select **Network access** and set it to **Permissive** (on Roku OS versions that offer it, **Enabled** works too).

With **Limited**, the Roku answers but refuses commands: the plugin reports `DENIED` with reason `ECP_LIMITED`. With **Disabled**, nothing answers on port 8060 and the plugin cannot find the device at all.

On a Roku TV, also turn on **Settings › System › Power › Fast TV start** if you want to turn the TV on with Port OS. Without it, a TV that is off is off the network too.

## 2. Install the plugin

From a checkout of this repository, put the plugin and the Port OS Python SDK together in one release directory, then install it:

```sh
portos init
mkdir roku-release
cp -r plugins/roku/. roku-release/
cp -r sdk/python/portos_sdk roku-release/portos_sdk
portos plugin install --from roku-release
```

Development builds run only plugins you allow. In `config/portos.toml`, allow unsigned plugins (or [sign the release](cli.md#plugin-signatures)) and the system Python:

```toml
[plugins]
allow_unsigned = true

[runtimes.python]
allow_system_python = true
```

## 3. Create the instance

There is nothing to pair: ECP accepts commands from anything on the local network that the setting above allows. Write `config/instances.d/roku.toml`:

```toml
schema_version = 1

[instance]
id = "roku"
plugin = "roku"
version = "0.1.0"

[config]
```

With an empty `[config]` the plugin finds devices itself. To list devices and the apps installed on each from the command line first, run `python roku-release/roku_discovery.py`.

| Key | Default | Meaning |
|---|---|---|
| `hosts` | none | Addresses of the devices to use, such as `["192.168.1.40"]` or `["192.168.1.40:8060"]`. When set, the plugin does not look for devices. Use it on networks that block SSDP. |
| `discovery_timeout_ms` | `3000` | How long to wait for devices to answer the SSDP search. |
| `request_timeout_ms` | `5000` | How long to wait for a device. |
| `poll_interval_ms` | `15000` | How often to look for devices and read their state, to pick up changes made elsewhere, such as with the remote or the Roku app on a phone. `0` turns polling off. |

## 4. Control your devices

```sh
portos devices list
portos devices show "Living Room TV"
portos devices control "Living Room TV" application-launcher launch-application --body '{"catalogVendorId": 0, "applicationId": "12"}'
portos devices control "Living Room TV" media-player pause
portos devices control "Living Room TV" speaker adjust-volume --body '{"volumeDelta": -5}'
portos devices control "Living Room TV" power turn-off
```

Without a daemon, each command starts the plugin, finds the devices, runs and stops again, which takes a few seconds. Run `portos daemon` to keep it warm.

| Interface | Messages (body) | Attributes |
|---|---|---|
| `application-launcher` | `launch-application` (`{"catalogVendorId": 0, "applicationId": "12", "data"?: "contentId=...&mediaType=..."}`), `stop-application` (`{"catalogVendorId": 0, "applicationId": "12"}`) | `application-list` (the installed apps), `current-application` (the app in front; empty on the home screen) |
| `media-player` | `play`, `pause`, `rewind`, `fast-forward` | `playback-state` (`PLAYING`, `PAUSED`, `STOPPED`, `LOADING`), `now-playing` (`active`, and the app and position when something plays) |
| `speaker` (Roku TVs and soundbars) | `adjust-volume` (`{"volumeDelta": -100-100}`) | none |
| `power` (Roku TVs) | `turn-on`, `turn-off` | `power` (`ON` or `OFF`) |

- Apps are named by their Roku app ID, such as `12` (Netflix) or `837` (YouTube), with `catalogVendorId` always `0`, Roku's own catalog. `application-list` gives only the IDs; `roku_discovery.py` prints each app's name beside its ID. On a Roku TV the inputs are apps too, such as `tvinput.hdmi1`. An app that is not installed is `NOT_FOUND`, and nothing is sent.
- `data` passes launch parameters to the app, for apps that support deep linking, as a query string such as `contentId=abc&mediaType=movie`.
- `stop-application` presses Home, which leaves the app; ECP has no other way to close one. For an app that is not in front it does nothing.
- The remote has one Play/Pause key, so `play` presses it only when the player is paused, and `pause` only when it plays: asking for the state the player is already in sends nothing. `play`, `pause`, `rewind` and `fast-forward` with nothing playing fail with `CONFLICT` and send nothing.
- `rewind` and `fast-forward` press the remote's rewind and fast-forward keys: each press steps through the player's scan speeds. ECP has no stop, next or previous key, so `media-player` has no `stop`, `next` or `previous`.
- `adjust-volume` presses Volume Up or Volume Down once per step of `volumeDelta`, at most 20 times. A Roku does not report its volume or whether it is muted, so there is no `set-volume` or `set-mute`, and no `volume` or `muted` attribute. A streaming stick or box has no `speaker`: its remote sets the TV's volume over HDMI-CEC or infrared, which ECP cannot reach.
- `turn-off` puts a Roku TV in standby. A TV in standby, with its screen off, reads `OFF`.

Each device says what kind of device it is: a Roku TV is a `TELEVISION`, a Roku soundbar or speaker a `SPEAKER`, and a stick or box a `STREAMING_DEVICE`. Each also reports its manufacturer and model (a Roku TV's manufacturer is the TV's brand). Port OS Cloud uses them when you share the instance.

A device's ID comes from its serial number, for example `roku/x00400abcdef`. It stays the same when the device gets a new IP address or name. A device that stops answering is listed as `unavailable`; a device that answered once stays listed until the daemon restarts, because SSDP answers are easily lost on Wi-Fi.

From an AI coding tool, add `portos mcp` as described in the [CLI guide](cli.md#use-from-an-ai-coding-tool-portos-mcp); the devices appear to it as devices.

## Troubleshooting

The plugin's typed errors are in the [error reference](../reference/errors.md#roku).

| What you see | Why | What to do |
|---|---|---|
| No Roku devices in `portos devices list`, and the instance is `degraded` | No device answered the SSDP search. **Control by mobile apps** may be **Disabled**, or the router, a guest network or a VPN keeps the search from the devices. | Set **Network access** to **Permissive** (step 1), check that the computer is on the same network as the devices, then set `hosts`. |
| Exit code 8, `ECP_LIMITED` | **Control by mobile apps** is set to **Limited**: the Roku answers but refuses commands. Nothing changed. | Set **Network access** to **Permissive** (step 1). |
| Exit code 1, `DEVICE_UNREACHABLE` | The device is off (a Roku TV without **Fast TV start**), its network access is **Disabled**, or it changed its address. Nothing was sent. | Turn it on, or check the setting. With `hosts`, check the address. |
| Exit code 7, `NO_MEDIA_SESSION` | `play`, `pause`, `rewind` or `fast-forward` with nothing playing. | Start something first, for example with `launch-application`. |
| Exit code 6 | The device stopped answering after it received the command, or after some of the presses of `adjust-volume`. It may have acted. | Check with `portos devices show` before retrying. |

## Limits

- ECP has no authentication. Anything on your network that the **Control by mobile apps** setting allows can control the Roku, and anything that answers on a device's address is believed. That is the same trust the Roku mobile app has.
- Volume is changed one key press at a time and cannot be read back, so Port OS cannot set an exact level or mute.
- A Roku's apps are named only by ID in `application-list`, because the catalog's application reference has no name.
