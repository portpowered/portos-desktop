# Get started: the daemon, the CLI and plugins

This guide takes you from a fresh `portos` binary to a running daemon with a plugin installed and a device you control from the command line. It is the short path. The [CLI guide](cli.md) and [running as a daemon or service](run-as-daemon.md) go into more detail.

The tagged steps here are run by the docs tests, so the commands and the output they show are what you will see.

## What you are setting up

- **`portos`** is one program. It is both the daemon and the command line you use to manage it.
- **The home** is one directory that holds everything `portos` knows: configuration, installed plugins, each instance's data and the installation identity. See [the home directory](cli.md#the-home-directory) for where it is and what is in it.
- **A plugin** connects Port OS to a kind of device, such as Google Cast or IPP printers. You install a *release* of it, which is a directory with a `plugin.toml`.
- **An instance** is one configured use of a plugin: a file in `config/instances.d/`. Its devices are called *routes*, and `portos devices` lists them.
- **The daemon** runs every instance's worker and keeps them running. Commands talk to it when it is running, and start a temporary runtime when it is not.

## 1. Get `portos`

Build it from a checkout of this repository (see [CONTRIBUTING.md](../../CONTRIBUTING.md)):

```sh
cargo build --workspace --release
# target/release/portos, and the bundled plugin's worker, target/release/portos-computer-use-worker
```

Or unpack the standalone archive and put `portos` on your `PATH`, as [installing the archive](install-cli-archive.md) describes. The archive also contains the bundled computer-use plugin, in `plugins/computer-use`.

## 2. Create the home

```sh test
portos init                      # -> Add instances in
portos status                    # -> daemon: not running
```

`portos init` writes `config/portos.toml` with every setting commented, and creates `config/instances.d/`. It uses the per-user default home unless you pass `--home <DIR>` or set `PORTOS_HOME`.

## 3. Install a plugin

Install a plugin release from its directory. This one is the bundled computer-use plugin (from the archive, it is `plugins/computer-use`):

```sh test
portos plugin install --from ./computer-use
portos plugin list               # -> computer-use 0.1.0
```

