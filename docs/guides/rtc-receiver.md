# This computer as a WebRTC receiver

The `rtc-receiver` plugin gives this computer a Port OS device with the `rtc-session` interface, so a caller can connect to it the way it connects to a camera. The caller sends a WebRTC offer; the computer answers, shows the caller's H.264 video in a window, plays the caller's audio on the speaker and, if you let it, sends its microphone back. A doorbell camera's live view relayed to this computer is the first use; an assistant that calls in to see and talk through the computer is the next.

Media goes straight between the caller and the plugin's worker over UDP. It never passes through the plugin's stdio, the daemon or Port OS Cloud.

> **Status (development builds).** The Windows and macOS archives and the Windows MSI include the plugin; both systems decode the video with the decoder they ship (Media Foundation, VideoToolbox). On Linux, build it from this repository (`crates/portos-rtc-receiver`): the Linux packages leave it out for now, because there it decodes video with an OpenH264 built from source, which Cisco's H.264 patent licence does not cover. Audio works on Windows and macOS; on Linux the audio stream is negotiated but nothing is played or captured.

## 1. Install the plugin

On Windows, install it from the folder the archive or the MSI put beside `portos.exe` (the archive's `plugins\rtc-receiver`, or `%LOCALAPPDATA%\Programs\PortOS\plugins\rtc-receiver`):

```powershell
portos plugin install --from "$env:LOCALAPPDATA\Programs\portos\plugins\rtc-receiver"
```

On macOS, install it from the archive's `plugins/rtc-receiver` (here the archive was unpacked to `~/.local/opt/portos`, as the [archive install guide](install-cli-archive.md) does):

```sh
portos plugin install --from ~/.local/opt/portos/plugins/rtc-receiver
```

On Linux, build the worker and put it in a release directory with the plugin's manifest:

```sh
cargo build --release -p portos-rtc-receiver
mkdir -p rtc-release/bin
cp crates/portos-rtc-receiver/plugin/* rtc-release/
cp target/release/portos-rtc-receiver-worker rtc-release/bin/   # portos-rtc-receiver-worker.exe on Windows
portos plugin install --from rtc-release
```

Development builds run only signed plugins unless `config/portos.toml` allows unsigned ones:

```toml
[plugins]
allow_unsigned = true
```

## 2. Create the instance

Write `config/instances.d/live.toml`:

```toml
schema_version = 1

[instance]
id = "live"
plugin = "rtc-receiver"
version = "0.1.0"
enabled = true

[config]
name = "This computer (live view)"
microphone = false
```

The instance has one device, `live/receiver`. Its settings:

| Key | Default | Meaning |
|---|---|---|
| `name` | `This computer (live view)` | The device's name, and the video window's title (with the session ID). |
| `show_window` | `true` | Show the video in a window. With `false` the video is received and counted but not shown. |
| `play_audio` | `true` | Play the caller's audio on the speaker. |
| `microphone` | `false` | Send the microphone to the caller. Off until you turn it on. |
| `speaker_device` | the default output | Play on the output device whose name contains this text (case is ignored). |
| `microphone_device` | the default input | Capture from the input device whose name contains this text. |
| `host_address` | the default route's address | The IP address offered to the caller as this computer's ICE candidate. Set it when the computer has several networks and the caller is on another one. |
| `debug_dump_dir` | none | Write each session's received video (`<session>.h264`) and audio (`<session>.received.wav`, `<session>.sent.wav`) to this directory. |

When a device name matches nothing, the session's log line lists the devices there are.

## 3. What the device does

The device takes three messages of `rtc-session` 1.0:

- `initiate-session-with-offer` carries a full SDP offer, with every ICE candidate in it (`iceMode` `FULL_OFFER`; trickle ICE is not supported). The response, `answer-generated-for-session`, carries the answer. The offer must ask for `SINGLE_PEER`. The session lasts `sessionDuration` seconds (60 if it names none, at most 3600).
- `disconnect-session` ends the session it names. The response is the device's state.
- `session-disconnected` is the event the device sends when a session ends: its time ran out, the caller went away, or someone closed the window. Only a published instance sends it on (to Port OS Cloud).

Its configuration says what it takes: H.264 video it receives (`RECVONLY`) and Opus audio both ways (`SENDRECV`).

Its attributes show whether media arrives:

| Attribute | Meaning |
|---|---|
| `active-sessions` | Sessions live now. |
| `frames-decoded` | Video frames decoded since the worker started. |
| `audio-packets-received` | Opus packets received from callers. |
| `audio-packets-sent` | Opus packets of the microphone sent to callers. |

```sh
portos devices show live/receiver
```

## 4. Connect a caller

A caller needs a full SDP offer and a way to send messages to the device:

- **On this computer:** `portos devices control live/receiver rtc-session initiate-session-with-offer --body-file offer.json --json` prints the answer. The offer file holds `{"sessionId": "...", "sessionDomain": "...", "offer": {"format": "SDP", "value": "<sdp>"}}`.
- **Through Port OS Cloud:** publish the instance (`portos cloud publish live`). The device is declared in the `computer` profile with its `rtc-session` interface, so a caller in Port OS Cloud can send it the same messages.

The Port OS backend's `port msg bridge` command is a short-lived test relay that does this for a camera: it opens a session with the camera and one with this device, and relays between them (`--to-local live/receiver` reaches the device through `portos devices control`).

## Limits

- One caller per session (`SINGLE_PEER`). Several sessions may run at once, each in its own window.
- Video is H.264 only. Windows decodes it with Media Foundation, macOS with VideoToolbox, Linux with OpenH264.
- Only a host candidate is offered: the caller must reach this computer's address directly, as on one network. There is no STUN or TURN.
- No audio on Linux yet.

## Troubleshooting

- **The answer comes but no video shows.** Read `frames-decoded`. If it stays at 0, the caller cannot reach this computer's address: set `host_address` to the address on the caller's network, and check that the firewall lets the worker take UDP.
- **No sound, or the wrong microphone.** Set `speaker_device` or `microphone_device`; the log (`portos logs`) lists the devices when a name matches none. `debug_dump_dir` writes what was received and sent, so you can tell a silent microphone from a network problem.
- **`INVALID_PARAMS` with reason `OFFER_INVALID` or `OFFER_REJECTED`.** The offer is not SDP this receiver can answer, for example one with no video or audio it supports. `SESSION_MODE_UNSUPPORTED` means the offer asked for a shared session.
- **`CONFLICT` with reason `SESSION_EXISTS`.** A session with that ID is still live; disconnect it or use another ID. `disconnect-session` for a session that has ended answers `NOT_FOUND` with reason `SESSION_NOT_FOUND`.
- **`UNAVAILABLE` with reason `NO_NETWORK` or `SOCKET`.** The computer has no network address to offer, or could not open a UDP socket.
