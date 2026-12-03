# PortOS Desktop — engineering test, CI and release plan

**Status:** Proposed test specification · 2 December 2026  
**Companions:** [Architecture and delivery plan](architecture-plan.md) · [Release plan](release-plan.md) · [Docs plan](docs-plan.md) · [Computer-use contract](computer-use-contract.md)

## 1. Test philosophy and acceptance policy

**Release sequencing:** Phase A is Computer Use + Connect; Phase B is Philips Hue. Mock light/sensor packages remain valuable generic multi-route stress fixtures, but no real Hue hardware or customer Hue integration gates Release 1. The native `mock-computer` fixture and real computer-use plugin with an injected fake backend are the primary vertical slice in Phase A. Phase B adds production Python dependency provisioning, actual Hue and multiple remote endpoints to the release gate. Run generic Python fixture tests as early as possible; if the production runtime manager is shipped in Release 1, all applicable runtime tests must pass then. See [computer-use contract](computer-use-contract.md) for canonical capability gates.

Build testability into the first daemon commit. The main functional suite must run without a Port OS account, production credentials, external network, physical Hue bridge, GUI session, installed system Python or admin privileges. The same production runtime, state machine, routing logic, serialization, auth client and configuration reconciler run under deterministic dependency substitutes. A second layer exercises actual child processes and local mock HTTP/WSS servers. A third installs and runs the actual signed release package in clean OS environments. Finally staging and hardware tests catch differences that mocks cannot.

**Do not choose between mocks and end-to-end tests.** Use each at the correct boundary. A mocked high-level `DeviceClient` is useful for orchestration tests, but cannot prove HTTP request construction, OAuth handling or gateway message parsing. Similarly, a fake plugin API cannot prove stdio framing, backpressure, process termination or Python package installation. The edge is the injected transport or OS adapter, not the business logic we are trying to verify. Follow the Go `http.RoundTripper` model: pass in a client/executor with scripted responses and assert the actual requests emitted by production code.

No test should touch a real customer account or home device. Real-service tests use dedicated isolated staging tenants, ephemeral least-privilege grants and allowlisted hardware. Default PR and installer fixture tests must fail closed if they try unexpected network access. No test-only bypass of authentication, signatures or sandboxing is compiled into release executables.

## 2. Dependency injection architecture

Use explicit Rust constructor injection at side-effect boundaries, not global mutable mocks, magic environment variables scattered across domain code, or a service locator. The `portos` binary constructs `RuntimeDeps::production()` in its composition root; tests construct explicit alternate adapters and then run the same runtime. Async object-safe traits can use boxed futures or `async_trait` where needed. Prefer small cohesive traits and concrete types within pure domain code. Share fixture definitions across Rust, Python, subprocess tests and packaging tests. Every adapter has a contract test suite runnable against real and fake versions where meaningful.

```rust
// Proposed Rust shape (illustrative, not compiled).
pub struct RuntimeDeps {
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdSource>,
    pub config_source: Arc<dyn ConfigSource>,
    pub config_watch: Arc<dyn ConfigWatch>,
    pub store: Arc<dyn StateStore>,
    pub packages: Arc<dyn PackageInstaller>,
    pub runtimes: Arc<dyn RuntimeProvisioner>,
    pub worker_factory: Arc<dyn WorkerFactory>,
    pub secrets: Arc<dyn SecretStore>,
    pub http: Arc<dyn HttpExecutor>,
    pub websocket: Arc<dyn WebSocketConnector>,
    pub desktop: Arc<dyn ComputerBackend>,
    pub media: Arc<dyn MediaStore>,
    pub policy: Arc<dyn PolicySource>,
}
```

A concrete `PortOsDeviceClient` consumes `HttpExecutor`, `WebSocketConnector`, clock, entropy/ID source and credential store. Keep OAuth, DPoP proof creation, URL/path/header construction, retry classification, JSON codecs, mapping and reconciliation real. Inject key generation/signing where platform hardware is unavailable, with test keys that genuinely sign and are verified by tests. Crypto entropy must never become deterministic in production. A real `PluginPeer` consumes an async duplex byte stream and process lifetime handle; only inject transport/process creation. High-level `WorkerFactory` fake is sufficient for pure planner/executor tests, while process tests use the real supervisor and peer.

| Seam | Production | Fast fake | Functional boundary test |
|---|---|---|---|
| HTTP | reqwest/rustls adapter; explicit timeouts | Scripted request matcher → response/error | Real request builder/codec, local HTTP/TLS mock server for adapter tests |
| WSS | Existing Port OS client transport / tungstenite | In-memory bidirectional frame channels | Real handshake/frame client against loopback mock WSS |
| Worker process | Tokio spawn, OS child cleanup | Scripted fake worker handle | Real JSONL peer via duplex pipes; actual mock executable/Python child |
| Config input/watch | TOML + OS watcher | Snapshot/trigger channel | Real temporary files and watcher; pure plan assertions |
| Persistence | SQLite, real filesystem | In-memory store only where useful | Real SQLite/temp dirs for transactions, restart, migrations |
| Package/provision | Signature verification, locked uv/CPython | Recorded installer/provisioner | Local signed fixture registry, actual pinned interpreter/wheelhouse |
| Secrets/identity | OS vault/service storage | Scoped in-memory store + test keys | Platform service-account credential persistence test |
| Clock/timers | Monotonic + UTC | Paused Tokio time and explicit fake clock | Backoff, TTL, deadlines, sleep/wake simulator |
| IDs/jitter | Secure IDs, random jitter | Deterministic sequence/seed | Production uniqueness/format tests; real crypto for auth |
| Vendor API/discovery | Hue library, HTTP, mDNS/SSDP | Fake bridge/adapter | Local fake vendor HTTP server with recorded requests |
| Desktop backend | OS APIs | Virtual app tree and screen | Real interactive OS test app and permissions |
| Service host | SCM/launchd/systemd | Controlled cancellation source | Actual install/boot/stop/restart/uninstall in VM |
| Media | Private files/handles, quotas | Temp store with injected IO failure | Real file quota/hash/expiry, cloud adapter mock |

Not all seams need abstractions on day one. Use real temp filesystem and SQLite for most config and state tests rather than reimplementing OS behavior in mocks. Inject faultable file operations only where exercising atomicity/error paths otherwise requires unreliable race timing. Keep signing and policy checks in production code even when using fixtures. Production endpoints are immutable trust defaults; test staging endpoints are explicit administrator/dev configuration with local test CA if necessary, not hidden bypass flags or `accept_invalid_certs`.

### 2.1 HTTP executor equivalent to Go HTTP transport

```rust
// Contract proposal. Request and response preserve method, URI, headers,
// status and body; production adapter handles streaming/size/deadlines.
#[async_trait]
pub trait HttpExecutor: Send + Sync {
    async fn execute(&self, req: HttpRequest) -> Result<HttpResponse, TransportError>;
}

let http = ScriptedHttp::new()
    .expect("POST", "/auth/token")
    .assert_header("content-type", "application/x-www-form-urlencoded")
    .assert_form("grant_type", "refresh_token")
    .respond_json(200, fixture("auth/refresh-success.json"))
    .expect("POST", "/messages")
    .assert_json(fixture("device/reply-expected.json"))
    .respond_json(200, fixture("device/reply-accepted.json"));
// Run the real client with Arc::new(http), not a mocked OAuth function.
```

