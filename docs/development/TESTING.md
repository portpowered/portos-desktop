# Testing

The test strategy, levels and acceptance matrix are in [the test plan](../test-plan.md). This page explains how to run and add tests in this repository today.

## Run everything

```sh
cargo build --workspace          # integration tests start the real worker binaries
cargo test --workspace
python -m unittest discover -s sdk/python/tests
python -m unittest discover -s tests/python
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

CI ([`.github/workflows/ci.yml`](../../.github/workflows/ci.yml)) runs these steps on Linux, Windows and macOS. A change is not done until all of them pass locally.

Why build first: tests that spawn processes find binaries next to the test executable with `portos_testkit::workspace_bin`. They panic with a "run `cargo build --workspace` first" message if a binary is missing.

## What exists, by level

| Level | Where | What it covers |
|---|---|---|
| L0 unit | `src/**/tests.rs` in each crate | Framing, peer correlation and limits, config loading and the reconcile planner, names and messages, policy, computer-use encoding |
| L1 functional | `crates/portos-runtime/src/runtime/tests.rs` | The real runtime with in-memory workers (`InMemorySpawner`): reconcile, replace/disable/remove, degraded starts, crash → `OUTCOME_UNKNOWN` → backoff, ambiguous names, origin policy, IPC, config watcher |
| L1 functional | `crates/portos-runtime/src/broker.rs` | The computer-use broker on its daemon IPC endpoint: a fake-backed observe → click round trip (worker → endpoint → broker → helper backend) with scripted peer identities, the transport's uid/pid on Unix, unidentified peers closed unread, and the full process chain: a `portos-computer-use-worker` process (`PORTOS_COMPUTER_USE_BROKER`/`_SESSION`) driven over the plugin protocol reaches a `portos-computer-use-helper --connect` process through the endpoint |
| L1 functional | `crates/portos-computer-use/src/tests.rs` | The production computer-use engine with `FakeBackend`: observe → act → observe, stale observations, allowlist, input validation, session expiry and limits, display capture policy. The same suite (`tests/engine_suite.rs`) runs twice: in-process, and across the helper protocol (`RemoteBackend` ↔ `serve_backend`), plus helper-protocol error, version and connection-loss tests, and the user-session broker (`broker.rs`): the engine through the broker, identity refusals, one worker per helper, helper replacement, single-use attachments and a bounded, versioned handshake |
| L2 process | `crates/portos-testkit/tests/worker_process.rs` | A real worker subprocess over stdio |
| L2 process | `crates/portos/tests/run_modes.rs` | The `portos` binary: one-shot, exit codes, config and plugin commands, daemon ownership, concurrent daemons, app-server, MCP |
| L2 process | `crates/portos/tests/computer_use.rs` | MCP → daemon runtime → computer-use worker process, including image content and the MCP opt-in |
| L2 process | `crates/portos-computer-use/tests/helper_process.rs` | The production engine drives `portos-computer-use-helper --backend fake` over its stdio: observe → act → observe, a dead helper makes the computer unavailable and ends its sessions (`SESSION_UNAVAILABLE`), clean exit on disconnect, the backend must be named, and a helper process (`--session`) registering with the broker, serving the attached worker and exiting when the attachment ends (or exit 1 when refused) |
| L2 process | `crates/portos/tests/python_plugin.rs` | The Python plugin path: `portos` runs the Python mock light with the system Python; control, persisted state, crash → `OUTCOME_UNKNOWN`, the opt-in, no bytecode in the plugin directory |
| L2 process | `crates/portos/tests/hue_plugin.rs` | The Philips Hue plugin through the real `portos` binary against the fake bridge process: `portos secrets set`, list, control by name, attributes, a missing or wrong application key, two bridges as independent instances, `portos doctor` |
| L3 Philips Hue | `tests/python/test_philips_hue.py` | The Hue worker against the in-process fake bridge: canonical interfaces and attributes, every message, clamping, typed errors with nothing sent for bad requests, a bridge that hangs up mid-command → `OUTCOME_UNKNOWN`, an unreachable bridge → `UNAVAILABLE`, polling, `pair.py`, and mDNS discovery against a fake responder (`tests/fixtures/hue-bridge/fake_mdns.py`): compressed replies, duplicates and junk, malformed packets, zero, one or several bridges |
| Install (archive) | `tests/python/test_package.py` | `scripts/package.py` builds the standalone CLI archive: layout, `SHA256SUMS`, reproducible bytes; then `portos` from the extracted archive inits a home, installs the bundled plugin and controls it. Needs `cargo build --workspace` first, so CI runs `tests/python` after the build |
| Manual | `tests/python/test_philips_hue_physical.py` | Physical-bridge smoke test, skipped unless `PORTOS_HUE_BRIDGE` and `PORTOS_HUE_KEY` are set: every light is a valid route with readable attributes; with `PORTOS_HUE_LIGHT`, switches that light and restores it |
| L3 Python SDK | `sdk/python/tests/test_protocol.py` | The SDK over real pipes: handshake, binding, typed errors, malformed and oversized frames, shutdown and EOF, the minimum Python version |
| L2 process | `crates/portos/tests/no_orphans.rs` | F23: no worker outlives `portos stop`, a hard-killed daemon, or a one-shot command (the mock worker writes `worker.pid` in its data directory) |
| Docs | `crates/portos/tests/docs.rs` | Every subcommand and exit code is in the CLI guide; `docs/reference/cli.md` matches `--help` (regenerate with `PORTOS_UPDATE_DOCS=1`); relative Markdown links and their `#anchors` resolve; every error `data.type` and `data.reason` has an entry in `docs/reference/errors.md` (DOC06); every TOML example in the user docs passes `portos config validate` and every JSON example parses (DOC04); tagged guide walkthroughs run (DOC03, see below) |
| Docs | `crates/portos-config/tests/reference_docs.rs` | Every key of the config model, plugin manifest and computer-use settings is in `docs/reference/config.md` |

