# How Port OS works: overview

Port OS on a computer is one program, `portos`, plus one worker process for each plugin instance you configure. This page explains which processes run, the ways you can run them, and what talks to what. The [CLI guide](../guides/cli.md) covers the commands; [plugins](plugins.md) and [configuration](configuration.md) go deeper into those parts.

## The processes

| Process | What it is | Started by |
|---|---|---|
| `portos` runtime | Loads the configuration, supervises plugin workers, keeps the list of devices (routes), applies policy and dispatches commands. | You, a service manager, a parent program, or any `portos` command when no daemon runs |
| Plugin worker | One process per enabled instance, such as `portos-computer-use-worker` for the computer-use plugin or a Python script for Philips Hue. | The runtime |
| `portos-computer-use-helper` | The future user-session helper for computer use. It serves the fake backend, or the native one on Windows, and is used by tests. | Tests (see [computer use](#computer-use-and-the-helper-broker)) |
| `portosw.exe` | Windows only: starts the daemon without a console window for the logon task that `portos service install` creates. | Task Scheduler |

Everything a runtime knows lives in one home directory ([the home directory](../guides/cli.md#the-home-directory)). Only one runtime owns a home at a time: it holds an OS file lock on `state/portos.lock`, and a second runtime for the same home exits with code 5.

## What talks to what

```text
                         Port OS Cloud device gateway
                                     ^
                                     | WebSocket (wss), one per link;
                                     | daemon or app-server only
                                     |
  portos <command> --- local API ---+---------------------------------+
  (when a daemon runs)  named pipe  |  portos runtime (one per home)  |
                        or socket   |                                 |
  portos mcp --------- local API -->|  configuration and reconcile    |
                                    |  routes, policy, dispatch       |
  host program ------- local API -->|  plugin supervisor              |
  (portos app-server)  on stdio     +---------------------------------+
                                         |                    |
                                         | JSON-RPC on stdio  | JSON-RPC on stdio
                                         v                    v
                                   worker: computer      worker: lights
                                   (computer-use)        (philips-hue)
```

- **Clients to the runtime** use the local API: JSON-RPC 2.0, one JSON object per line. A daemon serves it on a named pipe on Windows and on `state/portos.sock` (mode 0600) elsewhere, and refuses a connection from another user: on Unix by the peer's credentials, even if the socket's mode is loosened, and on Windows by the pipe's access list, which grants only you. Clients on Windows also refuse a pipe that another user created under the daemon's name. `portos app-server` serves the same methods on its stdin and stdout. Every method is in the [local API reference](../reference/local-api.md).
- **The runtime to plugin workers** uses the plugin protocol over each worker's stdin and stdout. Workers open no sockets for it. See [plugins](plugins.md) and the [protocol reference](../reference/plugin-protocol.md).
- **The runtime to Port OS Cloud** is a WebSocket to the device gateway, held only while the computer is linked and `[device_client] enabled = true`. See [below](#the-port-os-cloud-connection).

There is no network listener. Local clients reach the runtime only through the pipe or socket, or as its parent process.

## Run modes

Every mode builds the same runtime with the same plugins and policy. They differ in who decides when it stops, how clients reach it, and whether it watches the configuration and holds the cloud connection.

| Mode | Command | Stops when | Clients reach it through | Watches `config/` | Cloud connection |
|---|---|---|---|---|---|
| Daemon | `portos daemon` | Ctrl-C, SIGTERM or `portos stop` | Named pipe or Unix socket | Yes | Yes, when linked and enabled |
| Service | `portos service install`, or the Debian or macOS package | The OS service manager stops it | Same as the daemon (it runs `portos daemon`) | Yes | Yes, when linked and enabled |
| One-shot | Any command, such as `portos devices list`, with no daemon running | The command finishes | In-process calls | No | Never |
| Embedded app-server | `portos app-server --listen stdio://` (or `unix://<path>`, `pipe://<name>`) | The parent closes stdin or sends `shutdown` | JSON-RPC on stdio, or on the socket or pipe it names | No; call `config/apply` | Yes, when linked and enabled |
| Local MCP | `portos mcp` | The MCP client ends the session | MCP on stdio | No | Only through a daemon it uses |

How a command finds the runtime:

1. It connects to the home's pipe or socket. If a daemon answers, the command is sent there.
2. Otherwise it takes the home lock and starts a temporary runtime in its own process. That runtime starts only the instances the command needs (all of them for `devices list`; only the named instance for `devices control lights/kitchen ...`), runs the command, stops every worker and exits. It prints a hint on stderr. `--no-ephemeral` makes this exit with code 4 instead.
3. If the lock is taken but nothing answers on the pipe or socket, another runtime owns the home without serving IPC, such as an app-server or a `portos mcp` session with its own runtime. The command waits about five seconds for a daemon to appear, then exits with code 5.

`portos mcp` uses a daemon when one runs. Otherwise it owns a temporary runtime, with every instance started, for the whole session. It translates its three tools, `endpoint_query`, `endpoint_show` and `control`, into local API calls with the `mcp` origin, so the MCP policy applies ([policy](../guides/cli.md#policy)).

The [daemon guide](../guides/run-as-daemon.md) covers running a daemon in a terminal or as a service.

## A command, end to end

When you run `portos devices control "Living room" power turn-off` with a daemon running:

1. The CLI sends `message/dispatch` to the daemon over the local API.
2. The runtime resolves the target to one route, and waits its turn: commands to the same route run one at a time, commands to different routes run in parallel.
3. It checks policy for the command's origin (`local`, `mcp` or cloud) and the route's plugin.
4. It sends `message/dispatch` to the instance's worker, which talks to the device and answers.
5. The CLI prints the outcome.

If the worker or the daemon connection is lost after the command was sent, the result is `OUTCOME_UNKNOWN` (exit code 6), because the device may have acted. Port OS never retries it on its own. See [plugins](plugins.md#commands-and-outcome_unknown).

## The Port OS Cloud connection

A daemon or an app-server holds the connection to the Port OS device gateway while the home is linked (`portos cloud link`) and `[device_client] enabled = true`. One-shot commands never open it, because a second socket for the same link would replace the daemon's.

- The runtime starts the connection after local instances have started, and local control never waits for it.
- Commands from Port OS Cloud arrive as WebSocket frames that name a local route ID. They take the same path as local commands, with the cloud origin, so this computer decides: the instance must be published (`[cloud] publish`), the device client enabled, and for desktop plugins `[desktop] remote_control` set.
- Replies go to the Port OS API over HTTPS (`POST /messages`), not over the socket, and so does the state of published instances' devices: their last known values when the connection opens, then each change. The socket carries only commands and a keep-alive ping.
- While the connection is down, the client backs off and retries, up to a minute apart. A refused or revoked link stops it until the link or the settings change.

Port OS Cloud does not accept links from this app at the gateway yet, so against the real service the connection reports `refused`. [Connecting to Port OS Cloud](../guides/connect-to-port-os.md) explains linking, sharing and the `connection` states, and [the cloud connection](cloud-connection.md) explains how it works.

## Computer use and the helper broker

The computer-use plugin is an ordinary plugin: its worker runs the policy engine (sessions, allowed apps, observations) and speaks the plugin protocol to the runtime. The worker runs its backend in-process: the `native` one on Windows, which captures real windows and sends input, or the deterministic `fake`. There is no native backend for macOS or Linux yet.

The design separates the worker from the part that touches the screen: a helper process in your login session owns capture, accessibility and input, and the worker reaches it through a broker endpoint on the daemon (a second named pipe, or `state/portos-broker.sock`). The broker pairs a worker with the helper of the same OS user and login session, identified from OS peer credentials, then relays bytes between them. The broker and the helper protocol exist and are tested with the fake backend, but the daemon does not open the broker endpoint yet: that waits until it can identify peers through the OS, which comes with the installed service (M4). [How computer use works](computer-use.md) explains sessions, consent and the helper, and the [computer-use contract](../computer-use-contract.md) has the full rules.

## Where to go next

- [Plugins](plugins.md): lifecycle, instances, routes, restarts, trust, secrets and media.
- [Configuration](configuration.md): the files, validate, plan and apply, and what happens with a bad edit.
- [The cloud connection](cloud-connection.md) and [computer use](computer-use.md).
- [Error reference](../reference/errors.md): every `data.type` and `data.reason`.