Method/path/header/body assertions must support exact JSON semantics independent of property order, predicates for dynamic timestamps/IDs, JWT/DPoP cryptographic validation, custom response headers, delayed or fragmented responses, network errors and cancellations. Redact credentials in expectation diffs. Default deny unmatched requests and fail on unused expectations. Support unordered matching groups when independent operations may legitimately execute in parallel; strict sequences for auth rotation and registration. Include content size limits, pagination, unknown fields/enums, HTTP 401/403/409/429/5xx, malformed bodies, TLS failures, dropped response after server commit and retry/idempotency tests. Real local mock HTTP server suite validates `ReqwestHttpExecutor` request/response conversion and timeouts. The fixture examples use public paths [1]; exact device grant and report bodies must be taken from pinned source.

### 2.2 WebSocket connector

```rust
#[async_trait]
pub trait WebSocketConnector: Send + Sync {
    async fn connect(&self, request: WsConnectRequest) -> Result<Box<dyn WsConnection>, TransportError>;
}

// Scriptable full-duplex peer: send/expect/close/drop/barrier/advance.
```

`WsConnection` exposes typed text/binary/ping/pong/close frames and transport errors. Fake connector validates expected URL, authorization and negotiated protocol, then returns a duplex channel. Test script may push a server command while client reports state, close mid-request, duplicate/reorder application messages within supported semantics, stall writes, reject handshake, expire auth, issue reconnect and wait for registration. Use fake time for deterministic ping/pong, backoff and expiry. A separate loopback mock gateway with real TLS/upgrade validates actual adapter behavior and framing, including fragmentation and maximum size. Use real production parser and correlation logic; do not encode a fake gateway protocol as fact. Add sanitized golden frames from `portos-api` and Echo after M0 and schema-check fixtures in CI. Use existing staging simulator APIs for user-facing real REST/MCP tests, but do not confuse those with a mock of the device gateway.

### 2.3 Plugin RPC transport and process fixtures

Three depths:

1. `FakeWorkerFactory`: for planner/reconciliation/failure logic. Script initialize/start/enumerate/stop, route ownership, health, exit and delay; assert spawn count, generation, config and data directory. No JSON required at this layer.
2. In-memory real `RpcPeer` over `tokio::io::duplex` (or two independently bounded streams). Drive actual newline framing, pending map, reverse requests, notifications, cancellation and queues. Small buffers and barriers make head-of-line and deadlock tests reproducible.
3. Actual fixture executable and Python wheel/entrypoint. Launch via the production supervisor in a temporary home, optionally via installed daemon. They run a real protocol peer, generate routes and maintain fixture state on disk. No test-only service binary. Include a misbehaving child and descendant process to validate platform cleanup.

Fixture plugin `mock-light` exposes 2 stable local routes using canonical power/brightness interface fixtures, emits state updates, records side effects and writes state to its instance data directory. Two instances reuse one immutable environment, data stays independent. Fixture options (only fixture package, not real production plugins): startup delay, request delay, reverse secret request, health degradation, route change, invalid JSON, oversized frame, unsolicited notification flood, out-of-order results, exit before/after side effect, ignore shutdown, spawn child, stall stdout. Use deterministic barriers where possible; avoid sleeps as ordering assumptions. `mock-computer` exposes a fake app tree/screenshot, session lock/revoke, records input effects and supports stale snapshot detection. `mock-sensor` emits attributes and bounded bursts. Create a minimal native fixture and equivalent Python fixture to prove language independence.

### 2.4 Config reconciliation: pure plan + real execution

Split `load/validate -> plan(desired, observed) -> apply(plan, deps)`. `Plan` should contain typed operations with target revision, preconditions and explicit dependency order; pure planner can be table-tested and property-tested. Test production `apply` with fake worker/package/runtime adapters and real temp SQLite. Then run actual config files + watcher + native/Python fixture against a live daemon; assert observed state via local API rather than inspecting internal tasks. Use fake watcher triggers for deterministic tests, real watcher suite for integration behavior. Force atomic-write failures, duplicate IDs, invalid file, interrupted upgrade, stale plan, deletion, changes while applying, policy revoke and shutdown races. Verify unchanged config does not respawn or reinstall, invalid config preserves last-known-good and errors are surfaced. Use deliberate file truncation and restart tests to prove durable behavior.

## 3. Reusable functional scenario runner

Create `portos-testkit` and a scenario DSL (Rust builder or data files with strictly typed steps; no test logic hidden in production). Example tree:

```text
crates/portos-testkit/src/
  harness.rs             # composition root for tests, temp home, cleanup
  scripted_http.rs       # Go RoundTripper-like request expectations
  scripted_ws.rs         # duplex frame script
  fake_worker.rs         # process/generation/lifecycle scripting
  fixture_packages.rs    # fixture registry and manifests
  clock.rs               # paused time / explicit advance
  assertions.rs          # endpoint/route/state/dispatch/process counts
fixtures/portos/
  manifest.json          # upstream commit + schema SHA-256, provenance
  auth/                  # redacted discovery/token/refresh/revoke examples
  gateway/               # captured or source-derived canonical frames
  routes/  messages/  capabilities/  errors/
tests/fixtures/plugins/
  mock-light-native/  mock-light-python/  mock-sensor/  mock-computer/
tests/functional/
  computer_loop.rs  cloud_link.rs  reconcile.rs  concurrency.rs
  local_hue_like.rs  # generic mock-light coverage; physical Hue is Phase B
  offline_restart.rs  policy.rs  media.rs  shutdown.rs
```

```rust
// Illustrative test API, not an existing library.
#[tokio::test(start_paused = true)]
async fn cloud_command_interleaves_with_local_and_reverse_rpc() {
    let mut h = Harness::new().with_real_sqlite().with_scripted_cloud()
        .with_duplex_rpc_peer().with_mock_light("home").start().await;
    h.await_ready("home").await;
    h.cloud.link_using_fixtures().await;
    let slow = h.cloud.send_command("light-a", "turn-on").await;
    h.worker("home").await_reverse_request("secret/get").await;
    let fast = h.local.dispatch("light-b", "turn-on").await;
    h.worker("home").complete(fast).await;
    h.assert_completed(fast).await;
    h.worker("home").complete(slow).await;
    h.assert_cloud_reply(slow).await;
    h.assert_no_unexpected_io().await;
    h.shutdown().await;
    h.assert_no_live_workers_or_pending_requests().await;
}
```

