# Embed Port OS in another program

A host program, such as a desktop app or a test harness, can run Port OS as a child process and control devices through it. The child is `portos app-server`. It speaks the [local API](../reference/local-api.md) on its stdin and stdout, the same methods a daemon serves to the `portos` commands.

Use it when your program should own the runtime: it starts when you start the child and stops when you stop it. To share one runtime between several programs, run the daemon instead and have each of them use the `portos` commands; see [running as a daemon or service](run-as-daemon.md).

## Start it

```sh
portos app-server --listen stdio://
```

`--listen stdio://` is the default. To reach it from more than one connection, or from a process other than the parent, see [listen on a socket or pipe](#listen-on-a-socket-or-pipe). Add `--home <DIR>` (or set `PORTOS_HOME`) to use a home other than [the default](cli.md#the-home-directory).

The app-server owns its home, like a daemon. A second app-server or a daemon for the same home is refused while it runs. One-shot `portos` commands for that home fail too, because they cannot reach it: it does not serve the home's endpoint, even with `--listen` on a socket or pipe. Give each embedding program its own home if they run at the same time.

## Talk to it

- Write one JSON-RPC 2.0 request per line to its stdin, and read one response per line from its stdout. A line may be at most 1 MiB.
- Send `initialize` first. Its result has `protocolVersion` (`1`), `serverInfo` and `installationId`.
- Requests run concurrently, so match responses to requests by `id`.
- Logs go to stderr, never to stdout. Set `PORTOS_LOG` to change how much it logs.
- Errors are JSON-RPC error objects with the error's name in `data.type`. See the [error reference](../reference/errors.md) and the exit-code table in the [CLI guide](cli.md#embed-in-another-program-portos-app-server).

## Stop it

Send `shutdown`, or close its stdin. Either way it answers every request it has already read, stops the plugin workers and exits with code 0. A child that is killed instead leaves no workers behind, but a command it was running may or may not have taken effect.

## Listen on a socket or pipe

Instead of stdio, the app-server can serve the same local API on an endpoint you name, to as many connections as you open:

```sh
portos app-server --listen unix:///run/my-app/portos.sock   # Linux and macOS
portos app-server --listen pipe://my-app-portos              # Windows: \\.\pipe\my-app-portos
```

- A `unix://` path must be absolute. The socket is created with mode 0600 and removed when the app-server stops. A connection from a user other than the one running the app-server (or root) is closed unread. A stale socket at the path is replaced; any other file there makes the app-server refuse to start (exit code 2).
- A `pipe://` name must have no slashes. It is refused if the pipe already exists, and it takes no connections from other computers. The pipe is owned by the user running the app-server and grants only that user, so other users' processes (administrators and SYSTEM included) cannot open it.
- Each connection is one JSON-RPC session, as on stdio, and `initialize` is optional.
- It stops when a client sends `shutdown`, or when its stdin closes. Keep a pipe to its stdin open for as long as it should run, so it never outlives your program; started with stdin from `/dev/null` (or `NUL`), it stops at once.
- Stdout carries nothing in this mode; logs still go to stderr.

## A minimal host

This Python program starts an app-server, lists the devices and stops it. It uses only the standard library. `portos` must be on `PATH`.

```python
import json
import subprocess

server = subprocess.Popen(
    ["portos", "app-server", "--listen", "stdio://"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    text=True,
    encoding="utf-8",
)
last_id = 0


def call(method, params=None):
    """Sends one request and returns its result, or raises its error."""
    global last_id
    last_id += 1
    request = {"jsonrpc": "2.0", "id": last_id, "method": method}
    if params is not None:
        request["params"] = params
    server.stdin.write(json.dumps(request) + "\n")
    server.stdin.flush()
    while True:
        line = server.stdout.readline()
        if not line:
            raise RuntimeError("portos app-server exited")
        response = json.loads(line)
        if response.get("id") == last_id:
            break
    if "error" in response:
        error = response["error"]
        raise RuntimeError(f"{method}: {error.get('data', {}).get('type')}: {error['message']}")
    return response["result"]


info = call("initialize", {"clientInfo": {"name": "example-host", "version": "1.0"}})
print("connected to", info["serverInfo"]["name"], info["serverInfo"]["version"])
routes = call("endpoints/list")["routes"]
print(len(routes), "devices")
for route in routes:
    print(route["localRouteId"], route["displayName"])
call("shutdown")
server.wait()
```

To turn a light off, send a `message/dispatch`:

```python
call("message/dispatch", {"target": "Kitchen", "message": "power/turn-off"})
```

The target is a route ID, `instance/native-id`, a native ID or an exact display name. The result's `outcome` is `completed` when the device acted. An `OUTCOME_UNKNOWN` error means the command may or may not have reached it: read the device's state with `attributes/query` before you send it again.

## Commands from an AI assistant

When your program forwards requests from an AI assistant, add `"origin": "mcp"` to each `message/dispatch`. The [MCP policy](cli.md#policy) then applies, so desktop control is refused unless `[mcp] allow_computer_use = true`. Without `origin`, requests run with local permissions. A client can never claim the cloud origin.

## Linking to Port OS Cloud

An embedded app-server can link the home to Port OS Cloud with `cloud/link`. It returns a code at once and waits for approval in the background; show the code, open the address, and poll `cloud/status`. See [connecting to Port OS Cloud](connect-to-port-os.md).
