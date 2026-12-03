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
- **Typed errors.** Every failure has a documented `data.type`, and where useful a `data.reason`, and a stable exit code; see the [error reference](docs/reference/errors.md).
- **Standalone archive.** `scripts/package.py` builds the unsigned `portos-<version>-<platform>` archive and its `SHA256SUMS` line.
- **References.** [CLI](docs/reference/cli.md), [configuration](docs/reference/config.md) and [errors](docs/reference/errors.md), each checked against the code in CI. The guides' tagged walkthroughs and every configuration example are run or validated in CI.

### Security and privacy

- A plugin release is verified again (signature and `[artifacts]` digests) before every worker start, including restarts after a crash, so files changed after loading never run.
- Desktop computer use is off for MCP clients until `[mcp] allow_computer_use = true`. Cloud control needs `[desktop] remote_control = true`. Both default to off.
- The Hue plugin declares `local_network` and talks only to the configured `bridge_host`, never to the Hue cloud. Discovery sends mDNS queries only when you run `pair.py`.
- Plugin secrets, such as the Hue application key, are stored as files under `private/secrets/` in the Port OS home until operating-system key stores are supported. Anyone who can read the home can read them.
- No telemetry, and no network access other than what plugins declare and the cloud link (not available yet, M3).
