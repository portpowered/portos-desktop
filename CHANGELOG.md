# Changelog

All notable changes to Port OS Desktop are recorded here, in the [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format. Versions follow the rules in the [release plan](docs/release-plan.md#7-versioning-and-compatibility-rules). Release notes are drafted from this file.

Each release also calls out every change to permissions, data retention, network behaviour or cloud sharing, under **Security and privacy**.

## [Unreleased]

Development builds only. Nothing has been released yet.

### Added

- **The `portos` binary.** One executable is the daemon (`portos daemon`), the administration CLI, an embedded app-server for host programs (`portos app-server --listen stdio://`) and a local MCP server for AI coding tools (`portos mcp`). Without a daemon, commands start a temporary runtime. See the [CLI guide](docs/guides/cli.md).
- **Configuration.** `portos.toml` and one file per instance, with `config validate`, `config plan` and `config apply`. The daemon applies valid changes as files change and keeps running its last valid configuration otherwise.
- **Plugins.** Native and Python plugins speak JSON-RPC over stdio, one worker per instance. `portos plugin install`, `list`, `keygen` and `sign` manage them. Signed plugins load only from trusted keys; unsigned ones need `allow_unsigned`.
- **Python plugin SDK** (`sdk/python`, Python 3.9+, standard library only), with a tested [plugin-authoring guide](docs/guides/plugin-authoring.md). Python plugins run with the system Python until the managed runtime (M6).
- **Computer use (M2 groundwork).** A computer-use plugin with session-based consent, an application allowlist, stale-observation checks and no replay of uncertain input. It also has a user-session broker and helper protocol. Only the deterministic `fake` backend exists so far; native backends come later. It implements the baseline operations: click (including double-click and other buttons), move-pointer, drag, scroll, press-key, type-text, wait, perform-element-action and set-element-value, plus launch-application and focus-window for allowed apps.
- **Philips Hue plugin.** It controls lights on a Hue bridge over the local network: power, brightness, color and color temperature. It polls for changes made elsewhere and finds bridges with mDNS when pairing. See the [Hue guide](docs/guides/philips-hue.md).
- **`portos secrets set`** stores a plugin secret read from stdin, without echoing it. **`portos doctor`** checks the configuration, the installation identity, missing secrets, plugin errors and whether a daemon is running, without network access and without printing secrets.
- **Port OS Cloud link (M3, first part).** `portos cloud link` links this computer with a code you approve in the browser, `portos cloud status` shows the link without tokens, and `portos cloud unlink` revokes it at Port OS Cloud and removes it. `portos cloud publish` and `unpublish` choose which instances Port OS Cloud may reach. Apps link through the local API's `cloud/link`. The connection Port OS Cloud uses to reach this computer is not included yet. See [connecting to Port OS Cloud](docs/guides/connect-to-port-os.md).
- **Port OS device gateway connection (M3).** The daemon, and programs embedding `app-server`, hold a WebSocket connection to the Port OS device gateway for a linked home with `[device_client] enabled = true`, run commands for shared devices through the same local rules, and send replies back. It reconnects on its own and follows configuration changes and unlinking; `portos cloud status` shows the `connection`. Port OS Cloud does not accept this app's links at the gateway yet, so against the real service it shows `refused`.
- **`portos service install|uninstall`** runs the daemon as a per-user service: a systemd user unit on Linux, a LaunchAgent on macOS, and a Task Scheduler logon task on Windows that runs it through `portosw.exe` without a console window. See [running as a daemon or service](docs/guides/run-as-daemon.md).
- **`portos doctor` checks the cloud link** offline: the `[device_client]` addresses, an unreadable stored link, and a link that can reach nothing.
- **Typed errors.** Every failure has a documented `data.type`, and where useful a `data.reason`, and a stable exit code; see the [error reference](docs/reference/errors.md).
- **Standalone archive.** `scripts/package.py` builds the unsigned `portos-<version>-<platform>` archive and its `SHA256SUMS` line.
- **Media store.** Plugins can hand the host large images instead of sending them inline: a `URL` snapshot from the computer-use plugin is stored under the home's `private/media/` and read with the local API's `media/get`. Plugins use `Context::store_media` in the Rust SDK and `ctx.store_media` in the Python SDK.
- **`portos update --from <dir>`** updates an archive install from a signed release directory and keeps the previous binary as `portos.old` for rollback. `scripts/release.py metadata` writes the `release.json` it verifies. Release signing is not set up yet, so release builds cannot update until it is.
- **Release workflow.** A `v*` tag builds and tests the archive on each target, writes an evidence manifest that fails on any skipped or failed gate, and creates a draft pre-release with these notes (`scripts/release.py`, `.github/workflows/release.yml`). Nothing is published without a person.
- **References.** [CLI](docs/reference/cli.md), [configuration](docs/reference/config.md) and [errors](docs/reference/errors.md), each checked against the code in CI. The guides' tagged walkthroughs and every configuration example are run or validated in CI.

### Security and privacy

- A plugin release is verified again (signature and `[artifacts]` digests) before every worker start, including restarts after a crash, so files changed after loading never run.
- Desktop computer use is off for MCP clients until `[mcp] allow_computer_use = true`. Cloud control needs `[desktop] remote_control = true`. Both default to off.
- The Hue plugin declares `local_network` and talks only to the configured `bridge_host`, never to the Hue cloud. Discovery sends mDNS queries only when you run `pair.py`.
- Plugin secrets, such as the Hue application key, are stored as files under `private/secrets/` in the Port OS home until operating-system key stores are supported. Anyone who can read the home can read them.
- No telemetry. The only network access besides what plugins declare is the Port OS Cloud link: `portos cloud link` and `unlink` (and `cloud/link`, `cloud/unlink` in the local API) contact the token service at `[device_client] auth_url` over HTTPS. A running daemon or app-server with a link and `[device_client] enabled = true` also keeps a WebSocket connection to `[device_client] gateway_url` and posts command replies and device events to `[device_client] api_url`. One-shot commands never connect.
- Images a plugin stores for `URL` media stay under `private/media/` in the home, expire after 15 minutes, count against a 256 MiB quota per instance, and are removed with their instance and whenever the runtime starts on the home. They are never uploaded.
- `portos update` reads only the directory you give it and makes no network requests. It replaces nothing unless `release.json` is signed by a release key built into the binary, has not expired, names a version no older than the running one, and this platform's archive matches its signed SHA-256. Development builds trust only a test key from `PORTOS_UPDATE_TEST_PUBLIC_KEY`.
- The Port OS Cloud link is stored under `private/cloud/` in the home, like plugin secrets, until operating-system key stores are supported. Unlinking revokes it at Port OS Cloud when reachable and always removes it locally.
- Port OS Cloud can reach only instances you share with `portos cloud publish` (`[cloud] publish`), and only while `[device_client] enabled = true`; desktop control also needs `[desktop] remote_control = true`. All three default to off.
