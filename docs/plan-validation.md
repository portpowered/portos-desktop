# Plan validation: PortOS Desktop vs. the Port OS monolith

**Date:** 2 December 2026 · **Reviewed:** `README.md`, `architecture-plan.md`, `computer-use-contract.md`, `test-plan.md` (commit `6eb515c`)
**Compared against:** `portpowered/portos-monolith` at current main (local checkout `portos-backend`, 2 Dec 2026) and `portos-echo`.

> The local `portos-monolith` folder is a stale clone of the same repository (last commit 13 March 2026, ~12k commits behind). Every finding below is from the current code in `portos-backend`. Paths are relative to that repo unless prefixed `echo:`.

## 1. Verdict

The plans are directionally right: reuse the existing gateway, capabilities and MCP, and add no new cloud service. Their hedged "verify in M0" assumptions are mostly confirmed. Three things are wrong or missing, and they change the critical path:

1. **Enrollment grant.** Only device-code tokens can connect to the device gateway. The planned browser Authorization Code + PKCE loopback flow cannot pair a device or open the gateway socket.
2. **Route registration.** A device cannot register its own endpoints or routes today. Routes come from a server-side Go plugin per device type. Phase A therefore cannot ship on "existing single-host registration", because there is none for a computer. Backend work is on the Release 1 critical path. Per the owner's direction, it should be a **generic device-declared-routes path**, not a desktop-specific plugin (section 4).
3. **Capabilities.** No capability interface exists for pointer, keyboard, window or accessibility input. `computer-use` (or equivalent) must be authored in `api/ci` before M2. The plan already says this; it is confirmed.

## 2. OAuth: a new pre-registered system-zero desktop client

### How built-in clients work today

Built-in clients are created in code at startup, not by seed data. `SetupData` calls these under the system-zero principal (`backend/internal/server/startup/initializer.go:137-148`):

- `createPortosWebClient`
- `createCLIOAuthClient`
- `createAndroidTVOAuthClient`

They live in `backend/internal/server/startup/clients.go`, so each one gets `OwnerID = port1/systems/zero`.

| Client | client_id | Grants | Notes |
|---|---|---|---|
| Web | `port1/systems/zero/oauth-clients/portos-web-client` | auth code, refresh | Confidential, PKCE |
| CLI | `port1/systems/zero/oauth-clients/command-line-interface` | auth code, refresh, device_code | Public, PKCE, redirects `http://localhost` (any port) and `:11778/callback` |
| Android TV | `port1/systems/zero/oauth-clients/android-tv` | refresh, device_code | Public, no redirects. **Closest model for Desktop** |

`ensureBuiltInClient` (`clients.go:117-176`) reconciles on every start, but only additively. It never removes grants, scopes or redirects. It does not reconcile `RequiresPKCE` or the client name, so **get the desktop client right in its first release**.

Echo does **not** use a built-in client. It uses Dynamic Client Registration (DCR), which yields a `dcr_<uuid>` client under system zero (`echo: crates/echo-mcp-auth/src/wire.rs`, `docs/program/decisions.md:79`).

### Files to touch to add `port1/systems/zero/oauth-clients/desktop`

1. `backend/internal/platform/configuration/configs/vocabulary.yaml` — add a `DesktopClientID`. Alternatively build the ID inline with `identifiers.CreateSystemZeroId(..., "desktop")` as the CLI does.
2. `backend/internal/server/startup/clients.go` — add `createDesktopOAuthClient` that calls `ensureBuiltInClient`.
3. `initializer.go:137-148` — call it from `SetupData`.
4. `initializer_test.go` — add a test mirroring `TestAndroidTVOAuthClientIsAPublicDeviceFlowApp`.
5. A functional `.feature` modelled on `backend/test/functional/features/integrations/android_tv_device_pairing.feature`.

Also check the code that special-cases `config.CommandLineClientID`:

- `platform/authn/website_access.go:43`
- `tokens/internal/service/service.go:173`
- `tokens/internal/vended_tokens/service/device.go`

### What the plan assumes vs. what exists

| Plan assumption (architecture §8) | Reality | Action |
|---|---|---|
| Enroll with external-browser Auth Code + PKCE and a temporary loopback listener; device code only for headless | The gateway requires a token with a non-empty `device_auth_id` **and** an auth-link claim equal to the path (`infrastructure/device-gateway/src/jwt.ts:96-103`). Only device-code grants get `device_auth_id`. The auth-link claim is written only when a device-code session pairs a plugin whose manifest has `auth.devicePairing: true` (`plugins/internal/auth/plugin_auth/core/installation.go:67-91`). Auth-code tokens can never reach the gateway. | **Use device code for all enrollment.** For desktop UX, open `verification_uri` (and `verification_uri_complete` if returned — not verified) in the browser automatically. This also removes the loopback listener. Keep auth code + PKCE only if a separate browser-session feature needs it. |
| Native loopback redirect support "once verified" | Supported: a port-less `http://localhost` or `http://127.0.0.1` matches any port (`oauth_authorization/service/grant_validation.go:22-49`). The host is compared literally. Custom URI schemes are not supported (`oauth_clients/service/redirect_policy.go`). | Not needed if device code is used. |
| DPoP-bound grant semantics, verify which calls need proofs | DPoP is required at `/auth/device-authorization` and on the device_code token request. Refresh tokens get `cnf.jkt`, and refresh needs a proof from that key. **Access tokens are plain Bearer** for REST, MCP and the gateway. **One DPoP key per device authorization**: a reused key gets `invalid_dpop`. No DPoP nonces. Algorithms: ES256/384/512, RS*, EdDSA. | Plan is consistent. Specify that a new key is generated on every relink. No nonce handling needed today. |
| Audiences and scopes "as issued" | First-party tokens without a `resource` are session credentials. They have no scope enforcement and act with the user's full permissions (`transports/http/middleware/rest_grants/middleware.go:71-111`). Resource-bound tokens are delegated and scope-checked. Pairing needs `endpoint:write`; `POST /messages` needs `message:send`. | **Request `resource = <API origin>`** so the desktop holds a delegated, scope-checked token. Restrict the client's scopes to what a device needs (`endpoint:read`, `endpoint:write`, `message:send`). The desktop daemon is a device, not an MCP client, so drop the `/mcp` audience (Echo needs it only because Echo is itself an agent). |
| Token storage in service-accessible OS stores | Plan only | Note: `echo-mcp-auth`'s store is Unix-only and will not compile on Windows (`restrict_directory` is `#[cfg(unix)]` but called unconditionally). Windows is the primary Phase A target. |

### Additional gaps to confirm with backend owners

- **Refresh-time revocation.** I found no refresh-time check that a revoked device authorization blocks refresh for non-resource first-party grants. Requesting resource-bound tokens sidesteps this, because those get strict one-time rotation with family revocation (`oauth_grants/service/refresh_token.go:448-459`).
- **Stale doc.** `oauth/CLAUDE.md:21` says device-link binding is "only for the Android TV client". The code no longer restricts by client.

## 3. Device gateway and message path