Use a scenario runner with selectable drivers: `in_process`, `duplex`, `subprocess`, `installed_service`, `staging`. Some scenario actions apply to only some drivers, e.g. fake time cannot advance real SCM timers; assert equivalent external invariants with appropriate real timeouts. Never use unbounded timeouts or rely on test execution order. Each test gets unique home, IPC address, port, DB and fixture identity. Always clean up descendants, credentials, temp dirs and simulator devices; on failure preserve redacted logs, scenario trace, seed and process status as CI artifacts. Use test-wide watchdogs for deadlock detection. For real services use isolated VMs instead of sharing a global service name across parallel jobs.

## 4. Test levels and commands

| Level | What is real | Typical entry point (proposed) | Trigger |
|---|---|---|---|
| L0 Unit/property | Pure planner, codecs, identities, policies, lifecycle reducers | `cargo test --workspace --locked` | Every PR |
| L1 Isolated functional | Runtime + real schemas/SQLite + edge mocks | `cargo nextest run -p portos-functional-tests` | Every PR |
| L2 Transport/process | Real HTTP/WSS clients, stdio peer, real subprocess, mock vendor server | `cargo nextest run -p portos-process-tests` | PR matrix |
| L3 Python SDK/integration | Locked Python fixture + SDK, vendor mocks | `uv run --locked pytest` | Every PR |
| L4 Package/install | Actual MSI/PKG/DEB, service manager and fixture packages | `tests/installation/<os>/smoke` | Packaging PRs, main, RC |
| L5 Staging API | Existing authorized Port OS API/device gateway, isolated simulators | `tests/staging/run` | Nightly / RC |
| L6 Physical/GUI | Real native GUI session and permissions (Phase A); real Hue bridge (Phase B) | Hardware runners/manual checklist | Nightly as available / required RC for shipped integrations |
| L7 Release/deploy | Signed candidate, update channel, rollback and upgrade | Protected release workflow | Release candidate |

Names are proposed until repository scaffolding is created. Use `cargo nextest` where suitable, ordinary `cargo test --doc`, `cargo fmt --check`, Clippy with warnings as errors for project code, pinned Rust toolchain, `cargo audit`/`cargo deny`, Python lock and Ruff/type checks, schema/codegen drift check. Add fuzz targets for JSONL decoder, manifest/archive/path validation and protocol deserialization; run short deterministic seeds on PR and longer campaigns nightly. Use Loom or targeted concurrency models for small synchronization primitives; avoid modeling the entire application in Loom. Use Tokio paused time for asynchronous retry scenarios. Record coverage for domain and failure branches, not arbitrary global percentages; require regression tests for fixed defects.

## 5. Functional acceptance matrix

Each row is a scenario ID to turn into executable fixtures. P0 means must pass before merge/release as applicable. P1 extends coverage but is release-blocking if feature advertised. Verify canonical schemas and outcome codes rather than asserting implementation-specific task order.

| ID | Scenario | Expected invariant | Layer |
|---|---|---|---|
| F01 | Empty config, no cloud, no Python | Local daemon ready; no external network, no implicit runtime download | L1/L4 P0 |
| F02 | Create computer and mock-light config/package | Worker starts; routes stable; local query/control returns correct attributes; actual Hue is Phase B | L1–4 P0 |
| F03 | Two instances same package | Shared env; separate data/secrets; no cross-instance routes or state | L1–4 P0 |
| F04 | Config edit, invalid TOML/schema, duplicate instance | Reject invalid; last-known-good running; one replacement for valid revision | L1/L2 P0 |
| F05 | Disable/delete/reenable instance | Stops and withdraws routes; data retained; stable identity on reenable | L1/L2 P0 |
| F06 | Watcher burst / missed event / stale revision | Debounced deterministic plan; periodic scan converges; no duplicate spawn | L1/L2 P0 |
| F07 | Runtime provisioning interrupted or lock contention | No partially ready env; one build; previous env retained | L1/L3 P0 |
| F08 | Offline reboot after provisioning | No package resolution/download; state/identity intact | L3/L4 P0 |
| F09 | Upgrade package; migration success/failure | Verified replacement; known-good rollback or explicit degraded state; retained data | L1/L4 P0 |
| F10 | Cloud link using the device-code fixture (desktop client, DPoP on authorize/token/refresh) | Correct HTTP requests, scopes, grant persistence and WSS registration | L1/L2 P0 |
| F11 | Cloud command → worker → reply | Exact canonical route and correlation; correct state and outcome | L1/L2/L5 P0 |
| F12 | Local and cloud command at once | Same policy and per-route arbitration; no duplicate side effects | L1/L2 P0 |
| F13 | Cloud disconnect / reconnect / resume unsupported | Local continues; reconnect reconciles allowed routes/state; no expired command replay | L1/L2 P0 |
| F14 | 401 / refresh rotation / concurrent auth failures | Single refresh owner; valid persisted grant; no credential leak | L1/L2 P0 |
| F15 | Unlink/revoke or publication disabled | Remote dispatch denied promptly; local operation remains | L1/L2/L5 P0 |
| F16 | Cloud duplicates command; crash after side effect | One replay-safe execution where identity available; unknown outcome otherwise | L1/L2 P0 |
| F17 | State burst / bounded outbox / disk quota | Coalescing correct; important events durable or explicit error; no unbounded growth | L1/L2 P0 |
| F18 | RPC requests complete out of order | Correct pending correlation; all accepted requests terminal | L1/L2 P0 |
| F19 | Reverse request during active dispatch | No read-loop deadlock; scoped secret returned | L1/L2 P0 |
| F20 | Malformed/oversized frame, invalid UTF-8, EOF | Typed failure; only offending worker affected; bounded memory | L2 P0 |
| F21 | Worker crash/restart, stale generation reply | No stale result applied; other workers remain available | L1/L2/L4 P0 |
| F22 | Slow worker / flood / queue saturation | Backpressure; control/terminal frames protected; independent worker responsive | L1/L2 P0 |
| F23 | Stop daemon during startup/backoff/command | Cancellation wins; bounded shutdown; no orphan workers | L1/L2/L4 P0 |
| F24 | Wrong local IPC user/role or cross-instance secret request | Denied; no cloud credentials in workers; no arbitrary executable launch | L2/L4 P0 |
| F25 | Media upload delay / object expiry / quota / traversal | Correct authorization/cleanup; unrelated commands not blocked | L1/L2 P0 |
| F26 | Computer helper absent/locked/revoked | Computer unavailable; no capture or input; smart home unaffected | L1/L4/L6 P0 |
| F27 | Desktop consent, observation, stale target, input | Approved operation recorded once; stale/refused actions denied | L1/L6 P0 |
| F28 | Unknown optional API fields and version mismatch | Compatible fields ignored; unsupported required operations typed error | L0/L1 P0 |
| F29 | Corrupt DB / full disk / interrupted persistence | Explicit health error; identities/secrets preserved; no unsafe execution | L1/L2 P0 |
| F30 | Sleep/wake/clock change | Deadlines monotonic; refresh/reconnect safe; UI status correct | L1/L4 P1 |
| F31 | Route inventory changes while command in flight | Generation/route ownership verified; removed route denied | L1/L2 P0 |
| F32 | Tampered plugin/archive/lock/signature | Fail before execution; known-good preserved | L1/L3/L4 P0 |

