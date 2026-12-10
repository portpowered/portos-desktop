# Desktop agent avatar: design

**Status:** approved direction, 10 December 2026. Milestone 1 is implemented in this change.
**Companions:** [architecture plan](../../architecture-plan.md), [computer-use contract](../../computer-use-contract.md), and portos-echo's `docs/architecture.md`, `docs/screen-packs.md` and ADR 0054 (VRM characters).

## Intent

portos-desktop should work the way portos-echo does on an Echo Show. The user says a wake word and talks to an animated character, the "droid". A Codex agent sits behind it and does the work, using whatever this computer can already do. The droid is an avatar layered on top of Codex. It is not a new assistant stack.

What the user does on day one:

- "Open Chrome", "click around in this app": this goes through computer use and the shell.
- "Run an agent on the portos repo to fix the failing test": this hands the job to the Codex CLI (`codex exec`) or Claude Code (`claude -p`).
- "What did Claude finish today?": Claude Code answers from its own sessions (`claude -p --continue` in the repo). There is no special tool for this; the droid uses the CLI.
- Other agents (Claude, scripts) reach the droid through Port OS. The droid is a device with the `assistant-session` interface, so `portos mcp`'s `control` tool can start a session with some text, and the droid acts on it and says it out loud.

## Goals, non-goals, anti-goals

| Goals (milestone 1) | Later milestones | Anti-goals |
|---|---|---|
| A bundled `agent` plugin: wake → avatar → conversation → tools | Signed website installer that includes the agent and a patched Codex build | A second assistant stack beside Codex |
| The patched Codex (as Echo pins it) as the brain, run as `codex app-server` | Building patched Codex for Windows and macOS in CI | Rewriting Echo's VRM player |
| An on-device wake-word engine, with custom wake words | Guided wake-word enrolment in the avatar window | Audio leaving the machine before the wake word |
| A VRM droid with Echo's animations; the user can load their own `.vrm` | Native macOS computer-use backend | A cloud dependency for local use |
| Configuration through the instance `[config]` file, as for every plugin | Re-enabling safeguards (approvals, allowlists) | |
| End-to-end tests with a fake Codex, fake audio and fake devices | | |
| Windows and macOS | Linux | |

Safeguards are **off** for milestone 1, at the user's direction. Codex runs with `sandbox_mode = "danger-full-access"` and `approval_policy = "never"`. Computer use accepts `allowed_apps = ["*"]`, which means any application. The existing checks stay in the code; config turns them off, and changing config turns them back on.

## Approaches considered