Tests named `mNN_…` cover the run-mode scenarios M01–M06 in the architecture plan. When you implement an `Fxx` row from the test plan, put the ID in the test name or a comment so the matrix can be traced.

L3 covers the Python SDK with the system Python; the locked `uv` environment arrives with M6. L4–L7 (packages, staging, hardware, release) are not built yet. They arrive with their milestones.

## Fixtures (`portos-testkit`)

- **`TestHome`:** a temporary home with `init` done and `allow_unsigned = true`. `install_mock_light(worker)` installs the mock-light plugin, and `add_mock_instance(id, extra_toml)` writes an instance file.
- **`MockLight`:** a deterministic light plugin (power on/off with attributes). It runs in-process for L1, or as the `portos-mock-light-worker` binary for L2.
- **`install_python_mock_light()`:** installs `tests/fixtures/plugins/mock-light-python` with `sdk/python/portos_sdk` vendored beside it, and sets `allow_system_python`. The Python mock light behaves like `MockLight` and takes the same config.
- **`install_philips_hue()` / `install_python_plugin(dir, id, version)`:** install `plugins/philips-hue`, or any Python plugin directory in the repository, the same way.
- **`tests/fixtures/hue-bridge/fake_bridge.py`:** a fake Philips Hue bridge (a CLIP v1 subset) with the bridge's own error replies. Python tests import `FakeBridge`; Rust tests run the file, which prints `127.0.0.1:<port>` and serves until stdin closes. `drop_puts` applies a change and then hangs up without answering.
- **`InMemorySpawner`:** runs every worker as an in-process `MockLight` over duplex pipes instead of spawning a process. The runtime, host and protocol are the real ones. It counts spawns, so tests can assert that nothing restarted.
- **`FakeBackend`** (in `portos-computer-use`, not testkit): a fixture app with a button and a text field. It renders its state into the PNG it returns and records every input in `effects`. `move_window()` makes earlier observations stale.

## Writing a test

- **Prefer the lowest level that proves the behaviour.** Policy and planning belong in L0/L1. Use a process test only when the process boundary is the point: framing, exit codes, stdio, locking.
- **Test real code with fake edges.** Tests use the production runtime, engine and config loader, and replace only the outside world: spawner, backend, network.
- **Wait on conditions, not sleeps.** Poll with a deadline, for example the `wait_exit` helper in `run_modes.rs`. When a test does need a fixed delay, it should be because the behaviour under test is time-based, such as a TTL.
- **Every test gets its own `TestHome`.** Tests run in parallel, so never touch the user's real home or a fixed path.
- **Process tests must not leak children.** Kill and wait on spawned processes, including on failure; the `Guard` in `run_modes.rs` does this.
- **Assert outcomes, not log text.** Exit codes, JSON fields and error `data.type` / `data.reason` are the contract.

## Testable docs

`crates/portos/tests/docs.rs` checks the user docs: the README files and everything under `docs/guides`, `docs/reference` and `docs/development`. The plans are left out because their examples are proposals.

- **TOML examples (DOC04).** Each ```` ```toml ```` block is checked by `portos config validate` in a fresh home:
  - an instance file (it has `[instance]`) is checked with its plugin installed;
  - a manifest fragment (`[runtime]`, `[permissions]` or `[plugin]`) is checked merged into the Python mock light's manifest;
  - anything else is checked merged into `portos.toml`.

  Blocks with `[mcp_servers]` belong to another program and are skipped. So are walkthrough files (`file=`), which their walkthrough checks. A documented `ed25519:...` placeholder is replaced with a real key. A guide that uses a new plugin needs a line in `install_plugin`.
- **Walkthroughs (DOC03).** Tag the blocks a reader follows in order:
  - ```` ```sh test ```` lines must exit 0. `portos` runs the real binary with `PORTOS_HOME` set to a fresh home. `mkdir <dir>` and `cp -r <src> <dest>` work in the working directory; `<src>/.` copies a directory's contents. End a line with `# -> text` to also require `text` in its output.
  - ```` ```<lang> file=<path> ```` blocks are the content of that file. `./path` is in the working directory, and any other path is in the home. A TOML block for a file that already exists is merged into it, for example ```` ```toml file=config/portos.toml ```` after `portos init`.

  The working directory looks like a checkout. It holds `sdk/python/portos_sdk` and `plugins/philips-hue`, and `./computer-use`, a release of the bundled plugin. Pipes, variables and other programs are refused. Leave untagged anything that needs a daemon, the network or hardware. The CLI quickstart, the [plugin-authoring guide](../guides/plugin-authoring.md) (which runs a Python worker) and the Hue guide's install step are tagged.

## Flaky tests

A flaky test is a bug. Do not retry it in CI or mark it `#[ignore]` without an issue that names the owner and the failing seed or log. Fix the race, usually by replacing a sleep with a condition. Do not lengthen timeouts.