### 5.0a Computer-use release-blocking functional scenarios (Phase A)

Use production capability codecs, dispatcher, device client, session broker, media manager and real native computer plugin with `FakeComputerBackend`; inject HTTP/WSS and clock at edges, never mock the logic being asserted. Exercise both in-process transport and actual installed executable using a separate signed mock-computer package. Native GUI tests use a dedicated signed/controlled test app, not personal apps or accounts. Golden fixtures must be derived from pinned canonical Port OS schemas and approved new capability definitions.

| ID | Scenario | Required outcome / coverage |
|---|---|---|
| C01 | Fresh enrolled single computer endpoint | Existing gateway/auth link registers endpoint; REST/MCP discover correct declared capabilities; no Hue routes required (L1/L2/L5) |
| C02 | Existing `snapshot/get-snapshot` BASE64 | Correct correlated response, MIME and sample time; actual MCP image content block decodes and matches deterministic fixture; no JSON-only image loss (L1/L2/L5) |
| C03 | Snapshot URL/default, expiry, media limits | Authorized short-lived Port OS URL; URL/BASE64 exclusivity; documented >10 MiB BASE64 error and URL fallback; validate actual device transport limits, no arbitrary localhost/vendor path (L1/L2/L5) |
| C04 | Observe → click button → observe | Fresh session/window/observation ID; element action or coordinate transform; UI counter increments once; new observation verifies real outcome (L1/L2/L5/L6) |
| C05 | All baseline input operations | click/double-click, button variants, move, drag path, horizontal/vertical scroll, keypress/modifiers, type Unicode, wait, screenshot; unsupported feature typed error (L1/L6) |
| C06 | App/window enumeration and accessibility | Stable app identity within session; approved launch/focus, semantic element action, set-value/secondary actions where supported; no unauthorized app content (L1/L6) |
| C07 | Stale observation / geometry changes | Window moves, DPI, display layout or tree changes; wrong session/target/epoch rejected before side effect; fresh observation succeeds (L1/L6) |
| C08 | Concurrent local/remote input and reverse RPC | One writer/input lease per desktop; ordering deterministic; control/stop responds even during delayed image transfer; no deadlock or dropped terminal response (L1/L2/L6) |
| C09 | Consent and operation permissions | Observe-only cannot input; app-scoped approval cannot capture unrelated windows; denial/expiry/local emergency stop releases held keys/buttons (L1/L6) |
| C10 | Lock/logout/helper death/revocation mid-action | No new capture/input; queued work cancelled; uncertain dispatched mutation reported honestly; no implicit resume after login (L1/L4/L6) |
| C11 | Network loss, duplicate command, helper/worker crash | Durable dispatch outcome or unknown; never replay click/typing; reconnect renews state not permission; media cleanup (L1/L2/L5) |
| C12 | Approved batch and partial execution (only if exposed) | Ordered actions; pause before consequential operation; result identifies completed prefix, failed/denied action and fresh observation; no replay of prefix (L1/L6) |
| C13 | Schema/MCP compatibility | Existing Echo/TV snapshot and tap fixtures still work; new interface discoverable by existing `endpoint_query`/`control` or minimal compatible adapter; unknown unsupported operations not advertised (L0/L5) |
| C14 | Installed release candidate UI flow | Actual service + helper boot/login; signed app identity, native permission prompts, link/unlink, verify test-app button/text via screenshot, close window and stop control independently (L4/L5/L6) |

C01–C14 are P0 for the advertised Phase A surface (C12 only if batch is exposed). Fake-backend tests run in PR CI without a GUI. Dedicated GUI suites and authorized staging E2E are mandatory release evidence, not replaced by mocks. Pin the screenshot schema, device reply fixtures, dimensions/coordinate transforms and supported operation list in M0. Test that a successful message delivery is not confused with verified UI state.

### 5.1 Concurrency and reliability suite

Run deterministic races with barriers and randomized seeded stress with reproducible seed on failure. Test multiple concurrent local/remote requests across routes and workers; simultaneous start/stop/config changes; cloud refresh versus reconnect/unlink; installer process cleanup versus daemon shutdown; environment provisioning races; notification storms and slow consumers. Include small pipe/socket buffers, fragmented lines, partial writes, delayed reads, blocked handlers, response queue saturation and cancellation. Test one slow plugin does not starve another or a health request. Assert no duplicate route ownership, no leaked pending entries or child processes, no locks held across remote await that cause deadlock, bounded queue/disk/memory and no stale commits. Every accepted call reaches terminal result or explicit unknown/timeout; no swallowed errors. Record latency histograms and memory peak under proposed 100-route/8-worker/32-inflight workload and a 2x stress configuration; calibrate target budgets after initial measurements. Run repeat suites and soak on nightly; do not rely on flaky automatic retry to turn a failing test green.

### 5.2 Security and failure injection

Test TLS/issuer/audience/scope failures; DPoP proof binding/replay/nonce where supported; invalid OAuth state/callback and redirect mismatch; expired grant; unlink during dispatch; key rotation interrupted; malicious archive traversal/symlink/hardlink, plugin path escape, signature/hash mismatch, unsigned install, dependency poisoning; local socket permissions and peer identity; other user's session; log redaction; unsafe remote input while locked; stale snapshot and media quota; clock jumps, disk full, broken pipe, OOM/worker resource exhaustion. Production test builds must have no hardcoded test credentials or signature bypass. Use only separate test trust roots installed explicitly in isolated test environments. A staging/production package must reject fixture signing roots unless administrator opts in to a documented isolated development installation; never ship the test private key or use a test trust root in a public release.

### 5.3 Run-mode scenarios (service, CLI daemon, embedded app-server, local MCP, one-shot)

All run modes share one runtime (architecture §11a). These scenarios prove each lifetime source and transport adapter, not separate logic.

- **Drivers.** Scenarios use the `subprocess` driver (the real `portos` binary) unless marked L1. L1 rows drive the same scenario in-process with the transport adapter swapped.
- **Fixtures.** `mock-light` (native and Python), `mock-computer` and the local mock gateway.