1. **Embed patched Codex in the worker, as Echo does** (link the codex crates). One binary with no child process. Rejected for now: Echo's embed only builds for Linux and Android, codex-rs is a very large build, and portos-desktop aims for a small core.
2. **Run a patched `codex app-server` as a child process (chosen).** This is the same JSON-RPC that Echo speaks in-process. The Codex binary is found from config, beside the worker, or on `PATH`, and setup reports whether it is the patched build. A stock Codex still works; only the camera/vision voice mode (Realtime v2, Echo's patch 0005) needs the patch.
3. **Use the user's own Codex CLI configuration.** Rejected: the droid needs its own `CODEX_HOME` (instructions, MCP servers, sandbox) and must not change the user's.

For the avatar window:

1. **A native webview window (`wry`) showing a page served by the worker (chosen).** The page is Echo's VRM player (`vrm.js`, three.js and three-vrm) plus a small desktop page. The webview also does the WebRTC voice call, with echo cancellation, Opus and lip sync from WebAudio, so the worker needs no media stack.
2. Tauri app: more than needed for one window, and it brings a second build system.
3. The system browser in app mode: no transparent window, and it behaves differently on each OS.

For the wake word:

1. **An enrolled template matcher of our own (chosen).** Pure Rust: MFCC features (with `rustfft`, already in `Cargo.lock`) and dynamic time warping (DTW) against templates learned from a few recordings of the wake word. `portos agent wake-enroll <wav...>` writes the model (`wake.json`) and sets `wake_model`, so "install your own wake word" is a file in config. No native libraries, no model download.
2. rustpotter: pure Rust with `.rpw` files from a few recordings. Considered first, then replaced by the template matcher.
3. sherpa-onnx keyword spotting: open vocabulary with no recordings, but it needs prebuilt native onnxruntime archives. Kept as a later option behind the same `Detector` trait.
4. Amazon Pryon (Echo's engine): firmware only, so it is not available here.

## Design

### Shape

A new crate, `crates/portos-agent`, contains:

- **`portos-agent-worker`**, a plugin worker. Plugin id `agent`, bundled like `rtc-receiver`, manifest in `crates/portos-agent/plugin/`. It runs in the user's session, because it needs the microphone and a window.
- **`portos-avatar`**, a small window process (`wry` + `tao`). It owns its main thread, which macOS requires, and shows one URL. The worker starts it and stops it.

```text
 microphone ──► wake (Detector) ─┐
                                 ▼
 portos mcp control ──► assistant route ──► Machine (state) ──► avatar server ──SSE──► portos-avatar (webview: vrm.js + page)
 (assistant-session/start-session)             │                    ▲   POST /v1/call (SDP offer)    │ getUserMedia, WebRTC
                                               ▼                    │                                ▼
                                      CodexBrain: codex app-server ◄┘ thread/realtime/start ──► ChatGPT Live (voice)
                                               │  turn/start (text)
                                               ▼
                       Codex tools: shell (codex exec, claude -p, open apps), MCP "portos" (portos mcp: devices, computer use)
```

### Worker modules

- **`settings`**: the instance `[config]` (schema in `plugin/config.schema.json`).
- **`machine`**: a pure state machine with no I/O. States: `setup`, `idle`, `waking`, `listening`, `thinking`, `speaking`, `error`. Events: wake, session start/end, call connected, turn started/finished, speech started/stopped, idle timeout, failure. Every transition is unit-tested. The state names are Echo's screen-pack state names, so `vrm.js` poses follow without any mapping.
- **`codex`**: `CodexBrain` spawns `codex app-server` with `CODEX_HOME=<instance data>/codex` and speaks JSON-RPC over its stdio (the `portos-jsonrpc` peer). It does:
  - `initialize`, then `account/read`; when signed out, `account/login/start` with `chatgptDeviceCode`, showing the URL and code in the avatar and in the instance attributes;
  - `thread/start` once per session;
  - text turns: `turn/start`, collecting `item/agentMessage/delta` until `turn/completed`;
  - voice: `thread/realtime/start` with the page's SDP offer, answered from the `thread/realtime/sdp` notification; transcripts feed the captions.

  Before starting Codex it writes the droid's `config.toml` (model, sandbox, approvals, `[mcp_servers.portos]` = this `portos mcp --home <home>`) and its `AGENTS.md` (persona; how to open apps; how to hand jobs to `codex exec` and `claude -p`; how to ask Claude about past work).
- **`wake`**: an `AudioSource` (microphone through `cpal`, or a WAV file) feeds 16 kHz mono frames to a `Detector`. Detectors:
  - `template`: real; matches the enrolled wake word (`wake_model`, from `portos agent wake-enroll`) at `wake_threshold`.
  - `tone`: deterministic, for tests and demos. It fires on a sustained 1 kHz tone, found with a Goertzel filter.

  A detection becomes a `wake` event. The wake loop pauses while a session is live, because the webview owns the microphone then.
- **`avatar`**: a loopback HTTP server bound to `127.0.0.1` on a random port, with a random token in the URL. Every request must carry the token. It serves:
  - the page (`index.html`, `avatar.js`, `avatar.css`) and the vendored `vrm.js`;
  - `GET /v1/model.vrm`: the configured model;
  - `GET /v1/events`: an SSE stream of `{state, caption, login}` frames;
  - `POST /v1/call`: SDP offer in, answer out;
  - `POST /v1/wake`: clicking the droid wakes it;
  - `POST /v1/ended`: the page reports that the call ended.

  With no model configured, the page shows Echo's default eyes instead of a VRM.
- **`vrm`**: checks a custom model. It must be a glTF binary (`glTF` magic, version 2), declare a `VRM` or `VRMC_vrm` extension, and be at most 48 MiB (Echo's limit).
- **`doctor`**: finds the Codex binary (config → beside the worker → `PATH`), reads its version and whether it is the patched build (the version string ends in `-portos`), and finds `claude` and the user's own `codex` for job handoff. Both `portos agent doctor` and the route's attributes report it.

### The `assistant` route

There is one route, native id `assistant`, ontological type `VOICE_ASSISTANT`, with interface `assistant-session` 1.0. It speaks Echo's messages:

- `start-session {initialText?, listen = true, reason}`: wakes the droid. With `initialText` it runs a text turn on Codex and the reply is shown and spoken (spoken when a voice call is up; otherwise it is a caption). Response `start-session-response {sessionId, state}`.
- `end-session {sessionId}`: ends it. `NOT_FOUND` for an unknown session.
- Attributes: `state`, `session-id`, `origin` (`wake`, `user`, `port-os`).

This is how Claude (or any MCP client) talks to the droid: `control(target="Droid", message="assistant-session/start-session", body={...})`.

### Configuration (instance `[config]`)

```toml
[config]
name = "Droid"
codex_path = ""                 # default: beside the worker, then PATH
model = ""                      # Codex model for agent turns; default: Codex's own
voice = "live"                  # live (GPT-Live, v3) | realtime (Realtime API v2, needs patched Codex) | off
wake_engine = "template"        # template | tone | off
wake_model = ""                 # wake.json from `portos agent wake-enroll`; required for template
wake_threshold = 0.5
microphone_device = ""          # first device whose name contains this; default: system default
avatar = "window"               # window | none (server only, for tests and other screens)
vrm = ""                        # custom .vrm; default: no model (eyes)
session_idle_seconds = 30
unattended = true               # safeguards off: full-access sandbox, no approvals
```

### Out of the box (the six steps)

1. **Website installer.** Later milestone: the MSI/PKG gains the agent plugin, `portos-avatar` and a patched `codex`.
2. **Install.** As today, plus `portos agent setup`.
3. **`portos agent setup`.** Runs the doctor; installs the bundled agent plugin and writes `instances.d/agent.toml`. When Codex is missing it prints where to get it and stops. It also lists whether `claude` and `codex` are available for job handoff.
4. **The droid appears.** The instance starts, `portos-avatar` opens, and while Codex is signed out the window shows the ChatGPT device code.
5. **Talk.** Clicking or the wake word starts a voice call. It ends after `session_idle_seconds` of silence, or when you say goodbye.
6. **Wake word.** `portos agent wake-enroll a.wav b.wav c.wav` learns the wake word from a few recordings (three or more work best), writes `wake.json` into the droid's data directory and sets `wake_engine = "template"` and `wake_model`.

### Testing (all deterministic, no network)

- **Unit:** machine transitions; settings validation; VRM checks; Goertzel tone detection; doctor version parsing; Codex config and AGENTS.md rendering; the HTTP server's token check, SSE, and call relay.
- **Fake Codex** (`portos-fake-codex`, testkit): speaks the app-server subset. On `turn/start` it reads its `CODEX_HOME/config.toml`, starts the `portos` MCP server named there, and follows a script. For "turn off the <name>" it calls `control` with `power/turn-off`. It streams an agent message and answers `thread/realtime/start` with a canned SDP.
- **End to end** (`crates/portos/tests/agent.rs`), against a real `portos` daemon with the mock light and the agent plugin:
  1. **Wake:** WAV source with silence then a 1 kHz tone → the route's `state` goes `idle → listening`, and the SSE stream shows the same. Silence alone never wakes it.
  2. **Told to do things:** `start-session` with "turn off the kitchen light" → fake Codex → `portos mcp` → the mock light reports `off`, and the droid's caption carries the reply.
  3. **Claude to droid:** the same through `portos mcp`'s `control` tool, as Claude would call it.
  4. **End and idle:** `end-session`, and the idle timeout, return to `idle`; an unknown session is `NOT_FOUND`.
  5. **Voice relay:** `POST /v1/call` with an offer returns the fake answer; no token gives `403`.
  6. **Custom VRM:** a valid model is served at `/v1/model.vrm`; an invalid one is refused at `config/validate`.

### Left to the builder

The page's visual layout, the caption styling, and the exact wry version.
