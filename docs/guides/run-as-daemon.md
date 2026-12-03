# Run Port OS as a daemon or a service

`portos` works without anything running in the background: each command starts what it needs and stops again. A daemon keeps your devices connected between commands, so commands are faster and device state stays current. This guide covers the three ways to run one. The [CLI guide](cli.md#daemon-or-one-shot) explains how commands find it.

| Way | Starts | Stops | Good for |
|---|---|---|---|
| In a terminal: `portos daemon` | When you run it | Ctrl-C or `portos stop` | Trying things out, development |
| Per-user service: `portos service install` | At login, and again after a crash | `portos service uninstall` | A computer you use every day; a Raspberry Pi with lingering enabled |
| Installed service (installer) | At boot | The OS service manager | Desktop app customers (arrives with the installers, M4) |

All three run the same runtime on the same home, so you can move between them without losing configuration, plugin secrets, the installation identity or the Port OS Cloud link. Only one can own a home at a time: stop one before starting another.

## In a terminal

```sh
portos daemon                    # logs to this terminal; Ctrl-C stops it
portos stop                      # from another terminal
```

While it runs, the daemon applies valid changes to `config/` within about a second.

If this computer is [linked to Port OS Cloud](connect-to-port-os.md) and `[device_client] enabled = true`, the daemon also holds the connection Port OS Cloud uses to reach your shared devices. Commands run without a daemon never open it.

## As a per-user service

`portos service install` registers `portos daemon` for the current home with your operating system's service manager, using the `portos` binary you ran it with:

- **Linux:** a systemd user unit, `~/.config/systemd/user/portos.service`, enabled and started with `systemctl --user`.
- **macOS:** a launchd LaunchAgent, `~/Library/LaunchAgents/com.portoperatingsystem.portos.plist`, loaded with `launchctl`.
- **Windows:** a Task Scheduler logon task, `PortOS\daemon`, created with `schtasks` from `<home>\service\portos-task.xml` (see below).

See what it would do first; this changes nothing:

```sh
portos service install --dry-run
```

Then install it. Stop a daemon you started in a terminal first, or the command exits with code 5:

```sh
portos stop
portos service install
portos status                    # the daemon now answers
```

The service starts again after a crash. A Linux user service runs while you are logged in; to keep it running at boot without a login, for example on a Raspberry Pi, run `loginctl enable-linger` once.

If you move the `portos` binary or want the service to use another home, run `portos service install` again from the new binary, with `--home` if needed; it rewrites the definition.

To remove the service:

```sh
portos service uninstall
```

This stops the daemon and removes the service definition. The home and everything in it are kept; see [uninstalling and your data](uninstall-and-data.md).

On Windows, `portos service install` registers a Task Scheduler task, `PortOS\daemon`, that starts the daemon when you log in, as you and without administrator rights. It runs through `portosw.exe`, which came in the archive beside `portos.exe`, so no console window opens, and restarts it a minute after a crash. The task definition is `<home>\service\portos-task.xml`. `portos service uninstall` stops the daemon and deletes the task. A system service that runs without anyone logged in comes with the Port OS installer (M4).

## Logs

| How it runs | Where the logs go |
|---|---|
| In a terminal | The terminal (stderr) |
| Linux user service | The journal: `journalctl --user -u portos` |
| macOS LaunchAgent | `<home>/logs/daemon.log` |
| Windows logon task | `<home>\logs\daemon.log` |

Set the level with `log_level` under `[daemon]` in `config/portos.toml`, or with the `PORTOS_LOG` environment variable, as described in [the CLI guide](cli.md#logs).

## Check it

`portos status` shows whether a daemon answers and which instances are running. `portos doctor` checks the configuration, secrets, identity and cloud link, and whether a daemon is running.