| ID | Scenario | Required outcome | Layer |
|---|---|---|---|
| M01 | `portos daemon` foreground, then Ctrl-C / SIGTERM / console close | Ready via IPC; graceful drain within budget; no orphan workers; exit code 0; lock released | L2/L4 P0 |
| M02 | `portos app-server --listen stdio://` handshake and local API | `initialize` negotiates version; `endpoints/list`, `message/dispatch`, `events/subscribe` behave as over IPC (same golden fixtures); no IPC listener opened | L1/L2 P0 |
| M03 | Embedded parent closes stdin / is killed (including SIGKILL / TerminateProcess of the parent) | Runtime exits, workers terminated via Job Object / process group, no lingering lock, next start succeeds | L2 P0 |
| M04 | One-shot command with a running daemon | Uses IPC, does not take the lock, no second gateway socket; output and exit code documented | L2 P0 |
| M05 | One-shot command with no daemon | Ephemeral runtime starts only the needed instance, performs the command, exits; hint printed; `--no-ephemeral` fails with documented exit code | L2 P0 |
| M06 | Daemon and ephemeral run race for the same home | Exactly one owner; the other connects or fails cleanly; no corrupted state | L2 P0 |
| M07 | `portos mcp` with an MCP client fixture | Lists tools; `endpoint_query` and `control` on `mock-light` work offline; image result returns an MCP image block for `mock-computer` only when opted in | L1/L2 P0 |
| M08 | `portos mcp` without computer-use opt-in | Computer endpoints and tools not exposed; attempt returns typed denial | L1/L2 P0 |
| M09 | Per-user home, no admin rights | Archive binary runs, creates home in OS app-data, local control works, nothing written to system locations | L4 P0 |
| M10 | `portos service install/uninstall` from the archive binary | Registers the same service definition as the installer; boot start; uninstall leaves no registration or process | L4 P0 |
| M11 | Foreground daemon in a logged-in session hosts computer use in-process | Same consent, stale-observation and stop behaviour as C04/C07/C09 without the helper broker | L1/L6 P0 (if advertised) |
| M12 | Mode switch: CLI-started home later served by installed service (and back) | Config, identity, credentials, instances and cloud link preserved; no duplicate gateway connection | L4 P1 |
| M13 | `portos cloud link` device-code flow from CLI (headless and with browser) | Prints code and URI; opens browser when a desktop exists; persists grant; daemon picks up link without restart | L1/L2/L5 P0 |

### 5.4 Documentation validation

Docs are tested on every PR that touches docs, CLI, config schemas or user-facing errors, and in full on release candidates. Ownership and rules are in the [docs plan](docs-plan.md).

| ID | Check | Required outcome | Trigger |
|---|---|---|---|
| DOC01 | Generated references (CLI, config, local API, plugin protocol, manifest, errors) | `make docs` produces no diff | Every PR |
| DOC02 | Link check (`lychee`) over repo docs and the website pages this repo owns | No broken internal links; external links checked nightly with an allowlist | PR / nightly |
| DOC03 | Executable guide snippets: every shell block tagged `test` runs against a temporary home, fixture plugins and the local mock gateway | All pass on Windows, macOS and Linux runners; output assertions where the block declares them | Every PR (fast set), RC (all) |
| DOC04 | Config and manifest examples in docs | Validate against shipped JSON Schemas | Every PR |
| DOC05 | CLI help text and docs agree | Every subcommand and flag in `--help` appears in `reference/cli.md` and vice versa | Every PR |
| DOC06 | Typed user-facing errors | Each has a stable troubleshooting anchor that exists (implemented: `docs/reference/errors.md`, checked by `crates/portos/tests/docs.rs`) | Every PR |
| DOC07 | Screenshots | Regenerated from the RC GUI test run; release blocked if any guide references a missing or stale image | RC |
| DOC08 | Release docs completeness | Release notes, upgrade notes, versioned docs snapshot and the docs inventory for the train ([docs plan](docs-plan.md) §3) are present | RC gate |

## 6. Integration tests

| Integration | Offline functional suite | Real verification |
|---|---|---|
| Hue (Phase B) | Injectable vendor client or local Hue API mock, pairing success/timeout, mDNS discovery adapter, route identity, power/brightness/color reports, bridge unreachable, duplicate updates | Dedicated test bridge + bulb, actual pairing/button consent, firmware compatibility; no customer devices |
| Python SDK | Wheel build/import, real subprocess, async handlers, reverse secret, structured errors, cancellation, shared env and isolated instance data | Clean supported CPython builds on each release platform |
| Port OS device client | Scripted HTTP/WSS + canonical fixtures, route mapping, registration, revoke, refresh, errors, media references | Authorized staging tenant; existing endpoint simulators and a linked mock Desktop endpoint; control via REST/MCP, verify observed state and cleanup |
| Local API/CLI/UI | Same IPC methods, fake role and real peer ACL tests, config schema-generated forms, CLI output/exit codes | Actual installed app, daemon communication, close window, tray state, login startup |
| Computer use (Phase A, first shipping plugin) | Production native worker and helper broker with fake backend; C01–C14, deterministic app state/screenshot, transport faults, full baseline action coverage and scoped permissions | Dedicated logged-in GUI test app with known buttons/text and screenshot; verify native permission grant/revocation, actual UI mutation, lock/logout/stop; existing REST/MCP path to single linked computer endpoint |
| Sonos/MQTT (later) | Mock discovery/API or local broker, subscribe, reconnect and state | Dedicated devices / local broker fixtures; same capability contract suite |
| Shared Echo/client | Golden HTTP/WSS/RPC schema fixtures + consumer tests | Echo regression suite; verify extraction does not alter existing behavior |

Run schema conformance for every plugin: manifest validates, init negotiates versions, route identities deterministic, declared capability subset accurately supported, invalid message fails, state/report schema validates, stop cleans resources. Vendor mocks are not a substitute for actual library/bridge compatibility; hardware failures block release of that integration, not unrelated core builds. A staging test must fail if it uses an unexpected base URL/account; all resources tagged with run ID, cleanup on finally and scheduled janitor.

## 7. CI pipeline and platform matrix

Suggested GitHub Actions workflows (exact runner labels depend on available runner infrastructure). Use immutable pinned action references, minimal permissions, locked dependencies and isolated caches. No secrets in untrusted PR jobs. Separate build from signing/deploy. Use test sharding for functional suites and per-OS native process tests. Build installer artifacts with checksums; upload logs/test results on failure. A cross-compile job is not an installation test.

| Job | Linux amd64 | Linux arm64 | Windows x64 | macOS arm64 | Additional targets |
|---|---|---|---|---|---|
| Rust formatting/lint/schema | Required on main host | — | — | — | — |
| Unit + isolated functional | Required | Required on release/native runner | Required | Required | x64 Mac/Windows ARM64 when supported |
| Real stdio subprocess + local HTTP/WSS | Required | Required release | Required | Required | Same |
| Python SDK locked env / wheel | Required | Required native release | Required | Required | Same |
| Build actual installer | DEB | DEB | MSI | PKG | Conditional supported platform |
| Install/service/upgrade tests | systemd VM | Native ARM VM/device | Privileged Windows VM | Dedicated macOS VM/host | Must pass before declaring support |
| Native computer-use tests | Supported compositor runner | If GUI supported | Interactive Windows session | Interactive macOS session | Not headless hosted runners |

Linux container tests are useful for daemon/package smoke, but not enough to prove systemd boot/reboot. Use clean VMs or dedicated runners with PID 1 systemd. On Windows, service tests need administrative SCM access and real reboot/logon orchestration; use isolated VM with scheduled continuation/test agent. macOS notarization, launchd approval and TCC behavior require supported signed artifacts and a suitable dedicated host/VM; do not silently mark unavailable GUI tests as pass. ARM64 must be tested on native hardware or verified native VM for CPython ABI/wheels; emulation is supplemental. Track per-target test evidence. Explicitly mark optional architectures unsupported until their full matrix passes.

