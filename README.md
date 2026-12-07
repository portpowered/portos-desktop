# PortOS Desktop

> Proposed product README — in design; download links are placeholders. The first release is Computer Use + Connect. Philips Hue follows in the second release.

Welcome to **PortOS Desktop**, a small app you install on your computer to make supported desktop applications and, in later releases, local devices available to Port OS and authorized AI assistants.

## Getting started — Release 1: Computer Use

**[Download PortOS Desktop — coming soon]**

Install the package for your supported computer. On Windows, the MSI registers the Port OS daemon as a native Windows Service. On macOS, the installer registers the appropriate launchd service and login helper. The daemon continues running when you close the application. The desktop helper runs in your signed-in user session.

1. Open the **Port OS** application.
2. Open **Computer** (the first bundled plugin), enable the operations you want, and grant the required operating-system permissions. Local observation and control do not require a cloud account.
3. Select **Connect to Port OS Cloud** and approve the code shown in the app on the Port OS website, which opens in your browser. Choose what to share; the built-in device client connects to the existing Port OS device WebSocket gateway.
4. Your authorized computer endpoint is now available through Port OS. Connected AI assistants such as ChatGPT can request screenshots, inspect supported applications, click, scroll, enter text and use keyboard shortcuts within your permissions.

Remote computer control is disabled by default, available only in a suitable authorized user session, and can be stopped locally at any time. Disconnecting from the cloud leaves the local daemon running. Available operations depend on the OS and its permissions; no control while locked, logged out or asleep is promised.

## Next release — Philips Hue

Release 2 adds the first production Python integration. Open **Plugins**, choose **Philips Hue**, and follow the bridge pairing instructions. Your lights appear in **Devices**, where they can be controlled locally even without internet. Share selected lights with Port OS Cloud if desired. This is not a prerequisite for Computer Use.

## Headless, CLI and embedded use

Everything runs from one small binary, `portos`. The desktop installers put it on your `PATH`. Standalone signed archives for Windows, macOS and Linux (including Raspberry Pi) run without an installer or admin rights. Use it in whichever way suits you:

- **As a background daemon:** `portos daemon` in a terminal, or `portos service install` to start it at boot.
- **Embedded in another program:** `portos app-server --listen stdio://` speaks the local API over stdio, so a host application can run Port OS locally.
- **From an AI coding tool:** `portos mcp` is a local MCP server for Codex, Claude Code and similar clients. It works without a cloud account.
- **As a one-shot command:** commands use a running daemon if there is one, or start an ephemeral runtime for the command.

The runtime is filesystem-driven. Configure instances with TOML, manage them with `portos`, or edit the same configuration in the app. No preinstalled Python or Docker is needed for the bundled native computer plugin. Linux/ARM and Python runtime features are distributed only on validated targets; see the supported-platform list at release.

```sh
# Works in development builds today (see the CLI guide)
portos init
portos status
portos config validate
portos daemon                             # foreground; Ctrl-C to stop
portos devices list
portos devices control "Living room" power turn-off
portos mcp                                # for Codex, Claude Code and other MCP clients
# Coming: cloud link (M3), OS services and installers (M4), packaged plugins such as Philips Hue (M6)
portos cloud link                         # shows a code to approve on the Port OS website
portos plugin install philips-hue
```

## Documentation

- **Get started:** [run the daemon, use the CLI and add plugins](docs/guides/getting-started.md). Then read the [CLI guide](docs/guides/cli.md) for commands, exit codes, the daemon and policy, or [install the CLI archive](docs/guides/install-cli-archive.md).
- **Run it:** [as a daemon or service](docs/guides/run-as-daemon.md), [embedded in another program](docs/guides/embed-app-server.md), or [from Codex or Claude Code](docs/guides/local-mcp-codex-claude.md) over local MCP.
- **Connect devices:** the [Philips Hue guide](docs/guides/philips-hue.md) sets up local control of Hue lights, and the [Google Cast guide](docs/guides/google-cast.md) local control of Chromecasts and other Cast devices; there are also guides for [Sonos](docs/guides/sonos.md), [Roku](docs/guides/roku.md), [AirPlay receivers](docs/guides/airplay.md) (discovery only) and [IPP printers](docs/guides/ipp-printer.md) (status, and printing once you allow it). The [RTC receiver guide](docs/guides/rtc-receiver.md) makes this computer a WebRTC receiver that shows a camera's live view and plays its audio. Until packaged plugins arrive, each guide installs its plugin from this repository.
- **Add a device type:** [add a new integration](docs/guides/add-an-integration.md) to the runtime, or start with [writing a plugin in Python](docs/guides/plugin-authoring.md).
- **Port OS Cloud:** [link this computer to your account](docs/guides/connect-to-port-os.md).
- **Keep it running:** [upgrade](docs/guides/upgrade.md), [troubleshoot](docs/guides/troubleshooting.md), and before removing it, read [uninstalling and your data](docs/guides/uninstall-and-data.md).
- **How it works:** [overview](docs/how-it-works/overview.md), [plugins](docs/how-it-works/plugins.md), [configuration](docs/how-it-works/configuration.md), [the cloud connection](docs/how-it-works/cloud-connection.md) and [computer use](docs/how-it-works/computer-use.md).
- **Reference:** [CLI](docs/reference/cli.md), [configuration](docs/reference/config.md), [errors](docs/reference/errors.md), [local API](docs/reference/local-api.md) and [plugin protocol](docs/reference/plugin-protocol.md).

## Building from source

See [CONTRIBUTING.md](CONTRIBUTING.md). In short: `cargo build --workspace && cargo test --workspace`. Testing is described in [docs/development/TESTING.md](docs/development/TESTING.md).

## Components

- `portos`: the single runtime binary. It is the background service, the built-in Port OS device client, the administration CLI, the embedded app-server and the local MCP server.
- `portos-desktop`: configuration application, tray helper and native computer-use backend.
- `computer-use`: first bundled native plugin using the shared plugin protocol.
- Plugin SDK: language-neutral stdio RPC and Python integration support.
- Shared `portos-rs` crates (auth, device transport, JSON-RPC, types), also used by Port OS Echo.

## Plans

- [Architecture and delivery plan](docs/architecture-plan.md)
- [Computer-use capability contract](docs/computer-use-contract.md)
- [Engineering test plan](docs/test-plan.md)
- [Release and distribution plan](docs/release-plan.md)
- [Documentation plan](docs/docs-plan.md)
- [Plan validation against the Port OS backend](docs/plan-validation.md)
