# Network printers (IPP) from the command line

The `ipp-printer` plugin makes every network printer that speaks IPP a Port OS device that reports its state and its supply levels: whether it is idle, printing or stopped, why, and how much toner or ink is left. Driverless printers (IPP Everywhere, AirPrint, Mopria) all do. You can then read them with `portos devices show`, from a daemon, or from an AI coding tool through `portos mcp`, for example to answer "is the printer low on toner?".

The plugin is read-only unless you let it print. Until then, the only request it sends a printer is IPP Get-Printer-Attributes: it never prints, cancels a job or changes a setting. With `allow_print`, it can also [print images](#4-print). Everything stays on your network: the plugin finds printers with mDNS and talks to them directly over IPP, never through a cloud service or a print queue such as CUPS.

> **Status (development builds).** The plugin is in this repository (`plugins/ipp-printer`) and runs with the system Python (3.9 or newer, standard library only). Packaged, signed releases with a managed Python arrive with M6. Until then, install it from a checkout as shown below.

## 1. Install the plugin

From a checkout of this repository, put the plugin and the Port OS Python SDK together in one release directory, then install it:

```sh
portos init
mkdir ipp-release
cp -r plugins/ipp-printer/. ipp-release/
cp -r sdk/python/portos_sdk ipp-release/portos_sdk
portos plugin install --from ipp-release
```

Development builds run only plugins you allow. In `config/portos.toml`, allow unsigned plugins (or [sign the release](cli.md#plugin-signatures)) and the system Python:

```toml
[plugins]
allow_unsigned = true

[runtimes.python]
allow_system_python = true
```

## 2. Create the instance

There is nothing to pair: a printer answers attribute requests from anything on the local network. Write `config/instances.d/printers.toml`:

```toml
schema_version = 1

[instance]
id = "printers"
plugin = "ipp-printer"
version = "0.1.0"

[config]
```

With an empty `[config]` the plugin finds printers itself. To list printers from the command line first, run `python ipp-release/ipp_discovery.py`; `python ipp-release/ipp.py ipp://192.168.1.40:631/ipp/print` shows what one printer reports.

| Key | Default | Meaning |
|---|---|---|
| `hosts` | none | Printers to read, each an IPP printer URI such as `["ipp://192.168.1.40:631/ipp/print"]`, or an address or `host:port` (port 631 and path `/ipp/print` by default). When set, the plugin does not look for printers. Use it on networks that block mDNS. `ipps://` is not supported. |
| `discovery_timeout_ms` | `3000` | How long to wait for printers to answer the mDNS query. |
| `request_timeout_ms` | `5000` | How long to wait for a printer. |
| `poll_interval_ms` | `60000` | How often to look for printers and read their state and supplies. `0` turns polling off; each `portos devices show` then reads the printer when asked. |
| `allow_print` | `false` | Lets this instance print: its printers gain the `printer` interface. See [Print](#4-print). |

For example, to read one printer whose address you know:

```toml
schema_version = 1

[instance]
id = "printers"
plugin = "ipp-printer"
version = "0.1.0"

[config]
hosts = ["ipp://192.168.1.40:631/ipp/print"]
poll_interval_ms = 300000
```

## 3. Read your printers

```sh
portos devices list
portos devices show "Office Printer"
```

Without a daemon, each command starts the plugin, finds the printers, reads them and stops again, which takes a few seconds. Run `portos daemon` to keep it warm.

| Interface | Messages | Attributes |
|---|---|---|
| `connectivity` | none | `reachability` (`OK` or `UNREACHABLE`) |
| `printer` | `get-job` and `cancel-job`; with `allow_print`, also `print-document` (see [Print](#4-print)) | `printer-state`, `supplies` |

| Attribute | Meaning |
|---|---|
| `printer-state` | `value`: `IDLE`, `PROCESSING` (printing) or `STOPPED`. `acceptingJobs`: whether the printer takes new jobs. `reasons`: what needs attention, such as `MEDIA_EMPTY`, `MEDIA_JAM`, `MARKER_SUPPLY_LOW` (toner or ink is low) or `COVER_OPEN`, and `OTHER` for anything else; empty when nothing does. |
| `supplies` | `items`, one per toner or ink cartridge, drum or waste container: `name`, `type` (`TONER`, `INK`, `DRUM`, `WASTE`, `RIBBON` or `OTHER`), `color` (such as `#00FFFF`) and `levelPercent`. A level the printer does not report is left out; many say only that some is left. |

The other attributes are the plugin's own, and stay on this computer:

| Attribute | Meaning |
|---|---|
| `state-reasons` | The printer's own reasons for its state, as IPP keywords such as `toner-low-warning`, `media-empty-error` or `media-jam-error`. Empty when there is nothing to report. |
| `state-message` | The printer's own description of its state, if it gives one, such as `Paper jam in tray 2`. |
| `location` | Where the printer is, as set on the printer. |

- Each printer says what it is: its make and model (`printer-make-and-model`) become the route's manufacturer and model, and its kind is `PRINTER`.
- The `printer` interface also says what the printer takes, from its own answers: document types (`image/jpeg`, `image/png` and `application/pdf` where it can print them), sides, color modes (`COLOR`, `MONOCHROME`) and paper sizes.
- When the instance is published, a printer is declared to Port OS Cloud in the `printer` profile with `connectivity` and `printer`, so Port OS Cloud sees its state and supplies, and can print with `allow_print`.

A printer's ID comes from its UUID, for example `printers/2c1a4f9e-0b7d-4e33-9a51-6d2f0c8e7b10`. It stays the same when the printer gets a new IP address. A printer that reports no UUID is named by its address and port instead. A printer that stops answering is listed as `unavailable` with `reachability` `UNREACHABLE`; a printer that answered once stays listed until the daemon restarts, because mDNS answers are easily lost on Wi-Fi.

From an AI coding tool, add `portos mcp` as described in the [CLI guide](cli.md#use-from-an-ai-coding-tool-portos-mcp); the printers appear to it as devices.

## 4. Print

Printing is off by default, because it uses paper and toner and most printers ask nobody for a password. To turn it on for an instance, add `allow_print` to its `[config]`:

```toml
schema_version = 1

[instance]
id = "printers"
plugin = "ipp-printer"
version = "0.1.0"

[config]
allow_print = true
```

Anyone who can send this computer's devices a command can then print: you, a daemon's local clients, AI tools you gave `portos mcp`, and, when the instance is published, Port OS Cloud.

The printers' `printer` interface then has `print-document` too:

| Message | Body | Reply |
|---|---|---|
| `print-document` | `document` (required): `{data, mimeType}`, the document in base64. Optional: `title`, `copies` (1 to 99), `sides` (`ONE_SIDED`, `TWO_SIDED_LONG_EDGE` or `TWO_SIDED_SHORT_EDGE`), `colorMode` (`AUTO`, `COLOR` or `MONOCHROME`) and `media`, a PWG media name such as `na_letter_8.5x11in` or `iso_a4_210x297mm`. | `print-document-response` |
| `get-job` | `jobId` | `get-job-response` |
| `cancel-job` | `jobId` | `cancel-job-response` |

Each reply has the `job`: its `jobId` (a string, such as `"101"`), its `state` (`PENDING`, `HELD`, `PROCESSING`, `STOPPED`, `CANCELED`, `ABORTED` or `COMPLETED`), and `pagesCompleted` when the printer counts pages. After `cancel-job` the state reads `CANCELED` once the printer has stopped the job. A completed `print-document` means the printer accepted the job, not that the paper is out yet: follow it with `get-job`. While a job it sent is not done, the plugin also reads the printer every 2 seconds, whatever `poll_interval_ms` says, so `printer-state` shows it `PROCESSING`, or `STOPPED` and why; it stops once the job is done, or after 15 minutes.

What it prints:

- **The printer's own formats, as they are.** Most driverless printers take JPEG (`image/jpeg`); some also take PDF. The error for a format the printer lacks lists what it takes.
- **PNG** (`image/png`), drawn by the plugin as a PWG raster page, which every IPP Everywhere printer takes. The image is scaled to fit the page inside a quarter-inch margin and centered, and transparent parts are left white. In `MONOCHROME` the page is drawn in gray. Each copy is drawn as a page of its own on its own sheet, because many printers ignore `copies` for raster, so `sides` has no effect on a PNG.
- **At most 512 KiB** per document, because it travels inline in one message, also when Port OS Cloud sends it. Sending a URL instead is not supported yet.

Each job is first checked with IPP Validate-Job, which prints nothing. If the printer would refuse it or ignore part of it, such as two-sided printing on a printer without a duplexer, nothing is printed and the error says what it lacks. `get-job` and `cancel-job` work only on jobs this instance sent to that printer since the daemon started, so other people's jobs are left alone. Without `allow_print` there are none.

For example, to print a photo from the command line, put the body in a file and pass it with `--body-file`, because an image is too large for a command line:

```powershell
$data = [Convert]::ToBase64String([IO.File]::ReadAllBytes("photo.jpg"))
@{ document = @{ data = $data; mimeType = "image/jpeg" }; title = "Photo"; colorMode = "MONOCHROME" } | ConvertTo-Json | Set-Content print.json
portos devices control "Office Printer" printer print-document --body-file print.json --json
portos devices control "Office Printer" printer get-job --body '{"jobId": "101"}'
```

On macOS or Linux:

```sh
printf '{"document": {"mimeType": "image/jpeg", "data": "%s"}, "title": "Photo"}' "$(base64 < photo.jpg | tr -d '\n')" > print.json
portos devices control "Office Printer" printer print-document --body-file print.json --json
```

If the connection drops after the printer received the job, the error is `OUTCOME_UNKNOWN`: the printer may be printing it. Look at the printer before you send it again; the plugin never sends a job twice by itself.

## Troubleshooting

The plugin's errors have type [`UNAVAILABLE`](../reference/errors.md#unavailable), with the reasons in the [error reference](../reference/errors.md#ipp-printers).

| What you see | Why | What to do |
|---|---|---|
| No printers in `portos devices list`, and the instance is `degraded` | No printer answered the mDNS query. Some routers and guest networks block it, and a VPN can take the query to another network. | Check that the computer is on the same network as the printer, then set `hosts`. |
| Exit code 1, `DEVICE_UNREACHABLE` | The printer is off, asleep without network standby, or changed its address. | Turn it on. With `hosts`, check the address. |
| Exit code 1, `IPP_STATUS_` and four hex digits, such as `IPP_STATUS_0403` | The printer answered with an IPP error, here `client-error-not-authorized`: it may require a login for attribute requests. | Check the printer's IPP settings in its web page. |
| Exit code 8, `PRINTING_DISABLED` | The instance does not allow printing. | Set `allow_print = true` in its `[config]`. |
| Exit code 2, `UNSUPPORTED_DOCUMENT_FORMAT` | The printer cannot print that kind of document. | Send a JPEG or a PNG. To print a PDF on a printer without PDF support, save its pages as images first. |
| Exit code 2, `IPP_STATUS_040B` | The printer lacks a choice the job asked for, such as that media or two-sided printing. The message names it. | Leave the option out, or pick one the printer has. |
| Exit code 6, `OUTCOME_UNKNOWN` | The connection dropped after the printer received the job or the cancel. | Check the printer before you try again. |
| Exit code 1, `HTTP_STATUS_` and a number, such as `HTTP_STATUS_404` | Something answered on the address that is not the printer's IPP service, or the path is wrong. | Check the URI in `hosts`; most printers use `/ipp/print`. |

## Limits

- Read only unless `allow_print` is set. Even then, it cannot pause the printer, reset counters, or list or cancel jobs it did not send.
- `printer-state` reasons are mapped from IPP; ones the interface has no name for, such as an overheated fuser, read `OTHER`. `state-reasons` keeps the printer's own keywords.
- It prints only formats the printer takes itself, and PNG. A PDF prints only on a printer that takes PDF; Word and other documents do not print at all.
- One document per job, at most 512 KiB, sent inline. A PNG is drawn as one page per copy of at most 6 million pixels, all copies together at most 64 MiB of raster, and an interlaced PNG is refused.
- The jobs it sent are remembered only until the daemon restarts.
- IPP over TLS (`ipps://`) and printers that require a login are not supported.
- Supply levels are the printer's own estimate, and some printers report them only in coarse steps.
- Only IPv4 addresses are found with mDNS; an IPv6 printer can be given in `hosts`.