### Workflows and gating

- `ci.yml` (PR, merge queue): format, lint, lock/schema drift, unit/property, functional mock suite, real protocol/process tests across OS, run-mode scenarios (§5.3), docs checks DOC01–DOC06 (§5.4), Python tests, short fuzz, dependency/license checks. PRs cannot access signing or staging secrets. Path filtering may optimize expensive jobs, but core/runtime/protocol/package changes trigger all relevant dependent suites.
- `package.yml` (PR relevant paths, main, RC): produce candidate binaries/installers and fixture package archive, validate package metadata, dependency lock, version and platform, checksums and SBOM; unsigned packages may be tested only in isolated dev/test mode. Signed RC build uses protected pipeline.
- `install-test.yml` (main, release candidate and packaging changes): consume exact build artifacts (not rebuild); use clean machines, real service managers, mock plugins, mock cloud and offline install/restart/upgrade/uninstall. Test system and per-user variants if advertised.
- `nightly.yml`: native ARM, randomized concurrency/soak, longer fuzz, staging API and simulator E2E, native desktop tests (Phase A required for RC), physical Hue (Phase B) where dedicated infrastructure exists. Capture flakes with seed and fix; notify owners on failures.
- `release.yml`: protected version tag/approval, build reproducibly as practical, generate signed artifacts + provenance, test the exact signed candidate, stage update/deploy, smoke, approve and promote. No fresh build during promotion.

Release jobs must produce machine-readable evidence manifest: commit SHA, artifact SHA-256, platform/OS build, installer signature identity, test suite version, required scenario pass/fail/skip, SBOM/provenance ref, staging result and approval. A skipped required test is a failed gate. Record phase-specific feature applicability explicitly: Phase A cannot skip a shipped native computer-use test, and Phase B cannot skip Hue or Python tests. Do not treat unshipped features as passing tests. Retain logs without secrets and store evidence with release metadata.

## 8. Installation, upgrade and deployment test plan

Use a signed fixture catalog/repository with mock native and Python plugins and a local fake Port OS HTTP/WSS gateway. Tests exercise the real daemon binary installed by the actual MSI/PKG/DEB, not `cargo run`. Installer accepts documented noninteractive setup and config override where supported; avoid adding fixture-specific behavior to production binaries. Test catalog and mock credentials must be restricted to the isolated VM; a signed RC must still exercise production verification. Fixture package should be signed with an approved isolated test trust chain explicitly configured by administrator or with a dedicated release-authorized fixture key that cannot publish public packages; never allow arbitrary unsigned packages for installation coverage. The runner populates a prebuilt wheelhouse and runtime artifacts from a verified local fixture registry; no public network needed after acquisition. Test both cold provisioning from fixture registry and preprovisioned offline restart.

| ID | Installer scenario | Verification |
|---|---|---|
| I01 | Fresh install on clean OS, no Python/dev tooling | Files/ACLs correct, service registered, automatic startup, daemon ready via authenticated IPC |
| I02 | Install mock native computer plugin; when Python runtime ships, two Python instances | Native fixture works without Python; if shipped, real runtime provisioned once, two separate data dirs, local commands and state verified |
| I03 | Mock cloud link from installed daemon | Actual HTTP/WSS adapter connects to local fixture gateway; route/report/correlation verified |
| I04 | Close app / quit helper / logout | Service and headless plugins stay alive; desktop availability accurately changes |
| I05 | Kill worker / kill daemon | Worker restart independent; SCM/launchd/systemd recovery; no orphan descendants |
| I06 | Stop/start and reboot | Service automatically starts; identity/config/env/state intact, no redownload |
| I07 | Network disabled after provisioning | Local UI/CLI works, cloud degraded; reconnect when restored |
| I08 | Upgrade from previous supported signed version | Data/config/credentials/identity preserved, schema migration verified; no duplicate service/startup registration |
| I09 | Failed upgrade/tampered artifact | Known-good installation safe, explicit failure, authorized rollback path tested |
| I10 | Repair/reinstall same version and idempotent install | One service and helper registration; no data loss or duplicated routes |
| I11 | Uninstall with data retained; reinstall | Service removed, no leftover processes, retained data documented; reenrollment behavior clear |
| I12 | Explicit purge/unlink | Credentials revoked where reachable; local grant removed, requested data deleted; no unexpected secret retention |
| I13 | Admin vs standard user / second user | Service files protected, IPC permissions correct, helper cannot control wrong desktop |
| I14 | Signature/notarization/OS security | Correct certificate, notarization/package trust, no unsupported bypass; install clean machine |
| I15 | Low disk / interrupted installer / provisioning failure | Clear actionable failure; service/install state consistent; cleanup or repair possible |
| I16 | Standalone CLI archive install (per-user, no admin) on each archive target | Signature/hash verified; `portos --version`, `portos init`, local fixture control; no system changes (see M09) |
| I17 | Package-manager install and upgrade (winget, Homebrew, APT) for each enabled channel | Installs the exact promoted artifact digest; upgrade from previous version preserves home; uninstall clean |
| I18 | Headless Linux arm64 (Raspberry Pi class) | Archive or `.deb` install, systemd service, offline reboot, local control of fixtures; Phase B: Python runtime provisioned on native ARM, real Hue smoke on dedicated hardware |
| I19 | `portos update` on archive installs; app-prompted update on GUI installs | Signature verified before swap; atomic replacement; service restarted; failed update leaves the previous version runnable; no permission changes |
| I20 | GUI installer + CLI coexistence | `portos` on PATH matches the installed service version; CLI commands talk to the installed daemon over IPC without elevation for operator-role users |

Windows checks: `Get-Service PortOS`, automatic start/recovery settings, service identity, named pipe ACL, MSI exit/log, real reboot, per-user helper. macOS checks: `pkgutil`, launchd status in system or user domain, stable signed identity, login helper and documented approval; `codesign --verify` and notarization assessment. Linux checks: `dpkg` package status, `systemctl is-enabled/is-active`, service account/paths, journal, APT signature and upgrade, real reboot. Exact package/service names and supported OS minimums must be defined in packaging spec. Install/remove tests may require controlled runner privileges; never execute destructive cleanup on a developer workstation outside explicit fixture directories.

### End-to-end installed smoke scenario (required for every supported release target)

```text
fresh VM -> install candidate -> assert daemon healthy
  -> configure signed native mock-computer via TOML -> query/observe fixture state
  -> add mock-light route fixture to test unrelated command responsiveness
  -> if Python manager ships: add two Python fixtures -> env shared, state separate
  -> link to local mock gateway -> remote command + correlated report
  -> drop gateway -> local command still works -> reconnect/reconcile
  -> edit config -> assert replacement only for changed instance
  -> kill worker -> recovery -> kill daemon -> OS recovery
  -> disable network -> reboot -> offline local control, data retained
  -> upgrade prior/current candidate as applicable -> same identities/state
  -> uninstall -> assert no running descendants/service; retained data policy
```