| Plan assumption | Reality |
|---|---|
| `wss://devices.portoperatingsystem.com/devices/{authLinkId}` | **Confirmed.** A Cloudflare Worker with one Durable Object per auth link (`infrastructure/device-gateway/`), not Go. The auth link id is a single percent-encoded path segment. |
| Bidirectional device protocol over WSS | **Today the socket carries commands one way, from cloud to device.** Upstream support is a required change; see section 4a. The device sends only the text `ping` (answered with `pong`); other frames are ignored (`device-connection.ts:109-112`). Replies and state go over `POST /messages` on the API host, with `Idempotency-Key`, an 8 MiB body limit and a 202 receipt (`integrations/catalog/internal/host/application.go:207-344`). |
| Reconnect, heartbeat and close semantics to be pinned | Close codes: 4000 cycle, 4401 unauthorized, 4403 forbidden, 4409 replaced, 4503 retry (`constants.ts`). The socket closes at the earlier of token `exp` and **1 hour**, so expect an hourly reconnect. **A new connection replaces the old one**, so daemon and helper must never both connect. Commands are delivered now or refused with 409 NOT_CONNECTED, never queued or replayed. |
| Correlation and replay keys | The command `header.id` is echoed back as `requestId`. Plugins dedupe `Idempotency-Key` for 10 min. There is no cross-reconnect replay, which matches the plan's "never replay input" stance. |
| Reply time budget | The host waits 10 s by default, or `replyWindowSeconds` up to 120 s from the manifest (Android TV uses 30 s). Observe with a large accessibility tree, and slow input actions, must fit this window. |
| Multi-route admission is a Phase B question | The gateway knows nothing about routes: frames carry `context.deviceId`, so one socket serves N routes. The limit is elsewhere: **one device authorization binds to exactly one auth link, and one auth link belongs to one plugin**. Many routes under one link is fine. Many plugins per installation needs several device authorizations. |

### Media: answers the contract's open step 4

**There is no separate upload API.** The device returns the image inline as base64 in its `POST /messages` reply. The host then rebuilds `MediaContent` and serves it as a signed URL (default 8 min, max 10 min, max 25 MiB) or as BASE64 (≤ 10 MiB) (`services/ports/messages/internal/mediaresult/finalizer.go`).

Hard constraints the plan does not yet have:

- **Size per side.** At most **4096 px** per side (`mediaresult/vocabulary.yaml:7`, enforced in `sniff.go`). A 5K display or multi-monitor capture is rejected. The desktop must downscale, and its coordinate transform must account for that (the contract's `capture-pixels` space already allows this).
- **Bytes.** The 8 MiB `POST /messages` body means roughly ≤ 6 MiB of image before base64 overhead. Echo and Android TV cap at 4 MiB JPEG.
- **Format.** The MIME type must match the bytes, and PNG or JPEG must decode.

### MCP: answers the contract's open step 3 for snapshot and observe

- **Image blocks.** `control` already turns BASE64 `MediaContent` into an MCP image block (`services/ports/messages/internal/mcp/result.go:51-98`). It finds media through the schema marker `x-media-content`. So a new `observe` response that `$ref`s `MediaContent` gets image blocks with no MCP change.
- **JSON size limit.** The structured JSON left after the image is stripped is capped at **256 KiB** (`maxControlResultBytes`). A full accessibility tree can exceed that. Cap or paginate the tree in the contract.

## 4. Route registration: the owner's direction

> Owner direction (this review): the device should declare its own routes. Desktop should not need its own plugin. Replies may travel over the WebSocket or `POST /messages`, whichever is available.

**Today**, every gateway device (Echo Show, Android TV) has a cloud-side Go plugin in `integrations/portos-plugins/home/<name>`:

- Its manifest declares the interfaces.
- Its `discover-routes` declares the routes.
- It handles pairing, command forwarding, pending-request correlation and reply parsing.

Android TV already stores device-reported declarations in plugin state and publishes them at the next discovery (`home/androidtv/README.md:133-145`). That is the seed of the generic pattern.

The backend also has a generic `/websockets` client that can declare any number of routes through `POST /routes-manage`. However, its socket hub holds only one server instance's sockets, so it is unreliable once there are several instances. It is not the right base.

### Recommended shape (needs backend owner sign-off)

1. **One generic, first-party, device-agnostic pairing path.** A single system-zero "self-describing device" plugin, or the equivalent in the integration host, with `auth.devicePairing: true`. It replaces any desktop-specific plugin.
2. **Route declaration.** The device declares its routes in a report over `POST /messages`. Each route carries a native id, display name, ontological type (`COMPUTER` already exists) and capability interfaces with versions. `discover-routes` returns the last accepted declaration.
   - The host validates interfaces against the catalog, and possibly against an allowlist per device class.
   - Check whether the existing `route-discovery` / `control-routes-provider` interfaces in `api/ci` already model this before inventing a message.
3. **Generic forwarding.** Commands are forwarded to the gateway with `context.deviceId = <route native id>`. Correlation uses the stored-pending-request pattern from Echo and Android TV, generalised. `replyWindowSeconds` is set per interface or message.
4. **Replies: both transports, one contract.** The device may send any reply or report as an upstream WebSocket frame when it is connected and the payload fits. Otherwise it uses `POST /messages`. Both carry the same envelope (`header`, `target`, `context.correlationToken` / `requestId`, `payload`) and end in the same host handler. Today that handler is `integrations/catalog/internal/host/application.go:207-344`. See section 4a.
5. **Phase B fit.** This also solves the "one device auth → one auth link → one plugin" constraint. Desktop's computer route and later Hue routes all live under the one generic link. Phase B needs no new route-admission work.

## 4a. Upstream messages over the WebSocket (owner requirement)

> Owner direction: support device → cloud messages over the WebSocket when appropriate, not only `POST /messages`.

**Today** the Durable Object discards every upstream frame except `ping` (`infrastructure/device-gateway/src/device-connection.ts:109-112`). Supporting upstream messages is a gateway and backend change.

### Proposed design

- **Forwarding.** The Durable Object's `webSocketMessage` parses the frame and checks the envelope, applying the same checks as its existing command-mode validation (`messages.ts:95-126`). It then forwards the frame to the backend over the existing trusted channel used for connection events. That channel is `POST {BACKEND_URL}/webhooks/device-gateway` with the shared `GATEWAY_CREDENTIAL`; a sibling path such as `/webhooks/device-gateway/messages` would also work.
  - The request carries the auth link id and subject from the JWT validated at connect.
  - The backend runs the **same** host handler as `POST /messages`. The only difference is that the auth link comes from the gateway's assertion instead of the token claim.
  - Ownership checks, idempotency, plugin dedupe and correlation stay in one place.
- **Acknowledgement.** WebSocket frames have no HTTP status, so add a gateway → device ack frame: `{type:"ack", id, receiptId}` or a typed error. It carries the 202 receipt or the error the backend returned. The device keeps the message pending until it sees the ack. If the ack doesn't arrive in time, the device retries the same `id` over `POST /messages`, which is safe because the `id` doubles as the `Idempotency-Key`. Each message is sent on one transport at a time; the fallback sends the same id again.
- **Credential freshness.** Each upstream frame is accepted under the token validated at upgrade time. The socket already closes at the earlier of token `exp` and 1 hour (`constants.ts:28`), so no frame outlives its token. Revocation takes effect at the next connect, or at once if revocation also closes the Durable Object's socket. Add that close: unlink is in the plan's stop/revoke requirements.
- **When "appropriate" (device-side rule):**
  - **Use the WebSocket for** small replies and acknowledgements, attribute or state changes, action outcomes, route-declaration updates, and anything latency-sensitive while connected.
  - **Use `POST /messages` for** media payloads (snapshot or observe images: base64 up to several MiB), anything over the per-message limit, and everything while disconnected or reconnecting.
  - **Size limit.** Set a conservative per-frame upload limit, for example 256 KiB, and check it against Cloudflare's WebSocket message limit. Keeping large images off the shared socket also stops them blocking commands (the plan's head-of-line concern).
- **Cost and hibernation.** Pings are auto-answered without waking the Durable Object. Upstream frames will wake it, so coalesce attribute updates on the device (the plan already proposes this).
- **Backend contract.** Advertise WebSocket upstream as an optional feature, negotiated at connect (for example a query parameter or subprotocol `portos-device.v2`). Older Echo and Android TV clients are then unaffected, and the gateway can reject upstream frames from clients that didn't opt in.

