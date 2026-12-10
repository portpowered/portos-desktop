# Desktop agent avatar, milestone 1: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A bundled `agent` plugin that puts a wake-word-activated VRM droid with a Codex brain on Windows and macOS, tested end to end with fakes.

**Architecture:** The plugin worker (`portos-agent-worker`) runs a pure state machine. The machine is fed by a wake detector, by the `assistant-session` route, and by a loopback avatar server. The brain is a `codex app-server` child process. Its `CODEX_HOME` holds a `config.toml` that names `portos mcp` as its device tool and turns sandboxing off. A separate `portos-avatar` process shows the avatar page in a native webview. The page also carries the WebRTC voice call.

**Tech Stack:**
- Rust 2024 and tokio, with `portos-jsonrpc` for the Codex RPC and `portos-plugin-sdk` for the worker
- `cpal` (microphone), `rustfft` (the wake word's MFCC features for a pure-Rust template matcher), `wry` + `tao` (window)
- Echo's `vrm.js` (three.js and three-vrm), vendored

**Spec:** `docs/superpowers/specs/2026-12-10-agent-avatar-design.md`

## Global Constraints

- Build, test, clippy (`-D warnings`, pedantic) and fmt (width 140) all pass. No `unwrap`, `expect` or `panic` outside tests.
- Every new error path is a typed JSON-RPC error with `data.type` and `data.reason`.
- New dependencies are justified in `Cargo.toml` comments. `cpal`, `wry` and `tao` are Windows and macOS only (`cfg(any(windows, target_os = "macos"))`).
- Tests never sleep for fixed times to wait for state; they use deadline loops and `TestHome`, and leak no child processes.
- The VRM limit is 48 MiB (Echo's). The state names are Echo's: `setup`, `idle`, `wake`, `listening`, `thinking`, `speaking`, `error`.
- Safeguards are off: the Codex config uses `sandbox_mode = "danger-full-access"` and `approval_policy = "never"` when `unattended = true` (the default).

## Review Focus

- **The Codex binary is missing or exits at start.** The route stays listed, `state` is `error` with a reason, and `health` is degraded. Never a crash loop. Test: `start_without_codex_reports_error` (Task 6).
- **`start-session` arrives while a turn is already running.** It is refused with `CONFLICT`/`SESSION_BUSY`, not queued silently. Test: `second_start_while_thinking_is_busy` (Task 2).
- **An avatar request without the token, or with a wrong one, or a non-loopback `Host`.** It gets `403` and leaks nothing. Test: `requests_without_token_are_forbidden` (Task 3).
- **The custom VRM is renamed or deleted after config was accepted.** The page falls back to the default eyes, and the server returns `404` for the model. Test: `missing_model_is_404` (Task 3).
- **The wake tone arrives during a live session.** It is ignored: there is no second session. Test: `wake_during_session_is_ignored` (Task 2).

---

### Task 1: Crate, settings, manifest, VRM check

**Files:** create `crates/portos-agent/{Cargo.toml, plugin/plugin.toml, plugin/config.schema.json, src/lib.rs, src/settings.rs, src/vrm.rs}`.

**Produces:**
- `Settings::from_config(&Value) -> Result<Settings, RpcError>`, with fields `name, codex_path: Option<PathBuf>, portos_path: Option<PathBuf>, model: Option<String>, voice: Voice{Live,Realtime,Off}, wake_engine: WakeEngine{Template,Tone,Off}, wake_model: Option<PathBuf>, wake_threshold: f32, wake_wav: Option<PathBuf>, microphone_device: Option<String>, avatar: AvatarMode{Window,None}, vrm: Option<PathBuf>, session_idle: Duration, unattended: bool, avatar_port: u16 (0 = any)`.
- `vrm::check(path) -> Result<u64, RpcError>`: returns the size in bytes.

- [ ] Tests:
  - `settings_defaults` (name "Droid", voice Live, wake Template, idle 30 s, unattended true);
  - `template_needs_model` (`INVALID_CONFIG`, reason `WAKE_MODEL_REQUIRED`);
  - `vrm_accepts_glb_with_vrm_extension`, `vrm_rejects_non_glb` (`VRM_INVALID`), `vrm_rejects_too_large` (`VRM_TOO_LARGE`, over 48 MiB, checked from metadata).
- [ ] Implement. `vrm::check` reads the 12-byte header (magic `glTF`, version 2) and the first chunk (JSON). It requires `"VRM"` or `"VRMC_vrm"` in `extensionsUsed`.
- [ ] Commit.

### Task 2: State machine

**Files:** `src/machine.rs`.

**Produces:** `Machine::new(idle_after: Duration)`, and `Machine::handle(&mut self, Event, now: Instant) -> Vec<Effect>`.
- `Event` variants: `SetupDone`, `SetupNeeded{reason}`, `Wake{origin: Origin}`, `StartSession{text: Option<String>, origin}`, `EndSession{id}`, `TurnStarted`, `TurnFinished{reply: String}`, `CallConnected`, `SpeechStarted`, `SpeechStopped`, `CallEnded`, `Failed{reason}`, `Tick`.
- `Effect` variants: `Show(State)`, `Caption(String)`, `RunTurn{session, text}`, `OfferCall{session}`, `EndCall`, `Report`.
- Queries: `state() -> State`, `session() -> Option<&str>`, `origin()`.
- `State::as_str()` returns Echo's names. A session id is `s-<n>`.

- [ ] Tests:
  - `wake_from_idle_listens`;
  - `start_with_text_runs_turn_then_speaks_then_idles` (`TurnFinished` → `speaking` + caption, then `idle` after idle time on `Tick`);
  - `second_start_while_thinking_is_busy` (`handle` returns `Err(Busy)` → `CONFLICT`/`SESSION_BUSY` at the route);
  - `wake_during_session_is_ignored`;
  - `end_unknown_session_is_not_found`;
  - `failure_shows_error_and_recovers_on_wake`;
  - `setup_blocks_wake`.
- [ ] Implement. `handle` returns `Result<Vec<Effect>, MachineError{Busy, NotFound, NotReady}>`.
- [ ] Commit.

### Task 3: Avatar server and page

**Files:** `src/avatar/{mod.rs, http.rs}` and `assets/{index.html, avatar.js, avatar.css, vrm.js, VRM-JS.md}`.

**Produces:**
- `AvatarServer::start(port: u16, model: Option<PathBuf>, calls: mpsc::Sender<AvatarRequest>) -> io::Result<AvatarServer>`
- `.url() -> String` (with `?t=<token>`), `.publish(Frame)`, `.stop()`
- `Frame{state, caption: Option<String>, login: Option<Login{url, code}>}`
- `AvatarRequest::{Offer{sdp, reply: oneshot::Sender<Result<String, String>>}, Wake, CallEnded}`

The HTTP/1.1 handler is written by hand on tokio: GET for the static assets, `/v1/model.vrm`, `/v1/events` (SSE, the latest frame first) and `/v1/emotes/*` (404); POST for `/v1/call` (body = SDP; 200 with the answer SDP), `/v1/wake` and `/v1/ended`. The token is checked by constant-time comparison. `Host` must be `127.0.0.1:<port>` or `localhost:<port>`.

- [ ] Tests (reqwest against a live server):
  - `serves_page_with_token`;
  - `requests_without_token_are_forbidden`;
  - `events_stream_latest_frame`;
  - `call_relays_offer_and_answer`;
  - `missing_model_is_404`.
- [ ] Page:
  - `avatar.js` loads `vrm.js`, mounts `window.echoVrm` on `/v1/model.vrm` (falling back to CSS eyes on failure) and follows SSE frames (`character.state(name)`, caption text, login code).
  - Click → `POST /v1/wake`.
  - On a `listening` frame with no call up, it starts a WebRTC call: `getUserMedia({audio: {echoCancellation: true}})`, an `oai-events` data channel, and the offer posted to `/v1/call`.
  - It plays the remote track, and an analyser drives `character.mouth("closed"|"half"|"open")`.
- [ ] `vrm.js`: build it from portos-echo `web/screen` (`esbuild src/vrm/runtime.ts --bundle --format=iife --target=es2020 --minify --legal-comments=eof`) and record the source commit in `VRM-JS.md`.
- [ ] Commit.

### Task 4: Codex brain and fake Codex

**Files:**
- `src/codex/{mod.rs, home.rs}`
- `crates/portos-testkit/src/bin/fake_codex.rs`, which is `portos-fake-codex`

**Produces:**
- `home::write(dir, &HomeSpec{portos: PathBuf, portos_home: PathBuf, model, unattended}) -> io::Result<()>`, which writes `config.toml` and `AGENTS.md`.
- `CodexBrain::start(program: &Path, codex_home: &Path, events: mpsc::Sender<BrainEvent>) -> Result<CodexBrain, RpcError>`. It sends `initialize` (with `experimentalApi`) and `account/read`.
- Methods:
  - `.login() -> Result<Option<Login>, RpcError>`: `None` when already signed in;
  - `.new_thread()`, which is `thread/start {ephemeral: true}`;
  - `.turn(text) -> Result<String, RpcError>`: `turn/start`, then deltas until `turn/completed`; returns the final agent message;
  - `.call(sdp) -> Result<String, RpcError>`: `thread/realtime/start` v3 or v2, answered by the `thread/realtime/sdp` notification;
  - `.end_call()`.
- `BrainEvent::{Transcript(String), CallClosed, LoginCompleted, Exited(String)}`.

Fake Codex: it speaks the same subset. For `turn/start`, it parses `CODEX_HOME/config.toml` `[mcp_servers.portos]`, spawns it, does MCP `initialize` and `tools/call control {target, message:"power/turn-off"}` when the text matches `turn off (the )?(.+)`, and replies "Done: <name> is off." Otherwise it echoes "You said: <text>". `thread/realtime/start` → a `thread/realtime/sdp` notification `{sdp: "v=0 fake-answer"}`.

- [ ] Tests:
  - `home_writes_full_access_and_portos_mcp` (TOML parses; `sandbox_mode`, `approval_policy` and `mcp_servers.portos.command` are as expected);
  - `agents_md_mentions_codex_exec_and_claude`;
  - `turn_against_fake_codex_returns_reply` (spawns `portos-fake-codex`);
  - `call_returns_fake_answer`;
  - `missing_binary_is_unavailable` (`UNAVAILABLE`, reason `CODEX_NOT_FOUND`).
- [ ] Commit.

### Task 5: Wake pipeline

**Files:** `src/wake/{mod.rs, tone.rs, wav.rs, mic.rs, resample.rs, template.rs}`.

**Produces:**
- `trait Detector: Send { fn feed(&mut self, frame: &[i16]) -> bool; }` at 16 kHz mono, in frames of 480 samples.
- `ToneDetector::new()`: Goertzel at 1000 Hz. It fires after 10 consecutive frames whose tone power is above 0.5 of the frame energy and whose RMS is above 500.
- `wav::frames(path) -> io::Result<Vec<Vec<i16>>>`: 16-bit PCM, mixed down to mono and resampled to 16 kHz linearly.
- `mic::Microphone::open(device: Option<&str>) -> Result<Microphone, String>` with `next_frame()`, on Windows and macOS only.
- `template::enroll(wavs) -> Result<Model, RpcError>` (`WAKE_ENROLL_INVALID`) and `Model::load`/`save` (`wake.json`, `WAKE_MODEL_INVALID`): MFCC templates (25 ms windows every 10 ms, 13 coefficients, mean-normalized, silence trimmed) of each recording.
- `TemplateDetector::new(model, threshold)`: every 90 ms, aligns the latest audio with each template by dynamic time warping (DTW); a similarity at or above `threshold` wakes, then it stays quiet for 1.5 s. Pure Rust, on every platform.
- `spawn_wake_loop(source: Source, detector: Box<dyn Detector>, paused: watch::Receiver<bool>, out: mpsc::Sender<()>)`.

- [ ] Tests:
  - `tone_fires_on_1khz`;
  - `tone_ignores_silence_and_speechlike_noise` (white noise at 0.3 amplitude);
  - `wav_resamples_48k_stereo`;
  - `loop_reports_one_wake_per_tone_and_none_while_paused`;
  - `template_matches_enrolled_word_and_not_other`, `enroll_rejects_silence`, `model_save_load_roundtrip`.
- [ ] Commit.

### Task 6: The plugin and the window

**Files:**
- `src/plugin.rs`
- `src/bin/worker.rs`, which is `portos-agent-worker`
- `src/bin/avatar.rs`, which is `portos-avatar` (Windows and macOS: `tao` + `wry`, a transparent, always-on-top, frameless 360×480 window; elsewhere it prints "not supported" and exits 2)

`AgentPlugin` implements `Plugin`:
- `start` checks settings, writes the Codex home under `<data>/codex`, starts the avatar server (and `portos-avatar` when `avatar = "window"`), starts Codex (a failure → `state=error`, health degraded, route still listed), and starts the wake loop (a `wake_wav` source when set: test and demo).
- One actor task owns the `Machine` and runs the effects. `RunTurn` → `brain.turn`, and its reply → `TurnFinished`. `OfferCall` → frame `listening`; the page then posts its offer. `Show` → `avatar.publish` and `ctx.publish_attributes`.
- Route `assistant` has `assistant-session` 1.0. It dispatches `start-session` (response `start-session-response {sessionId, state}`) and `end-session`.

- [ ] Tests (in-process, with a fake Codex path):
  - `start_without_codex_reports_error`;
  - `start_session_with_text_publishes_reply_caption`;
  - `end_session_returns_to_idle`.
- [ ] Commit.

### Task 7: Computer use: `allowed_apps = ["*"]`

**Files:** `crates/portos-computer-use/src/lib.rs`, `crates/portos-computer-use/plugin/config.schema.json`, `docs/reference/config.md`.

- [ ] Test `star_allows_any_app`. Implement it in the policy check (the plugin engine, not the backend).
- [ ] Commit.

### Task 8: CLI `portos agent`

**Files:** `crates/portos/src/{agent.rs, main.rs}`, and `docs/reference/cli.md` (regenerated).

**Produces:**
- `portos agent doctor [--json]`: Codex path, version, patched (yes/no), `claude` and `codex` on `PATH`, and whether the agent instance is installed.
- `portos agent setup [--from <plugin dir>] [--codex <path>]`: installs the plugin release, writes `instances.d/agent.toml` with `portos_path` set to this executable, and runs the doctor. Exit 0 when ready; exit 69 (unavailable) with "Install Codex: …" when Codex is missing.
- `portos agent avatar <file.vrm>`: checks the file, copies it to `instances/agent/data/avatar.vrm`, and sets `vrm`.
- `portos agent wake-enroll <wav...>`: learns the wake word from the recordings, writes `instances/agent/data/wake.json`, and sets `wake_engine = "template"` and `wake_model`.

The doctor logic lives in `portos_agent::doctor::run(&DoctorInput) -> Doctor` (serializable).

- [ ] Tests: `doctor_parses_patched_version` (unit), and an e2e `agent_doctor_json` in Task 9.
- [ ] Commit.

### Task 9: End to end

**Files:** `crates/portos/tests/agent.rs`, and a WAV fixture generated by the test (silence + tone) in the `TestHome` temp directory.

These run a daemon with the mock light (`kitchen`) and the agent (`avatar = "none"`, `codex_path` = the fake Codex, `wake_engine = "tone"`, `wake_wav`).

- [ ] Tests:
  - `wake_tone_starts_listening`;
  - `silence_never_wakes`;
  - `told_to_turn_off_light_turns_it_off` (local API `start-session` → mock light `power` off);
  - `claude_style_mcp_control_reaches_droid` (`portos mcp` `control`);
  - `end_and_unknown_session`;
  - `agent_doctor_json`.
- [ ] Commit.

### Task 10: Docs

- [ ] Add `docs/guides/agent-avatar.md` (setup, talking, custom VRM, wake model, config keys, Claude ↔ droid), and link it from the README and `docs/guides/cli.md`.
- [ ] Add the agent plugin's keys to `docs/reference/config.md` and its errors to `errors.md`, and add a CHANGELOG entry.
- [ ] Run build, test, clippy and fmt; commit.