The initial installed-service fixture is `mock-computer` (native), with `mock-light` and Python fixtures for generic multi-instance/runtime coverage. Python provisioning and offline restart are mandatory when the managed Python feature ships and in Phase B. Headless install smoke does not require a GUI; the following separate interactive installed-release test is mandatory for each advertised Phase A desktop platform.

```text
fresh signed install -> OS service ready -> login helper connected
  -> authorize approved fixture app and capture/input explicitly
  -> link existing Port OS device gateway (mock, then dedicated staging)
  -> discover single computer endpoint via REST/MCP
  -> snapshot BASE64 visible in MCP image block; URL path verified separately
  -> observe fixture app -> click known button -> type -> press key -> observe result
  -> stale target and unapproved application rejected
  -> concurrent screenshot + control + local stop; ensure no input after stop
  -> lock/log out -> unavailable; login -> require fresh session consent
  -> unlink -> no remote input; local control remains available when consented
  -> reboot / upgrade / uninstall -> correct service/helper and permissions state
```

Phase B adds a Release 1 → Release 2 upgrade with two mock Python Hue-like instances, a real Hue bridge in dedicated hardware tests, offline restart and multiple cloud routes. Assert the existing computer endpoint and its permissions survive the upgrade without escalation.

### 8a. Docs-driven installation E2E (required for every advertised install path)

The published install guides are the test script. For each advertised path (Windows MSI, macOS PKG, CLI archive per target, each enabled package manager, Linux `.deb`/APT, Raspberry Pi), the runner works as follows:

1. **Extract the steps.** Take the tagged command steps from the versioned guide in the RC docs snapshot ([docs plan](docs-plan.md) §4 rule 3). UI steps become the GUI automation script.
2. **Run them literally** on a clean VM or host for that target, with no extra setup beyond what the guide states. Allowed exceptions are test-only trust roots and the mock or staging gateway, declared in a per-target overlay file.
3. **Continue past install with the guide's own steps:**
   - Release 1: connect via device code (mock, then staging), the computer-use first run, the AI-assistant guide's first request, uninstall.
   - Release 2: Hue pairing with the fixture bridge (real bridge on hardware runners), `portos devices control … turn-off`, `portos mcp` with an MCP client fixture.
4. **Assert the outcomes the guide promises.** Screenshots are compared against the guide's images (DOC07). Error messages must link to existing troubleshooting anchors (DOC06).
5. **Fail on mismatch.** Any divergence between the guide and real behaviour fails the target's Install gate. That includes missing steps, renamed buttons, extra prompts and different output.

This suite runs on every RC against the exact signed artifacts. It runs again after promotion against the public URLs (R07).

## 9. Release engineering and rollout

### Artifacts and versioning

Use semantic product versions (`v0.x.y`) with independent plugin package and local RPC protocol versions. Pin canonical Port OS schema version/digest and supported compatibility window; retain previous supported plugin protocol where required or reject explicitly. Build Rust binaries with pinned toolchain and lockfile, SDK wheels and plugin artifacts from locked dependencies, platform-specific managed runtime manifests. Produce Windows x64 MSI and macOS arm64 PKG for validated Phase A targets (universal/x64 only if tested), gated Linux amd64/arm64 DEB, optional portable archive (clearly separate service setup), bundled native computer plugin, signed plugin catalog and Python SDK distributions as applicable to shipped features. Generate SHA-256 manifest, signed metadata, SBOM (SPDX or CycloneDX), build provenance, release notes and migration/rollback notes. Avoid collecting signing keys in untrusted CI; use protected signing environment, hardware/managed signing where practical, least privilege and OIDC-based ephemeral publishing credentials.

Use Windows Authenticode signatures, macOS Developer ID signing and notarization, Debian repository signature and package metadata, signed plugin/runtime metadata (TUF or equivalent rollback/freeze protection). Verify trust roots, signatures, hashes, expiration and authorized rollback rules before installation. Package-owned core files are updated via native package/installer channel. Downloadable plugins and managed runtimes update independently; do not grant extra permissions automatically during upgrade. Prefer staged release channels `dev`/`beta`/`stable` with explicit enrollment. No automatic production change just because a test passes.

### Release sequence (proposed)

1. Merge reviewed release PR containing version, changelog, schema/compatibility metadata; tag exact commit. CI clean; no critical dependency/security findings without approved documented exception.
2. Build once for each supported target in protected workflow, sign/notarize, create checksums/SBOM/provenance. Publish immutable candidate to restricted staging channel/artifact store. Verify signatures and hashes before testing.
3. Run required unit/functional, process, install and upgrade tests on the exact candidate artifacts. Test previous stable → candidate, supported plugin versions, rollback/migration compatibility and offline start. Run staging cloud contract and dedicated GUI checks (Phase A), plus dedicated Hue hardware and multi-route checks in Phase B. A required skip or unsupported ABI blocks that target.
4. Deploy any necessary compatible Port OS server/capability changes before desktop rollout (M0 decides whether needed). Validate existing Echo, Android TV, CLI and MCP clients against staging. Use backward-compatible schema/route changes; avoid lockstep upgrade. Test staging simulator and mock Desktop; monitor error rates, connection churn, auth refresh, local startup and media handling.
5. Promote exact tested digests to beta/canary, then stable after human release approval and defined telemetry/error budget observation. Website download links point to signed stable artifacts; publish hashes and release notes. Update plugin registry with signed metadata, no test packages. Do not rebuild after approval.
6. Post-release smoke: verify published URLs, signatures and hashes; install from public distribution into clean test VM, connect to authorized staging/test tenant, local control and cloud unlink. Record evidence manifest. Maintain support and incident rollback runbook.

### Release validation scenarios

Channels, trains and the checklist are defined in the [release plan](release-plan.md). These scenarios make each step verifiable.

| ID | Scenario | Required outcome | When |
|---|---|---|---|
| R01 | Artifact integrity | Every artifact in the release matrix ([release plan](release-plan.md) §6) is signed with the expected identity and matches `SHA256SUMS`, SBOM and provenance. macOS artifacts are notarized. | RC, post-promotion |
| R02 | Exact-digest promotion | Beta and stable channels, website download links and package-manager manifests resolve to the RC digests; nothing was rebuilt | Promotion |
| R03 | Backend prerequisites | Production has the desktop OAuth client, device-route and WS-upstream features and capability schema digests the RC pins; staging E2E (L5) green on the same digests | Before beta and before stable |
| R04 | Backward compatibility | Echo, Android TV, CLI and MCP regression suites green against staging with the backend changes deployed | Before beta |
| R05 | Upgrade matrix | Previous stable → RC on each target (installer, archive, package manager): identity, config, credentials, consent and cloud link preserved; no permission widened | RC |
| R06 | Rollback drill | RC → previous stable via the documented rollback; local control works; remote control not silently re-enabled; no duplicate side effects | RC |
| R07 | Post-release public smoke | Docs-driven install (§8a) from the public website and package managers on clean VMs; link to staging/test tenant; local control; unlink | Within 24 h of stable |
| R08 | Evidence manifest | Contains every required gate result for every advertised target; a skipped required test fails the release | RC, archived at stable |
| R09 | Update channel behaviour | Beta and stable update checks offer the right version; downgrade outside the signed rollback path is refused; expired metadata is rejected | RC |

