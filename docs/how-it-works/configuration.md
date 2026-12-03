# How configuration works

Port OS is configured with files. You, a script, or a `portos` command write them; the runtime reads them, checks them, and changes what runs to match. This page explains which files there are, how a change gets applied, and what happens when an edit is wrong. Every key is in the [configuration reference](../reference/config.md).

## The files

| File | Where | What it holds |
|---|---|---|
| `layout.toml` | The home itself; optional | Moves `config/` and `cache/` elsewhere, such as `/etc/portos` for the Debian package. Read when a command starts. |
| `portos.toml` | `config/` | Runtime settings: daemon name and log level, plugin trust, Python opt-in, the Port OS device client, and the desktop and MCP policy. |
| `instances.d/*.toml` | `config/` | One file per plugin instance: which plugin and version, lifecycle, cloud publication and the plugin's `[config]` settings. |
| `policies.d/` | `config/` | Reserved. `portos init` creates it, but nothing reads it yet. |
| `plugin.toml`, `config.schema.json` | `plugins/<id>/<version>/` | Each installed release's manifest and the JSON Schema its instances' `[config]` must match. Written by plugin authors. |

A few rules apply to all of them:

- Unknown keys are errors, so a typo is reported instead of ignored.
- In `instances.d/`, only `.toml` files whose names do not start with `.` are read, in name order. The file name does not matter; `instance.id` does, and two files with the same ID are an error.
- The files are the desired state. What is running, the installation identity and secrets live elsewhere in the home and are never written back into them.
- When `portos` edits a file itself, as `portos cloud publish` does, it keeps your comments and layout and replaces the file in one step.

A `layout.toml` that cannot be read, has an unknown key or a relative path stops every command with exit code 3. A running daemon does not notice changes to it; restart the daemon.

## Validate, plan, apply

```text
  portos.toml           load and check        compare with what        apply in order
  instances.d/*.toml  -----------------> desired ------------------> plan ------------> workers
  installed plugins     (all or nothing)   state    is running         stop, replace,
                                                                       start, keep
  `config validate`    `config plan` shows the plan      `config apply` (or the daemon's
   stops here                                             watcher) applies it
```

- **`portos config validate`** loads every file and checks it without starting anything or using the network: schema versions, IDs, that each instance's plugin release is installed, matches and is trusted, that the Python opt-in is set for Python plugins, and each `[config]` against the plugin's JSON Schema. It reports every problem with the file it is in, and exits with code 3 if there is one.
- **`portos config plan`** shows what applying would do. With a daemon running, it compares against the daemon's instances; without one, against nothing running, which is what `portos daemon` would do when it starts.
- **`portos config apply`** asks the running daemon to apply the configuration now. Without a daemon it exits with code 4; the configuration is applied when the daemon starts.

The plan has one action per instance:

| Action | When |
|---|---|
| `start` | The instance should run and does not. |
| `replace` | It runs, but its revision changed: stop the old worker, then start a new one. |
| `stop` | It runs, but is now disabled, set to `manual`, or its file is gone. |
| `keep` | It runs with the current revision. |

Stops come first, and a replacement starts only after the old worker has stopped, so two workers never serve one instance.

## Reconcile

Applying a plan is called a reconcile. One runs at a time; a second waits for the first. It:

1. Loads and checks all the files, as `config validate` does. If anything is wrong, it stops here and changes nothing (see [below](#when-a-bad-edit-lands)).
2. Compares each instance's **revision** with the running one. The revision is a SHA-256 over the instance file's `[instance]`, `[lifecycle]` and `[config]` tables and the plugin's manifest: what the worker is started with. Changing any of them, including reinstalling the plugin with a different manifest, replaces the instance. `[cloud]` is not part of it, because the worker never sees it: sharing an instance or no longer sharing it (`portos cloud publish` and `unpublish`) keeps the running worker and applies to the next command.
3. Runs the actions in order and reports each one with `ok` and, on failure, the error. One instance failing to start does not stop the others; it is marked `degraded`.

Changes to `portos.toml` alone restart no worker. Its policy settings, such as `[desktop] enabled` and `[mcp] allow_computer_use`, apply to the next command once the reconcile has accepted them.

A stopped or removed instance's routes are withdrawn. Its data directory, `instances/<id>/data/`, is kept; a removed instance's stored media is deleted.

A one-shot command reconciles too, but starts only the instances it needs and stops them again when it ends.

## When a bad edit lands

A configuration snapshot is accepted whole or not at all. If any file is invalid, such as a typo in one instance file, a missing plugin, or an untrusted signature, the runtime keeps its **last accepted state**:

- Running workers keep running with the revision they started with. Nothing is started or stopped, including instances whose own files are fine.
- Policy keeps using the last accepted `portos.toml`.
- The daemon logs `configuration change rejected; keeping last accepted state` with every problem. `portos config apply` exits with code 3 (`INVALID_CONFIG`, "nothing was changed"), and the local API returns the problems in `data.issues`.

Fix the file, and the next valid snapshot is applied as usual. `portos config validate` shows what is still wrong.

Each configuration a daemon or app-server accepts is also copied to `state/last-known-good/`, once the copy loads to the same state. If a daemon or an app-server starts while the configuration is invalid, it logs the problems and runs that copy instead, checked again against the plugins installed now, but with nothing shared: as if `[device_client] enabled`, every instance's `[cloud] publish`, `[desktop] remote_control` and `[mcp] allow_computer_use` were `false`. The bad edit may have been taking one of those away, so the copy never gives it back. `portos status` says so, and `daemon/status` has `lastKnownGood: true`, until the configuration is valid again and applied. Without a copy, or when the copy is no longer valid either, no instance starts until the configuration is fixed. One-shot commands never use the copy: those that need instances, such as `portos devices list`, exit with code 3.

What the last full apply did is kept in `state/last-apply.json`: when it finished (UTC, RFC 3339), the revision of each instance and each step (`start`, `replace`, `stop` or `keep`) with its error. It survives a restart, so `portos status` shows the steps that failed even when the daemon is no longer running, and `daemon/status` has them in `lastApply`. One-shot commands do not replace it.

The Port OS Cloud connection follows the last accepted state too: an invalid `portos.toml` does not close it.

One thing does not follow the last accepted state:

- **Plugin releases** are checked again each time a worker starts. A release changed on disk leaves that instance `degraded` at its next start, as described in [plugins](plugins.md#trust-and-signatures).

## File watching in the daemon

Only `portos daemon`, which includes the services, watches the files. It does not rely on filesystem notifications: every second it scans

- the configuration directory, two levels deep (`portos.toml`, `instances.d/` and `policies.d/`), comparing each file's size, modification time and content; and
- the installed releases, `plugins/<id>/<version>/`, comparing the size and modification time of the files at the top of each release.

When a scan differs from the last applied one, the daemon waits for the next scan. If nothing changed in between, it reconciles; otherwise it waits again. A change is therefore applied a second or two after the last write. If a scan catches a file half-written, that snapshot is rejected like any bad edit, and the finished file is applied at the next change. Because each scan reads everything, a missed event cannot leave the daemon behind. After each change it applies, the daemon also brings the Port OS Cloud connection in line with `[device_client]`.

Other modes do not watch. An embedded app-server applies changes when its parent calls `config/apply`, and a one-shot command reads the files when it starts. To apply a change at once, without waiting for the scan, run `portos config apply`.

## Not there yet

- `policies.d/` is reserved for access policies; policy is set in `portos.toml` for now.
- The architecture plan's state database is not implemented.
- Filesystem notifications: the daemon scans instead, as described above.
- Commands that edit instances, such as enabling, disabling or restarting one, do not exist yet; edit the files and run `portos config apply`.