**Consequence for the plan.** The architecture currently treats route-discovery extension as a Phase B spike and assumes Phase A can use existing single-host registration. That is wrong. **Move it into M0/M3 as Phase A critical-path backend work.** The good news is that the plan's principle "do not create a cloud-side plugin per installed package" survives intact.

## 5. Capability interfaces

| Interface | Status | Use for Desktop |
|---|---|---|
| `snapshot` 1.0 | **Confirmed** as documented: `responseFormat` URL\|BASE64, `MediaContent` exactly-one (enforced in code), `FILETOOLARGE` above 10 MiB | Reuse for basic capture |
| `touch-input/tap` | x/y as 0–1 fractions of the snapshot; no drag or long-press | Cheap compatibility route; not enough on its own |
| `keypad-input/send-key` | Fixed TV-remote enum: no letters, modifiers, Enter, Tab or Esc | Not a keyboard. Don't overload it. |
| `text/text` | `{text}` only | Possibly for type-text without targeting; the contract's session/target binding argues for a new message |
| `application-launcher` | `catalogVendorId` (int) + `applicationId`, no display name | Poor fit for desktop app identities. Plan's fallback (session-scoped launch in the new interface) is right. |
| `remote-control` | Robot motion (velocity, omega) | Not relevant (the contract table implies it might be) |
| Pointer, keyboard, window, accessibility | **None exist** among the 101 interfaces | New interface(s) required |

Process for adding one:

- Author it in `api/ci/<name>/1.0/`. Required extensions: `x-namespace`, `x-name`, `x-version`, `x-type`. Read-only inbound messages need `x-state-changing: false`.
- Run `make generate`, which bundles into `api/cif`, generates Go, TS and reference data, and updates the OpenAPI files.
- The touch-input commit `2bfa80cd3` is a good template for the full file footprint.
- `docs/standards/code/api-standards.md:34,149-151` requires interfaces to model device-class-specific behaviour, with an obvious use case for every field. Contracts "MAY break" until stable.

## 6. Echo reuse claims (architecture §2)

| Claimed reusable piece | Reality |
|---|---|
| Device client, OAuth/DPoP lifecycle (`echo-mcp-auth`) | **Real library** with a mock Port OS server. It uses DCR + device code, ES256 DPoP and atomic grant storage. Coupled to `echo-contracts`: `InstallRequest` hard-codes `ECHO_PLUGIN_ID` and model "Echo Show". **Unix-only.** Needs extraction and a Windows port. |
| WSS reconnect, endpoint registration | **Private** inside the `echo-bridge` binary (`pub(crate)`), tied to Voice, Camera and tracing. Copy the logic: backoff 1 s → 60 s plus jitter, close-code handling, hourly cycle. It is not callable. |
| JSONL codec, RPC pending map, supervisor (`echo-codex`) | Codec, `RpcState` and `RpcIo` are generic and bounded. **They are not JSON-RPC 2.0**: decoding rejects any message containing `"jsonrpc"` (Codex dialect). The plan chose JSON-RPC 2.0, so patch it or drop the field. The supervisor is Codex-specific; treat it as a pattern only. |
| Config persistence (`echo-config`) | Parses only Echo's `bridge.toml`. **No generic persistence layer.** |
| Snapshot | Camera JPEG inline in `POST /messages` (≤ 4 MiB). Always BASE64, even when URL is requested. No screen capture anywhere. |
| `portos-rust` shared workspace | Not found locally. Rust types for Port OS would come from Echo's `echo-contracts` or be generated anew. |
| Licence | Apache-2.0. Echo's `NOTICE` credits OpenAI Codex for code in `echo-codex`; keep that notice if you lift it. |

## 7. Internal issues in the plans (independent of the code)