By default the runtime loads only plugins signed by a key you trust. For plugins you built yourself, either [sign them](cli.md#plugin-signatures) or allow unsigned plugins in `config/portos.toml`:

```toml file=config/portos.toml
[plugins]
allow_unsigned = true
```

### Python plugins from this repository

The device plugins in this repository's `plugins/` directory (Philips Hue, Google Cast, Sonos, Roku, AirPlay, IPP printers) are written in Python. To install one, copy it and the Port OS Python SDK into one release directory. For example, Google Cast:

```sh test
mkdir cast-release
cp -r plugins/google-cast/. cast-release/
cp -r sdk/python/portos_sdk cast-release/portos_sdk
portos plugin install --from cast-release
```

Until the managed Python runtime arrives (M6), Python plugins run with the system Python (3.9 or newer), and only if you allow it:

```toml file=config/portos.toml
[runtimes.python]
allow_system_python = true
```

Each plugin's guide gives its instance settings: [Philips Hue](philips-hue.md), [Google Cast](google-cast.md), [Sonos](sonos.md), [Roku](roku.md), [AirPlay](airplay.md), [IPP printers](ipp-printer.md) and the [RTC receiver](rtc-receiver.md).

## 4. Create an instance

An instance says which plugin release to run, and with what settings. Create one from the command line:

```sh test
portos instances create computer --plugin computer-use --version 0.1.0 --config '{"backend": "fake", "allowed_apps": ["fixture-app"]}'
```

This writes `config/instances.d/computer.toml`. You can also write the file yourself:

```toml
schema_version = 1

[instance]
id = "computer"
plugin = "computer-use"
version = "0.1.0"

[config]
backend = "fake"
allowed_apps = ["fixture-app"]
```

The `fake` backend pretends to be a desktop, so you can try everything here without giving `portos` control of your screen. Check the configuration, then list the devices:

```sh test
portos config validate           # -> Configuration is valid (1 instance).
portos devices list              # -> computer/computer
```

No daemon is running yet, so `devices list` starts a temporary runtime, runs the instance, answers and stops again. It prints a hint on stderr saying so.

## 5. Start the daemon

Start the daemon in a terminal:

```sh
portos daemon                    # logs to this terminal; Ctrl-C stops it
```

In another terminal:

```sh
portos status                    # daemon: running, instances: 1 configured, 1 ready
portos stop                      # stops it again
```

While the daemon runs:

- Every command uses it over local IPC. Commands are faster, and workers keep their state between commands. Pass `--no-ephemeral` to make a command fail (exit code 4) instead of starting a temporary runtime when no daemon is running.
- It applies changes to `config/` within about a second: a new, changed or deleted instance file starts, replaces or stops that instance. `portos config plan` shows what a change would do, and `portos config apply` applies it now. If the configuration becomes invalid, the daemon keeps running what it had and logs why.
- `portos instances restart <instance>` starts a new worker for one instance, for example after you reinstall its plugin with `portos plugin install --from <dir> --force`.
- If this computer is [linked to Port OS Cloud](connect-to-port-os.md), it holds the connection Port OS Cloud uses to reach the devices you share.

To start the daemon at login instead of in a terminal, run `portos service install`. [Running as a daemon or service](run-as-daemon.md) covers that, the Debian and macOS packages, and where the logs go.

## 6. Use the command line

Read a device's attributes and send it a command. A device can be named by its route ID, `instance/native-id`, its native ID or its exact display name:

```sh test
portos devices show computer     # -> session-state = idle
portos devices control computer computer-use start-session    # -> completed
```

The commands you will use most:

| Command | What it does |
|---|---|
| `portos status` | Whether the daemon is running, how many instances are ready, and the cloud link |
| `portos devices list` | Every device, with its interfaces and availability |
| `portos devices show <device>` | A device's current attributes |
| `portos devices control <device> <interface> <message>` | Send a command, such as `portos devices control "Living room" power turn-off`. Pass a body with `--body '<json>'` or `--body-file <path>` |
| `portos devices commands` | The daemon's recent commands and how each went |
| `portos instances list` | Each instance's state, device count and last error |
| `portos instances enable` / `disable` / `restart` / `delete` | Start, stop, restart or remove an instance |
| `portos events` | Instance status, configuration applies and attribute changes as they happen |
| `portos logs` | The daemon's log lines as it writes them |
| `portos doctor` | Checks the installation for problems, offline |

Add `--json` to any command for machine-readable output. Exit codes are listed in the [CLI guide](cli.md#exit-codes), and every command and flag is in the [CLI reference](../reference/cli.md).

To use your devices from an AI coding tool, run `portos mcp`; see [using Port OS from Codex or Claude Code](local-mcp-codex-claude.md).

## 7. Update or remove a plugin

- **A new version:** install the new release with `portos plugin install --from <dir>`, then change `version` in the instance files that should use it. The daemon picks up the change.
- **The same version again,** for example while you develop a plugin: install it with `--force`, then run `portos instances restart <instance>`.
- **Remove a release** that no instance file uses: `portos plugin remove <plugin> <version>`.
- **Remove an instance:** `portos instances delete <instance>`. Its secrets and data are kept.

## 8. Share devices with Port OS Cloud

Local control needs no account. To reach your devices from Port OS and connected AI assistants, link this computer and share the instances you choose:

```sh
portos cloud link                # shows a code to approve on the Port OS website
portos cloud publish computer    # shares this instance's devices
```

[Connecting to Port OS Cloud](connect-to-port-os.md) explains the link, `[device_client] enabled = true`, and what sharing sends.

## Next steps

- [Add a new integration](add-an-integration.md) to Port OS, for a kind of device it does not support yet.
- [Write a plugin in Python](plugin-authoring.md), a short walkthrough with a lamp that keeps its state in a file.
- If something does not work, see [troubleshooting](troubleshooting.md), or run `portos doctor`.
