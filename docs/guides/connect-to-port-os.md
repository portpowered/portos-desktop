# Connect to Port OS Cloud

Linking this computer to your Port OS account lets Port OS Cloud, and the AI assistants you use through it, reach the devices you choose to share. Linking is optional: everything else in Port OS works without it, and unlinking never stops local control.

> **Status (development builds).** Linking, unlinking, choosing what to share and the connection to the Port OS device gateway work now, and are tested against a local stand-in for Port OS Cloud. Before its first connection the daemon pairs the link with Port OS Cloud's Port OS Device plugin, sending this installation's ID and the computer's name ([pairing](../how-it-works/cloud-connection.md#pairing)). That plugin is not deployed in Port OS Cloud yet, so against the real service pairing is refused, the connection shows `"connection": "refused"` and the computer receives no commands. That changes on the Port OS Cloud side; no update to this computer's link is needed.

## Before you start

You need a Port OS account and a home that `portos` has set up:

```sh test
portos init
portos cloud status              # -> "state": "unlinked"
```

## Link this computer

```sh
portos cloud link
```

`portos cloud link` prints a code and a web address, then waits:

```text
To link this computer to Port OS Cloud, open https://… and enter the code ABCD-EFGH
Waiting for approval...
```

1. Open the address in any browser, on this computer or another one, such as your phone. When you run the command at a terminal on a desktop, Port OS opens the page in your default browser for you; pass `--no-browser` to stop that.
2. Sign in to your Port OS account if asked.
3. Check that the code on the page matches the one in your terminal, then approve.

The command then stores the link and prints the link state. Approving gives this computer permission to read and update its own devices in your account and to send and receive their messages (the scopes `endpoint:read`, `endpoint:write`, `message:read` and `message:send`). It does not give this computer access to the rest of your account.

The code works once and for a limited time. If you take too long or decline on the website, nothing is stored; run `portos cloud link` again for a new code. Linking works the same over SSH or on a computer without a screen: open the address on another device.

The link is stored in the home's `private/cloud/` folder, next to the plugin secrets. Treat that folder like a password; it is never printed, including by `portos cloud status` and `portos doctor`.

## Choose what Port OS Cloud can reach

A new link shares nothing. Two settings decide what Port OS Cloud may control, and both are checked by this computer on every request:

1. **Turn on the device client** in `config/portos.toml`:

   ```toml
   [device_client]
   enabled = true
   ```

2. **Share each instance** whose devices Port OS Cloud may control:

   ```sh
   portos cloud publish lights       # sets [cloud] publish = true in config/instances.d/lights.toml
   portos cloud unpublish lights     # stops sharing it again
   ```

   A running daemon applies the change before the command returns, so a request from Port OS Cloud right after `unpublish` is already refused.

   While connected, the state of a shared instance's devices, such as whether a light is on, is sent to Port OS Cloud when the connection opens and whenever it changes. Nothing about an instance that is not shared is sent.

Desktop control (computer use) needs a third setting, `[desktop] remote_control = true`, on top of sharing the computer-use instance. See [the configuration reference](../reference/config.md).

`portos doctor` warns when the computer is linked but Port OS Cloud could reach nothing because the device client is off or no instance is shared.

## Check the link

```sh
portos cloud status
```

prints `"linked": true` with the granted scope, or `"linked": false`. `portos status` includes the same field.

When a daemon (or a program embedding `app-server`) is running, it holds the connection Port OS Cloud uses to reach this computer, and `cloud status` adds a `connection` field:

| `connection` | Meaning |
|---|---|
| `online` | Connected to the device gateway; shared devices can be controlled from Port OS Cloud. |
| `connecting` | Opening the connection. |
| `offline` | Not connected right now, for example without a network. It retries on its own, waiting longer each time, up to a minute. |
| `disabled` | Linked, but `[device_client] enabled` is off. |
| `refused` | Port OS Cloud refused this link, or another computer took over the same link. It stops trying; restart the daemon or link again. |
| `revoked` | The computer was removed from your account. Link it again if you want it back. |

One-off commands such as `portos devices list` without a daemon never connect, so they never take the connection away from a running daemon. Turning `[device_client] enabled` off or on takes effect in a running daemon within a few seconds, and `portos cloud unlink` closes the connection first.

## Unlink

```sh
portos cloud unlink
```

This tells Port OS Cloud to revoke the link, then removes it, and any events still waiting to be sent, from this computer. Local devices keep working.

The result says whether Port OS Cloud confirmed it:

- `"revokedAtServer": true`: the link is gone everywhere.
- `"revokedAtServer": false`: Port OS Cloud could not be reached or did not confirm. The link is still removed from this computer, so it cannot be used from here, but remove the computer from your account on the Port OS website too.

To link to a different account, unlink first: `portos cloud link` refuses to replace an existing link ([`ALREADY_LINKED`](../reference/errors.md#already_linked)).

## Link from an app

Programs that embed Port OS (see [embedding with `app-server`](cli.md#embed-in-another-program-portos-app-server)) link through the local API instead of the terminal: `cloud/link` returns the code and address at once, the runtime waits for approval in the background, and `cloud/status` reports `linking` until it is done. The methods are listed in [the CLI guide](cli.md#embed-in-another-program-portos-app-server).

## When something goes wrong

| What you see | What it means |
|---|---|
| [`CLOUD_UNREACHABLE`](../reference/errors.md#cloud_unreachable) | No network, or a proxy or firewall blocks `auth.portoperatingsystem.com`. Local control is unaffected. |
| [`LINK_DENIED`](../reference/errors.md#link_denied) | The link was declined on the website. |
| [`LINK_EXPIRED`](../reference/errors.md#link_expired) | The code expired before it was approved. |
| [`ALREADY_LINKED`](../reference/errors.md#already_linked) | This computer is already linked. Unlink first. |
| [`CLOUD_REJECTED`](../reference/errors.md#cloud_rejected) | Port OS Cloud refused the request; `data.oauthError` has its reason. |
| [`GRANT_REVOKED`](../reference/errors.md#grant_revoked) | The computer was removed from your account. Link it again if you want it back. |
| `"connection": "refused"` | Port OS Cloud refused to pair this link ([`PAIRING_REFUSED`](../reference/errors.md#pairing_refused) in the daemon's log) or did not accept it for the device gateway, or the same link connected from somewhere else. While Port OS Cloud's Port OS Device plugin is not deployed, this is expected against the real service. |
| `"connection": "offline"` for a long time | A proxy or firewall blocks `devices.portoperatingsystem.com` (WebSocket over HTTPS, port 443). Local control is unaffected. |

`portos doctor` checks the link without using the network.