1. **Broken links.** `README.md` links `docs/*.md`, and the plans link `../README.md`, but all four files sit at the repo root.
2. **Pass-through worker.** In Phase A the `computer-use` stdio worker only relays messages: cloud → daemon → worker → daemon broker → helper → OS. Either make the helper the plugin peer, speaking the same RPC over session IPC, or have the daemon talk to the helper directly. The generic plugin-host value arrives with Hue, not here.
3. **Is a system service needed for Release 1?** Computer use works only in a logged-in session, and the README promises nothing while locked or logged out. A per-user agent (LaunchAgent / logon task) that owns the device client avoids:
   - Session 0 brokering
   - service-identity credential storage
   - the risk of two gateway sockets replacing each other (one socket per auth link)

   Revisit the system service for headless and Hue in Phase B.
4. **Phase A over-scope.** Generic package signing, a config reconciler, SQLite, the managed-Python design and the full L4–L7 gate matrix all ride on Release 1 for a single bundled plugin. Consider deferring the generic plugin host and package pipeline to Phase B, and shipping Phase A as daemon + helper + device client + one capability.
5. **Consent model is ambiguous.** "Native consent" and `start-session` per remote session collide with unattended AI use. State whether a remote session needs a local click each time, or a standing grant scoped by app and operation with an expiry.
6. **Two error vocabularies.** Architecture §5 (`UNAVAILABLE`, `DENIED`, …) and contract §4 (`PERMISSION_DENIED`, `CONSENT_REQUIRED`, …). Unify them and map onto Port OS error families. The backend already uses families such as `PAYLOADTOOLARGE` / `FILETOOLARGE`.
7. **Stale or wrong statements to fix:**
   - Contract §2 lists `remote-control` as a possible input source; it is robot motion.
   - Architecture §8 lists `/message-requests` as a candidate device surface; the device surface is `POST /messages`.
   - Snapshot URL lifetime is 8 min by default (10 max).

## 8. Suggested plan edits (in priority order)

1. **Enrollment (architecture §8).** Use device code with an auto-opened browser verification page. Add a built-in `port1/systems/zero/oauth-clients/desktop`: public, `none`, grants `device_code` + `refresh_token`, device-only scopes, resource-bound tokens.
2. **Route registration.** Replace "existing single-host registration" with the generic device-declared-routes path (section 4). Make it Phase A critical-path backend work in M0/M3, owned by the backend team.
3. **Gateway transport.**
   - **Today:** the socket carries commands only and replies go over `POST /messages`.
   - **Target (section 4a):** upstream WebSocket messages with gateway acks for small and latency-sensitive traffic. `POST /messages` remains for media and as the disconnected fallback. Both use one envelope and one idempotency id.
   - **Also specify:** the hourly reconnect cycle, one socket per link, and the 10–120 s reply window.
4. **Media limits.** ≤ 4096 px per side, roughly ≤ 6 MiB inline, 256 KiB structured MCP result, image downscale folded into the coordinate transform.
5. **Shared crates.** Extract the reusable Echo code into shared `portos-*` crates that both Echo and Desktop depend on (section 9). Don't copy it into Desktop. Replace architecture §13's `portos-rpc` and `portos-device-client` with these crates.
6. **Phase A simplification.** Decide on the per-user agent vs. system service, and on removing the pass-through worker hop.
7. **Plan hygiene.** Fix links, unify error codes, define the consent model.

## 9. Shared crates: extract from Echo, depend from both

> Owner direction: move the reusable crates into shared packages where appropriate, rather than having Desktop copy Echo code.

**Coupling is small.** The candidate code needs only the following from Echo-specific crates:

- `echo_contracts::secret::Secret`
- `echo_contracts::endpoint::{InstallRequest, InstallResult, RoutePage, ENDPOINT_SCOPES}`
- `echo_core_api::{Clock, SystemClock}`

The full candidate set is about 3,400 lines:

