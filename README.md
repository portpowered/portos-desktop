# PortOS Desktop

> Proposed product README — in design; download links are placeholders. The first release is Computer Use + Connect. Philips Hue follows in the second release.

Welcome to **PortOS Desktop**, a small app you install on your computer to make supported desktop applications and, in later releases, local devices available to Port OS and authorized AI assistants.

## Getting started — Release 1: Computer Use

**[Download PortOS Desktop — coming soon]**

Install the package for your supported computer. On Windows, the MSI registers the Port OS daemon as a native Windows Service. On macOS, the installer registers the appropriate launchd service and login helper. The daemon continues running when you close the application. The desktop helper runs in your signed-in user session.

1. Open the **Port OS** application.
2. Open **Computer** (the first bundled plugin), enable the operations you want, and grant the required operating-system permissions. Local observation and control do not require a cloud account.
3. Select **Connect to Port OS Cloud** and sign in through your browser. Choose what to share; the built-in device client connects to the existing Port OS device WebSocket gateway.
4. Your authorized computer endpoint is now available through Port OS. Connected AI assistants such as ChatGPT can request screenshots, inspect supported applications, click, scroll, enter text and use keyboard shortcuts within your permissions.

Remote computer control is disabled by default, available only in a suitable authorized user session, and can be stopped locally at any time. Disconnecting from the cloud leaves the local daemon running. Available operations depend on the OS and its permissions; no control while locked, logged out or asleep is promised.

## Next release — Philips Hue

Release 2 adds the first production Python integration. Open **Plugins**, choose **Philips Hue**, and follow the bridge pairing instructions. Your lights appear in **Devices**, where they can be controlled locally even without internet. Share selected lights with Port OS Cloud if desired. This is not a prerequisite for Computer Use.

## Headless and developer installations

The daemon is filesystem-driven. Configure instances using TOML, manage them with `portosctl`, or use the application to edit the same configuration. The runtime design supports independently executable native and Python plugins, pinned interpreters, persistent environments, private instance data and supervised worker lifetimes. No preinstalled Python or Docker is needed for the bundled native computer plugin. Linux/ARM and Python runtime features are distributed only on validated targets; see the supported-platform list at release.

```sh
# Proposed CLI, not yet implemented
portosctl status
portosctl instance list
portosctl config validate
portosctl cloud link
# Phase B
portosctl plugin install philips-hue
portosctl instance create hue-home --plugin philips-hue
```

## Components

- `portosd`: background service and built-in Port OS device client.
- `portos-desktop`: configuration application, tray helper and native computer-use backend.
- `computer-use`: first bundled native plugin using the shared plugin protocol.
- `portosctl`: local administration CLI.
- Plugin SDK: language-neutral stdio RPC and Python integration support.

See the [architecture and delivery plan](docs/architecture-plan.md), [computer-use capability contract](docs/computer-use-contract.md) and [engineering test plan](docs/test-plan.md).