### Rollback and deploy tests

Keep previous authorized installer/catalog versions; test failed update and rollback in CI using migrations compatible with prior version, or explicitly document forward-only migrations and recovery/export procedure. Prevent arbitrary downgrades or replay of expired signed metadata; allow controlled signed rollback. Rollback cloud provider changes without breaking clients using old contracts; test old/new client matrix in staging. A rollback drill must demonstrate that local device configuration and stable identity survive, remote control is not silently re-enabled, and no duplicate side effect occurs. Define who may approve a rollback, key revocation/rotation procedure, emergency disable of a bad plugin release and how users receive remediation. Pause promotion if crash, setup failure, gateway errors, unauthorized action or installer security failures exceed approved thresholds; choose numeric gates after collecting baseline metrics. For security issues stop distribution immediately and publish remediation; do not automatically downgrade insecure versions.

## 10. Release gates and execution backlog

| Gate | Required evidence |
|---|---|
| Contract | Canonical spec digest; validated fixture pack; route/gateway/auth capability approvals from API owners |
| Core | F01–F09, F12, F16–F24, F28–F32 applicable P0 passing; leak/queue limits verified. Python-specific F07–F09 required when feature ships; generic package/config persistence and upgrade always required |
| Cloud | F10–F17 and F28 passing; isolated mocks + actual authorized staging contract; Echo regressions |
| Python/plugin | Native plugin conformance is mandatory Phase A; Python fixture path tested early; full verified wheelhouse, environment sharing, offline restart and migration mandatory when managed Python is shipped and for Phase B |
| Install | I01–I15 applicable passing on each supported target; clean VM evidence, reboot/upgrade/uninstall |
| Desktop (Release 1 and later) | F25–F27 and C01–C14 applicable P0; native GUI permissions, snapshot image delivery through existing gateway/MCP, action verification, stop/lock/logout; no unsupported feature advertised |
| Hue (Release 2 only) | Vendor mocks + real bridge pairing/control/state, two instance environments, multi-route cloud admission and Release 1 computer-use regression |
| Run modes | M01–M10 and M13 on every advertised target; M11 if foreground computer use is advertised; M12 before Release 2 |
| Docs | DOC01–DOC08 passing; docs inventory for the train complete ([docs plan](docs-plan.md) §3) |
| Install E2E | §8a docs-driven installation passing for every advertised install path and target; I16–I20 as applicable to shipped channels |
| Release | R01–R09; exact signed candidate SHA-256, SBOM/provenance, signature checks, upgrade/rollback drill, staged smoke and human approval |

Implementation backlog in dependency order (aligned with architecture M0–M8):

**Phase A / Release 1**

- T0 / M0: pin Port OS snapshot/touch-input/launcher and provider/gateway fixtures; audit Codex public baseline + installed native tool inventory; approve new canonical capability definitions and MCP image handling; inventory existing Echo/CLI/Rust mocks and reuse; spike native session/permission backends.
- T1 / M1: `portos-testkit` with strict HTTP matcher, scripted WS, fake worker, deterministic clock, temp home/DB and assertions. Real production JSONL peer, reverse calls, out-of-order results, cancellation, backpressure, process lifecycle, config plan/apply. Native and Python mock fixture path; generic runtime tests as shipped.
- T2 / M2: fake computer backend, controlled GUI fixture app, capability schema conformance and C02–C12. Run real native worker against injected fake backend and actual installed native mock package. Separate native permission/action runner for each claimed OS.
- T3 / M3: production device client with injected HTTP/WSS; mock OAuth, registration, snapshot/reply, reconnect, revoke; actual staging REST/MCP observe-act-observe, C01/C13. Single host endpoint suffices; no dependency on multi-Hue-route admission.
- T4 / M4: packaging/installed service CI with fixture catalog, clean VMs, GUI helper login and native consent, full C14, reboot, upgrade, fail/repair/uninstall; signed artifact verification. Begin packaging spikes in M0.
- T5 / M5: protected release pipeline, SBOM/provenance, compatible server capability deployment, beta/stable promotion, regression and rollback drill. Release 1 requires no Hue hardware.
- Cross-cutting from T1 onward:
  - Run-mode scenarios M01–M08 and M13 land with the runtime and the CLI (T1/T3). M09–M11 land with packaging (T4).
  - Docs checks DOC01–DOC06 run in CI from the first CLI/config commit. `TESTING.md` lands in T1.
  - Docs-driven install (§8a), DOC07–DOC08 and release scenarios R01–R09 are part of T4/T5.

**Phase B / Release 2**

- T6 / M6: complete production CPython and SDK provisioning if not already shipped, immutable env reuse, migrations and offline restart; multi-route cloud mapping and two instance fixtures through existing gateway.
- T7 / M7: Hue vendor mocks and dedicated hardware smoke, pairing/route identity/power/brightness/color and state; local/cloud control.
- T8 / M8: release signed Hue integration and Desktop update; exact candidate installed and upgraded from Release 1 with computer identity, grants and behavior preserved; all Phase A regression gates plus Phase B Python/Hue/multi-route gates.

**Definition of done:** new behavior has a deterministic functional test at the lowest meaningful edge, an actual transport/process test for its serialization or lifecycle contract, and appropriate installation/staging/hardware coverage if the feature is shipped. Test-only mocks are clearly separated from production behavior. A release is a verified artifact and evidence bundle, not just a version tag.

## References and limits

[1] Public Port OS HTTP API (endpoints, messages, routes, auth, simulators): https://portoperatingsystem.com/api/  
[2] Port OS REST simulator tutorial: https://portoperatingsystem.com/docs/guides/how-to-use-the-port-os-restful-api/  
[3] Go HTTP transport contract: https://pkg.go.dev/net/http#RoundTripper  
[4] Tokio test time controls: https://docs.rs/tokio/latest/tokio/time/fn.pause.html  
[5] Cargo nextest: https://nexte.st/  
[6] Port OS organization and intended reuse sources: https://github.com/portpowered ; https://github.com/portpowered/portos-cli ; https://github.com/portpowered/portos-echo . Current individual source files were inaccessible during this turn; verify exact existing testing conventions and any `portos-rust` repository during T0.  
[7] GitHub Actions security hardening: https://docs.github.com/en/actions/security-for-github-actions/security-guides/security-hardening-for-github-actions  
[8] Secure updates: https://theupdateframework.io/  
[9] Port OS capability reference: https://portoperatingsystem.com/docs/reference/capabilities/  
[10] OpenAI public computer actions and driver contract: https://developers.openai.com/api/docs/guides/tools-computer-use-sdk-drivers

All code examples, fixture paths, workflow names, test IDs, runner requirements and release gates are design proposals. No tests or deployments have been executed, no repository has been edited, and no production claims are made. The exact cloud frame shapes, provider contract, supported platforms, signing infrastructure and staging permissions require engineering verification.
