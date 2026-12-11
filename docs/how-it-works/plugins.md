# How plugins work

A plugin connects Port OS to devices or services it does not know about. This page explains how the runtime runs plugins: releases and instances, the worker lifecycle, routes, commands, restarts, trust, and how workers get secrets and store images. To write one, follow the [plugin-authoring guide](../guides/plugin-authoring.md), and to add one to this repository, [adding an integration](../guides/add-an-integration.md); the wire format is in the [plugin protocol reference](../reference/plugin-protocol.md).

## Releases and instances

A **plugin release** is a directory with a manifest, `plugin.toml`, and a worker: a native executable or a Python script. `portos plugin install --from <dir>` copies it to `plugins/<id>/<version>/` in the home. It copies to a staging directory beside the destination, checks the copy, then swaps it in. Several versions can be installed side by side.

An **instance** is one configured use of a release: a file in `config/instances.d/` that names the plugin, the version and the instance's `[config]` settings. Two Hue bridges are two instances of the same plugin. Each instance gets:

- its own worker process (one worker per instance; a worker never serves two);
- its own data directory, `instances/<id>/data/`, which is also the worker's working directory and survives restarts;
- its own secrets, and its own share of the media store.

The [configuration reference](../reference/config.md) lists every instance and manifest key.

## Lifecycle

```text
                  handshake ok
  starting ----------------------------> ready
     |  ^                                  |
     |  | after the backoff delay          | worker exits on its own
     |  |                                  v
     |  +----------- backoff <------- degraded (routes unavailable)
     |      restart = "on-failure"         ^
     |                                     |
     +-- release changed, handshake fails, or timeout

  ready -- disabled, removed or replaced --> stopping --> stopped
```

To start an instance, the runtime:

1. Checks the plugin release on disk again: its manifest, artifact digests and signature must be what was loaded, and a release loaded as bundled must still match the bundled copy (see [trust](#trust-and-signatures)).
2. Creates the data directory and starts the worker with private stdin, stdout and stderr pipes.
3. Sends `initialize`, then `initialized`, `instance/start` with the instance's settings, and `routes/enumerate`. Each must answer within the manifest's `execution.startup_timeout_ms` (30 seconds by default).
4. Marks the instance `ready` and lists its routes.

To stop one, it sends `instance/stop` and `shutdown`, closes the worker's stdin, and waits up to `execution.shutdown_timeout_ms` (10 seconds by default) before killing it. The runtime stops every worker this way when it shuts down.

`portos instances list` and `portos status` show each instance's state: `starting`, `ready`, `degraded` (with the reason), `backoff`, `stopping`, `stopped`, `disabled` (`enabled = false`), `manual` (`lifecycle.mode = "manual"`, never started automatically) or `idle` (an `on-demand` instance that is not running, below).

### On-demand instances

An instance with `lifecycle.mode = "on-demand"` runs only while it is used, for a plugin that is cheap to start and costly to keep running:

- The runtime keeps the instance's routes in `state/routes/<instance>.json`, so its devices stay listed, with their last known values, while it is `idle`. The first time, or after its configuration changes, it starts the instance once to learn them.
- A command or `devices show` for one of its devices starts it, then runs. The first command waits for the start.
- After 5 minutes without a command, or `lifecycle.idle_timeout_seconds`, the runtime stops it again (checked every 30 seconds). A command that is running is never cut off.
- A one-shot command starts it like any other instance it needs.

Every 30 seconds the runtime asks each running worker for its health (`instance/health`). A plugin that answers `degraded`, such as the Hue plugin when it cannot reach its bridge, or a worker that does not answer within 5 seconds, shows as `degraded` with the reason, and as `ready` again once it answers `ok`. A health check only changes what is shown: the worker keeps running and still gets commands, and it is never restarted for it.

## Talking to a worker

The runtime and a worker speak JSON-RPC 2.0 over the worker's stdin and stdout, one JSON object per line. Both sides can send requests at the same time, so a worker can ask for a secret while a command is running. Stdout carries only the protocol; each line the worker writes to stderr goes into the runtime's log under the target `portos::worker`, tagged with the instance.

Every call a worker makes names an instance, and it must be the worker's own. A request for another instance is refused with `DENIED`, and such a notification is ignored.

## Routes

A worker reports its devices as **routes**. Each has a `nativeId` the plugin chooses, a display name, the capability interfaces it supports (such as `power`) and current attribute values. The runtime builds the local route ID from the installation, the instance and the native ID: `local:<installation-id>:<instance>:<native-id>`. A native ID must stay the same across restarts, or the device gets a new route ID.

- The runtime drops a route whose native ID is empty, longer than 128 characters, contains `:`, `/` or a control character, or repeats another route's ID, and logs a warning.
- When a worker sends `routes/changed`, the runtime asks for the full list again. When it sends `attributes/changed`, the runtime updates the stored values.
- `portos devices show` asks the worker for current values with `attributes/query`.
- While a worker is not running, its routes stay listed as `unavailable`.

### Renaming an instance

An instance is known by its `instance.id` alone, so a new `id` is a new instance, not a renamed one. Applying it stops the old instance and starts the new one with:

- new route IDs, so Port OS Cloud lists its devices as new ones, and scripts that use the old IDs stop finding them;
- an empty data directory, `instances/<new-id>/data`; and
- no secrets, which are kept under `private/secrets/<old-id>/`.

Nothing of the old instance is deleted. To keep its state, stop the runtime, move `instances/<old-id>/` and `private/secrets/<old-id>/` to the new name, change the `id` and start it again. Route IDs still change, so choose an `id` you will not want to change.

## Commands and `OUTCOME_UNKNOWN`

A command is one `message/dispatch` to one route. Commands to the same route run one at a time, in the order they arrive; commands to different routes run in parallel. Each command gets a new `dispatchId` and a deadline, `timeoutMs` (30 seconds unless the caller sets one).

The result is one of:

- `completed` or `accepted` from the worker (`accepted` means taken for later, not done);
- a typed error from the worker, such as `UNSUPPORTED` or `INVALID_PARAMS`;
- `UNAVAILABLE` when the instance has no running worker, so nothing was sent;
- `OUTCOME_UNKNOWN` when the command was sent but the worker exited, or did not answer within `timeoutMs` plus half a second.

`OUTCOME_UNKNOWN` (exit code 6) means the device may have acted. The runtime never retries or replays a command, after a crash or otherwise; check the device's state before you send it again. Plugins follow the same rule: a worker that cannot tell whether the device acted returns `OUTCOME_UNKNOWN`, never an error that invites a retry.

## Crashes and restarts

When a worker exits on its own, the runtime marks the instance `degraded` and its routes `unavailable`, and any command in flight ends with `OUTCOME_UNKNOWN`. With `lifecycle.restart = "on-failure"` (the default), it then waits and starts a new worker:

| Restart | Wait |
|---|---|
| 1st | 0.5–1 s |
| 2nd | 1–2 s |
| 3rd | 2–4 s |
| 4th | 4–8 s |
| 5th | 8–16 s |
| 6th to 10th | 15–30 s |

Each wait is a random point in its range, so instances that crash together do not all restart at the same moment. A worker that ran for more than a minute before exiting starts the count again. After ten restarts in a row, each of which exited within a minute, the runtime stops restarting it: the instance stays `degraded` with an error that says so, until `portos config apply` or a change to its configuration starts it afresh. With `restart = "never"`, the instance stays `degraded` after the first exit.

Each worker process is a new generation with its own `generationId`. Answers and notifications from an old generation do not affect its replacement. A shutdown, a stop or a configuration change wins over a pending restart.

A worker that fails while starting (its release changed on disk, the handshake failed or timed out) is not restarted with backoff. The instance stays `degraded` until the next `portos config apply` or configuration change.

## Trust and signatures

The runtime loads a release only if it is signed by a key in `[plugins] trusted_keys`, if it is bundled with the running `portos` (its files, by SHA-256, are the same as the copy in the `plugins` folder beside the binary or in `../lib/portos/plugins`), or if `[plugins] allow_unsigned = true`. A bundled plugin is trusted like the binary: whoever can change one can change the other. Comparing every file, not the id, means another release cannot borrow a bundled plugin's id. A signature that does not match the files is always refused. Paths in the manifest must stay inside the release directory, and every file listed under `[artifacts]` must match its SHA-256.

Trust is checked when the configuration is loaded, so `portos config validate` reports an untrusted plugin, and again right before each worker starts, including restarts. If a release changed on disk since it was loaded, the instance stays `degraded` until you reinstall the plugin and run `portos config apply`; workers already running are not stopped.

A worker runs as the same OS user as the runtime, without a sandbox. Trust decides what runs. [Plugin signatures](../guides/cli.md#plugin-signatures) shows how to sign and trust your own plugins.

## Native and Python plugins

| | Native | Python |
|---|---|---|
| `runtime.kind` | `native` | `python` |
| Worker | `runtime.executable`, a program in the release (`.exe` added on Windows) | `runtime.entrypoint`, a `.py` script in the release |
| Started as | The program itself | `python -E -s -B <script>`, with the Python found on `PATH` |
| SDK | `portos-plugin-sdk` (Rust) | `portos_sdk`, copied into the release beside the worker |
| Needs | Nothing else | `[runtimes.python] allow_system_python = true` |

Both kinds start with a cleared environment: only a short allow-list (such as `PATH`, `HOME`, `TEMP` and `LANG`) is passed on, plus `PORTOS_PLUGIN_PROTOCOL=1` and `PORTOS_INSTANCE_ID`. A Python worker also gets `PORTOS_PYTHON_REQUIRES`, the manifest's `runtime.python`, and exits with a message if the interpreter is older.

The managed Python runtime, which pins the interpreter and installs locked dependencies (`runtime.lockfile`), is not there yet (M6). Until then the system Python is a minimum, not a pinned version.

## Secrets

Secrets never reach a worker through its arguments or environment. A plugin declares the names it needs under `[permissions] secrets`, you store each value with `portos secrets set <instance> <name>`, and the worker asks for it with `secret/get`. The runtime answers only for the worker's own instance and only for a declared name; anything else is `DENIED`. A worker may ask at any time; the Philips Hue plugin asks when its instance starts, so a key you set later is used from the next start.

Values are stored in files under `private/secrets/<instance>/` in the home until the OS credential stores are supported.

## Media

Large images, such as screenshots, do not travel inline. A worker asks for a file with `media/create`, writes the bytes, and calls `media/commit`. The runtime checks the size, type and SHA-256 and returns a `portos-media:` URL that local clients read with the local API's `media/get`.

- Only PNG, JPEG and WebP are stored, up to 32 MiB each and 256 MiB per instance.
- Objects expire after 15 minutes and live only as long as the runtime that stored them, so a one-shot command's media is gone when the command ends.
- Removing an instance removes its media.
- Sending media to Port OS Cloud is not there yet.

## Not there yet

- `lifecycle.mode = "user-session"` arrives with the installed service (M4); until then it starts with the runtime, like `always`.
- The runtime does not send `plugin/describe` or `config/validate`; settings are checked against the plugin's JSON Schema by the runtime.