- `echo-mcp-auth`: about 2,200 lines
- the gateway transport, uplink and command envelope in `echo-bridge/src/bridge_endpoint`: about 830 lines
- `echo-contracts/src/endpoint`: about 390 lines

### Proposed crates

| Shared crate | Source in Echo | What changes on extraction | Consumers |
|---|---|---|---|
| `portos-types` | `echo-contracts` `Secret` and `endpoint/` (command, report, snapshot reply, `InstallRequest`, `RoutePage`, scopes); `Clock` trait from `echo-core-api` | `InstallRequest` takes the `pluginId` and `pluginAuthenticationData` as parameters instead of hard-coding `ECHO_PLUGIN_ID` and model "Echo Show". Add the device route-declaration report (section 4) and the upstream ack frame (section 4a). Later, generate from `api/ci` schemas so types stay in step with the monolith. | Echo, Desktop |
| `portos-auth` | `echo-mcp-auth` (discovery, DPoP proof, device-code grant, DCR, resource-bound refresh and rotation, revoke, grant store) | Add a first-party client mode: a fixed `client_id` such as `port1/systems/zero/oauth-clients/desktop`, with no DCR. Put the grant store behind a `CredentialStore` trait. Keep the Unix 0700 file store for Echo and add Windows (DPAPI/ACL) and macOS Keychain stores; this fixes today's Windows build break. Optional EdDSA proofs, matching the CLI. Rename the `mock` feature's fake Port OS server into a reusable test-kit. | Echo, Desktop |
| `portos-device` | `bridge_endpoint/transport.rs` (gateway connect, close-code policy, backoff and jitter, ping, hourly cycle), `transport/uplink.rs` (`POST /messages` with idempotency and retry), generic parts of `commands.rs` (envelope decode, `deviceId` routing, dedupe), pairing in `echo-mcp-auth/src/endpoint` | Separate transport from Echo's `Voice`, `Camera` and tracing: commands go to a `CommandHandler` trait keyed by route. Support N routes per link, not one. Add WebSocket upstream with ack and `POST /messages` fallback (section 4a). Echo's speaker, snapshot and assistant-session handlers stay in `echo-bridge`. | Echo, Desktop |
| `portos-jsonrpc` | `echo-codex` `codex_codec`, `codex_rpc`, `codex_io` | Make the dialect a parameter: strict JSON-RPC 2.0 (Desktop plugin protocol) or the Codex dialect with no `jsonrpc` field. Give it a generic error type. `echo-codex` keeps its protocol and supervisor and depends on this crate. Carry the OpenAI Codex `NOTICE` attribution. | Echo (via `echo-codex`), Desktop plugin host |

**Not shared:**

- `echo-config`: Echo's `bridge.toml` schema only.
- The Codex supervisor: Codex-specific; use it as a pattern.
- `echo-signin` and `echo-chatgpt-auth`: ChatGPT sign-in.
- Echo's command handlers.

### Where the crates live

**Recommended: a new shared Rust workspace repo (`portos-rs`).** Echo and Desktop depend on it by pinned git revision until a registry exists. This keeps Desktop from depending on the Echo repo, which brings a Linux-only build and Codex-specific code. It also lets the shared crates run their own Windows, macOS and Linux CI. The alternative is `crates/portos-*` inside `portos-echo`, which is simpler to start but makes Desktop depend on Echo.

### Order and guardrails

1. `portos-types`, then `portos-auth` (with the Windows store), then `portos-device`, then `portos-jsonrpc`.
2. For each step, Echo switches to the shared crate in the same change and its existing tests stay green. That includes the `mock` Port OS server tests and `gateway_test_peer`.
3. Shared crates keep Echo's workspace lints (`unsafe_code = forbid`, clippy pedantic, no `unwrap`/`expect`/`panic`) and Apache-2.0.
4. CI on all three OSes is required, because Echo is Linux-only and Desktop is Windows-first.
