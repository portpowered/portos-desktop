# Uninstalling and your data

Port OS keeps everything it knows in one home directory (see [the CLI guide](cli.md#the-home-directory) for where it is). Removing the program does not remove the home, so you can reinstall later and pick up where you left off. This guide explains what is in the home and how to remove each part.

## What the home holds

| Path | What it is | Sensitive |
|---|---|---|
| `config/portos.toml`, `config/instances.d/` | Your settings and plugin instances | No |
| `plugins/` | Installed plugin releases | No |
| `instances/<id>/data/` | Each instance's own data, such as pairing state | Possibly |
| `private/secrets/` | Credentials stored with `portos secrets set`, such as a Hue application key | **Yes** |
| `private/cloud/` | The Port OS Cloud link, events waiting to be sent, and the record of recent remote commands | **Yes** |
| `state/installation.json` | The installation identity; every route ID includes it | No, but keep it to keep your route IDs |
| `state/`, `cache/` | Runtime state and caches; rebuilt when missing | No |
| `logs/` | The macOS and Windows per-user service log | Possibly |

## Unlink from Port OS Cloud first

If this computer is linked, unlink it before you delete anything:

```sh
portos cloud unlink
```

This revokes the link at Port OS Cloud and removes it from the home. If the result says `"revokedAtServer": false`, Port OS Cloud could not be told; remove the computer from your account on the Port OS website. Deleting the home without unlinking leaves the computer listed in your account until you remove it there. See [connecting to Port OS Cloud](connect-to-port-os.md#unlink).

## Remove the service

If you set up a per-user service ([running as a service](run-as-daemon.md#as-a-per-user-service)), remove it so nothing starts the daemon again:

```sh
portos service uninstall
```

Otherwise stop a running daemon with `portos stop`.

## Remove the program

Delete the `portos` binary (and `portosw.exe` on Windows), the `portos.old` binary a `portos update` kept beside it (if any), and the `plugins` folder that came with it in the archive. To remove the MSI, uninstall **Port OS** from Settings > Apps > Installed apps. It quits the tray, stops the daemon and removes the program folder, the Start-menu shortcut, the start at sign-in and its `PATH` entry, and keeps the home in the same way.

For the Debian package, `sudo apt remove portos` stops and disables the service and removes the program, keeping `/etc/portos`, `/var/lib/portos`, `/var/cache/portos` and the `portos` user. `sudo apt purge portos` also deletes those three and the `portos` user and group. Purging does not contact Port OS Cloud, so unlink first:

```sh
sudo -u portos portos --home /var/lib/portos cloud unlink
sudo apt purge portos
```

A macOS package has no uninstaller of its own, so the Port OS package installs one. `sudo /usr/local/lib/portos/uninstall.sh` stops the LaunchDaemon and removes the program, keeping `/Library/Application Support/PortOS` and the `_portos` user. `--purge` also deletes that home, `/Library/Logs/PortOS` and the `_portos` user and group. Unlink first:

```sh
sudo -u _portos portos --home "/Library/Application Support/PortOS" cloud unlink
sudo /usr/local/lib/portos/uninstall.sh --purge
```

## Remove your data

After unlinking and stopping the daemon, delete the home directory to remove everything. To keep your settings but remove credentials, delete only `private/`: plugins that need a secret then report it as missing (`portos doctor` lists them), and you can link to Port OS Cloud again.

Deleting `state/installation.json` gives the next run a new identity, which changes every route ID; scripts and AI assistant setups that use route IDs then need updating.

## Reinstalling

Point a new `portos` at the same home (it is found automatically in the default location) and everything is as you left it: instances, secrets, identity and, unless you unlinked, the Port OS Cloud link. `portos doctor` confirms the state.
