//! L3, opt-in (`PORTOS_L3_CODEX=1`): the droid with the real Codex and real
//! audio. A daemon runs the mock light and the droid (`voice = "live"`, or
//! `realtime` with `PORTOS_L3_VOICE=realtime`; the camera with
//! `PORTOS_L3_CAMERA=1`; no window). The avatar page runs in headless Chrome
//! or Edge.
//!
//! - `l3_real_codex_hears_and_turns_off_the_light`: the browser's fake
//!   microphone plays a WAV of "turn off the kitchen light"; the call goes to
//!   Codex's realtime voice, and the light must go off. The droid's spoken
//!   reply must show as a subtitle on the page.
//! - `l3_real_codex_is_cut_off_and_answers_again`: the test speaks into the
//!   page's microphone itself. It asks the droid to count slowly to thirty,
//!   and once the droid is counting, talks over it with a question. The
//!   server must cut the reply, the page must stop its voice and subtitles
//!   there, and the droid must answer the question.
//! - `l3_real_codex_sees_the_colour`: the camera on, the browser's fake
//!   camera showing solid blue. Asked "what colour do you see?", the droid
//!   must say blue. On GPT-Live it must also call its `camera` tool
//!   (GPT-Live hands the question to the Codex brain, whose tool gets the
//!   page's picture); on the Realtime API a frame goes with the question,
//!   so the tool is optional.
//! - `l3_real_codex_waves_and_nods`: by text (`voice = "off"`), asked to
//!   wave hello and then to nod, the droid's brain must call its `gesture`
//!   tool and the page must play `wave`, then `nod`. With `PORTOS_L3_VRM`
//!   (a `.vrm` file of your own; it is only read) the page shows that
//!   character with Echo's real VRM runtime, which must fetch each gesture's
//!   definition.
//! - `l3_real_codex_waves_by_voice`: the same two requests spoken into the
//!   page's microphone during a call. The page must play each within 45 s:
//!   the brain's `gesture` tool, when the voice model hands it over, or the
//!   droid's own words ("Sure, waving now"), which the worker reads from the
//!   call's transcript. It prints which played each.
//! - `l3_real_codex_shows_a_card_and_its_button_works`: asked by text (no
//!   call) to "show me a card with the kitchen light status and a button to
//!   turn it off", the brain must draw a card with a button on the page
//!   (its `show_surface` tool); a click on the button must turn the light
//!   off (the click comes back to the brain as a turn).
//! - `l3_real_codex_hangs_up_on_goodbye`: during a call the test says
//!   goodbye and asks the droid to hang up. The droid must say goodbye and
//!   hang up itself: its brain calls `end_call`, and the session ends once
//!   the goodbye has played (the page's speaking flag is off by then).
//! - `l3_real_codex_subtitles_keep_up_with_the_voice`: asked to describe a
//!   beach in four sentences, the droid's subtitles must keep up with its
//!   voice. The test records the reply's words as they arrive, the level of
//!   its voice as the page plays it and each line as it shows, prints when
//!   each was heard (where its voice goes on after a pause), and fails a
//!   line more than 0.6 s out, or with no pause before it, more than 1.1 s
//!   after its words. `PORTOS_L3_PROBE_OUT`: that record
//!   as JSON, for a closer look.
//!
//! Needs: `codex` on `PATH` (or `PORTOS_L3_CODEX_PATH`), signed in
//! (`~/.codex/auth.json`, copied into the test's own Codex home only), and
//! Chrome or Edge (or `PORTOS_TEST_BROWSER`). The speech is made with Windows
//! SAPI or macOS `say`, or taken from `PORTOS_L3_WAV`. It uses the account's
//! realtime voice for up to two minutes. Nothing about the account is logged.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use portos_testkit::browser::{self, Browser};
use portos_testkit::{TestHome, workspace_bin};
use serde_json::{Value, json};

const PORTOS: &str = env!("CARGO_BIN_EXE_portos");
const SAID: &str = "Turn off the kitchen light.";

fn portos(home: &Path) -> Command {
    let mut c = Command::new(PORTOS);
    c.arg("--home").arg(home).env("PORTOS_LOG", "warn");
    c
}

fn run(home: &Path, args: &[&str]) -> Output {
    portos(home).args(args).stdin(Stdio::null()).output().unwrap()
}

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn user_home() -> PathBuf {
    PathBuf::from(std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap())
}

/// Added to the page before its own scripts: the subtitle strip's lines, and
/// how many of each event type the call's data channel carried (types only).
const PROBE: &str = r#"
window.__subtitles = [];
window.__events = {};
const createDataChannel = RTCPeerConnection.prototype.createDataChannel;
RTCPeerConnection.prototype.createDataChannel = function (...args) {
  const dc = createDataChannel.apply(this, args);
  window.__events["(channel " + dc.label + ")"] = 0;
  dc.addEventListener("open", () => { window.__events["(open)"] = 1; });
  // The shape of the first events: keys and value kinds, every string as its length.
  const shape = (v) => typeof v === "string" ? `s${v.length}` : Array.isArray(v) ? v.slice(0, 2).map(shape)
    : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, k === "type" ? x : shape(x)])) : v;
  window.__shapes = [];
  dc.addEventListener("message", (e) => {
    let type = "(not JSON)";
    try {
      const m = JSON.parse(e.data);
      type = String(m.type);
      if (window.__shapes.length < 60 || type.includes("error")) window.__shapes.push(shape(m));
      // An error's own words say what the model refused (no account data).
      if (type.includes("error")) (window.__errors = window.__errors || []).push(m.error || m);
      // The order of transcript and turn events, ids as their first-seen index (no text).
      const ids = (window.__ids = window.__ids || []);
      const ix = (id) => { if (id == null) return "-"; if (!ids.includes(id)) ids.push(id); return ids.indexOf(id); };
      const t = m.turn || {};
      const tag = { "output_transcript.added": () => `o${ix(m.item && m.item.id)}`, "input_transcript.added": () => `i${ix(m.item && m.item.id)}`,
        "turn.created": () => `tc:${t.role}${ix(t.id)}`, "turn.done": () => `td:${t.role}${ix(t.id)}`, "turn.delta": () => `d${ix(m.turn_id)}` }[type];
      if (tag) (window.__trace = window.__trace || []).push(tag());
    } catch {}
    window.__events[type] = (window.__events[type] || 0) + 1;
  });
  return dc;
};
document.addEventListener("DOMContentLoaded", () => {
  const strip = document.getElementById("subtitle");
  new MutationObserver(() => {
    const text = strip.textContent;
    if (text && window.__subtitles[window.__subtitles.length - 1] !== text) window.__subtitles.push(text);
  }).observe(strip, { childList: true, characterData: true, subtree: true });
});
"#;

/// 48 kHz 16-bit mono speech of [`SAID`], then silence: the browser loops
/// the file, and Codex needs a pause to end the user's turn.
fn speech(dir: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("PORTOS_L3_WAV") {
        return PathBuf::from(p);
    }
    let raw = synthesize(dir, "speech-raw", SAID);
    let out = dir.join("speech.wav");
    pad_with_silence(&raw, &out, Duration::from_secs(10));
    out
}

/// `text` spoken by Windows SAPI or macOS `say`: `dir/name.wav`, 48 kHz
/// 16-bit mono.
fn synthesize(dir: &Path, name: &str, text: &str) -> PathBuf {
    let raw = dir.join(format!("{name}.wav"));
    let status = if cfg!(windows) {
        let script = format!(
            "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
             $f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(48000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono); \
             $s.SetOutputToWaveFile('{}', $f); $s.Speak('{text}'); $s.Dispose()",
            raw.display()
        );
        Command::new("powershell").args(["-NoProfile", "-Command", &script]).status()
    } else {
        Command::new("say").args(["-o"]).arg(&raw).args(["--data-format=LEI16@48000", text]).status()
    };
    assert!(status.is_ok_and(|s| s.success()) && raw.is_file(), "cannot synthesize speech; set PORTOS_L3_WAV");
    raw
}

/// Copies a 16-bit mono PCM WAV file and appends `silence`.
fn pad_with_silence(from: &Path, to: &Path, silence: Duration) {
    let bytes = std::fs::read(from).unwrap();
    let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let mut at = 12;
    let pcm = loop {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        if id == b"data" {
            break bytes[at + 8..(at + 8 + len).min(bytes.len())].to_vec();
        }
        at += 8 + len + (len & 1);
    };
    let mut data = pcm;
    data.resize(data.len() + 2 * usize::try_from(u64::from(rate) * silence.as_secs()).unwrap(), 0);
    let len = u32::try_from(data.len()).unwrap();
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(to, out).unwrap();
}

fn codex() -> PathBuf {
    if let Some(p) = std::env::var_os("PORTOS_L3_CODEX_PATH") {
        return PathBuf::from(p);
    }
    portos_agent::plugin::find_codex(None, None).expect("no codex on PATH; set PORTOS_L3_CODEX_PATH")
}

fn light(home: &Path) -> String {
    String::from_utf8_lossy(&run(home, &["--no-ephemeral", "devices", "show", "lights/kitchen"]).stdout).trim().to_owned()
}

fn state(home: &Path) -> Value {
    let o = run(home, &["--no-ephemeral", "--json", "devices", "show", "agent/assistant"]);
    serde_json::from_slice::<Value>(&o.stdout).map_or(Value::Null, |v| v["attributes"]["state"].clone())
}

fn enabled() -> bool {
    let on = std::env::var("PORTOS_L3_CODEX").as_deref() == Ok("1");
    if !on {
        eprintln!("skipped: set PORTOS_L3_CODEX=1 to talk to the real Codex");
    }
    on
}

/// `PORTOS_L3_VOICE=realtime`: the Realtime API (needs the patched Codex)
/// rather than GPT-Live.
fn voice() -> &'static str {
    if std::env::var("PORTOS_L3_VOICE").as_deref() == Ok("realtime") { "realtime" } else { "live" }
}

/// A daemon with the mock light and the droid on the real Codex, ready,
/// with a session started.
struct Droid {
    th: TestHome,
    _daemon: Kill,
}

impl Droid {
    fn path(&self) -> &Path {
        self.th.path()
    }

    fn url(&self) -> String {
        std::fs::read_to_string(self.th.home.instance_data_dir("agent").join("avatar-url")).unwrap().trim().to_owned()
    }
}

fn droid(voice: &str, camera: bool) -> Droid {
    droid_with(voice, camera, "")
}

/// [`droid`] with `extra` lines in its `[config]`.
#[allow(clippy::too_many_lines)]
fn droid_with(voice: &str, camera: bool, extra: &str) -> Droid {
    let th = TestHome::new();
    let h = th.path();
    th.install_mock_light(&workspace_bin("portos-mock-light-worker"));
    th.add_mock_instance("lights", "");

    // The plugin, as the packages lay it out.
    let rel = h.join("agent-release");
    std::fs::create_dir_all(rel.join("bin")).unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../portos-agent/plugin");
    for f in ["plugin.toml", "config.schema.json"] {
        std::fs::copy(src.join(f), rel.join(f)).unwrap();
    }
    let exe = format!("portos-agent-worker{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(workspace_bin("portos-agent-worker"), rel.join("bin").join(exe)).unwrap();
    assert!(run(h, &["plugin", "install", "--from", rel.to_str().unwrap()]).status.success());

    // The droid's own Codex home gets a copy of the user's sign-in.
    let codex_home = std::env::var_os("CODEX_HOME").map_or_else(|| user_home().join(".codex"), PathBuf::from);
    let droid_codex = th.home.instance_data_dir("agent").join("codex");
    std::fs::create_dir_all(&droid_codex).unwrap();
    std::fs::copy(codex_home.join("auth.json"), droid_codex.join("auth.json")).expect("Codex is not signed in (~/.codex/auth.json)");

    let q = |p: &Path| toml::Value::String(p.display().to_string()).to_string();
    let body = format!(
        "schema_version = 1\n[instance]\nid = \"agent\"\nplugin = \"agent\"\nversion = \"0.1.0\"\n[config]\navatar = \"none\"\n\
         voice = \"{voice}\"\nwake_engine = \"off\"\nsession_idle_seconds = 120\ncamera = {camera}\ncodex_path = {}\nportos_path = {}\n{extra}",
        q(&codex()),
        q(Path::new(PORTOS)),
    );
    std::fs::write(th.home.instances_dir().join("agent.toml"), body).unwrap();

    let log = h.join("daemon.log");
    let daemon = Kill(
        portos(h)
            .arg("daemon")
            .env("PORTOS_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let ready = Instant::now() + Duration::from_secs(90);
    while state(h) != "idle" {
        assert!(
            Instant::now() < ready,
            "timed out waiting for the droid to be ready
{}",
            explain(h)
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(light(h), "power = on");

    let o = run(
        h,
        &[
            "--no-ephemeral",
            "devices",
            "control",
            "agent/assistant",
            "assistant-session",
            "start-session",
            "--body",
            &json!({}).to_string(),
        ],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    Droid { th, _daemon: daemon }
}

#[test]
fn l3_real_codex_hears_and_turns_off_the_light() {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    // `PORTOS_L3_CAMERA=1`: the browser's fake camera too (and the brain's `camera` tool).
    let droid = droid(voice(), std::env::var("PORTOS_L3_CAMERA").as_deref() == Ok("1"));
    let h = droid.path();
    let url = droid.url();
    let wav = speech(h);
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let extra: Vec<OsString> = vec![format!("--use-file-for-fake-audio-capture={}", wav.display()).into(), "--v=1".into()];
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &extra);
    let mut page = browser.page();
    page.open_with(PROBE, &url).unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    while light(h) != "power = off" {
        assert!(Instant::now() < deadline, "the light is still on; {}", explain(h));
        std::thread::sleep(Duration::from_millis(500));
    }

    // The droid says what it did, and its words show as subtitles.
    let deadline = Instant::now() + Duration::from_secs(60);
    let lines = loop {
        let lines = page.eval("window.__subtitles || []").unwrap_or(Value::Null);
        if lines.as_array().is_some_and(|l| !l.is_empty()) {
            break lines;
        }
        if Instant::now() >= deadline {
            let events = page.eval("window.__events || {}").unwrap_or(Value::Null);
            let shapes = page.eval("window.__shapes || []").unwrap_or(Value::Null);
            eprintln!("transcript and turn order: {}", page.eval("(window.__trace || []).join(' ')").unwrap_or(Value::Null));
            panic!("no subtitle of the droid's reply; data channel events {events}; shapes {shapes}; {}", explain(h));
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    // The droid's words only, nothing about the account.
    eprintln!("subtitles: {lines}");
    // The call's event types, and the shape of any error (strings as lengths).
    eprintln!("data channel events: {}", page.eval("window.__events || {}").unwrap_or(Value::Null));
    let errors = page.eval("window.__errors || []").unwrap_or(Value::Null);
    eprintln!("error events: {errors}");
    eprintln!("transcript and turn order: {}", page.eval("(window.__trace || []).join(' ')").unwrap_or(Value::Null));
    eprintln!("passed in {:.1} s", started.elapsed().as_secs_f64());
}

/// Added after [`PROBE`]: a microphone the test speaks into (`__say` plays
/// a WAV into it), and a record of the call on the page's clock: the call's
/// transcript, turn and audio events with the droid's words and the turns'
/// fields (`__log`), the level of the droid's voice as received (`__voice`),
/// the page's `speaking` posts (`__speaking`) and its subtitles
/// (`__lines`). Only the droid's words and the test's own are recorded.
const MIC: &str = r#"
(() => {
  const now = () => Math.round(performance.now());
  const ctx = new AudioContext({ sampleRate: 48000 });
  const mic = ctx.createMediaStreamDestination();
  window.__said = [];
  window.__say = async (b64) => {
    const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    const clip = await ctx.decodeAudioData(bytes.buffer);
    await ctx.resume();
    const source = ctx.createBufferSource();
    source.buffer = clip;
    source.connect(mic);
    source.start();
    window.__said.push({ at: now(), seconds: clip.duration });
    return clip.duration;
  };
  const md = navigator.mediaDevices;
  const gum = md.getUserMedia.bind(md);
  md.getUserMedia = async (c) => {
    const tracks = mic.stream.getAudioTracks();
    if (c && c.video) tracks.push(...(await gum({ video: c.video })).getVideoTracks());
    return new MediaStream(tracks);
  };
  window.__voice = [];
  window.__log = [];
  const Peer = window.RTCPeerConnection;
  window.RTCPeerConnection = class extends Peer {
    constructor(...args) {
      super(...args);
      const tick = setInterval(async () => {
        if (this.connectionState === "closed") return clearInterval(tick);
        (await this.getStats()).forEach((r) => {
          if (r.type === "inbound-rtp" && r.kind === "audio" && typeof r.audioLevel === "number") window.__voice.push([now(), r.audioLevel]);
        });
      }, 100);
    }
    createDataChannel(...args) {
      const dc = super.createDataChannel(...args);
      dc.addEventListener("message", (e) => {
        let m;
        try { m = JSON.parse(e.data); } catch { return; }
        const t = String(m.type);
        if (!/transcript|turn\.|output_audio_buffer|response\.done|speech_|error/.test(t)) return;
        const turn = m.turn || {};
        window.__log.push({
          at: now(), type: t, role: turn.role, id: turn.id || m.response_id || (m.response && m.response.id) || (m.item && m.item.id),
          text: (m.item && m.item.text) || turn.transcript || m.transcript || m.delta,
          status: (m.response && m.response.status) || turn.status,
          fields: Object.keys(turn).filter((k) => k !== "transcript"),
        });
      });
      return dc;
    }
  };
  window.__speaking = [];
  const fetch0 = window.fetch;
  window.fetch = (u, o) => {
    if (String(u).startsWith("/v1/speaking")) window.__speaking.push([now(), String(o && o.body) === "1"]);
    return fetch0(u, o);
  };
  window.__lines = [];
  document.addEventListener("DOMContentLoaded", () => {
    const strip = document.getElementById("subtitle");
    let last = "";
    new MutationObserver(() => {
      const text = strip.textContent;
      if (text !== last) window.__lines.push([now(), text]);
      last = text;
    }).observe(strip, { childList: true, characterData: true, subtree: true });
  });
})();
"#;

const COUNT: &str = "Please count slowly from one to thirty, one number at a time.";
const QUESTION: &str = "Stop counting. What is two plus two?";

/// A WAV file for `__say`, as base64.
fn clip(path: &Path) -> String {
    base64::engine::general_purpose::STANDARD.encode(std::fs::read(path).unwrap())
}

/// Waits for `what` from the page, up to `limit`.
fn until(
    page: &mut browser::Cdp,
    h: &Path,
    limit: Duration,
    what: &str,
    mut ready: impl FnMut(&mut browser::Cdp) -> Option<Value>,
) -> Value {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(v) = ready(page) {
            return v;
        }
        if Instant::now() >= deadline {
            let log = page.eval("window.__log").unwrap_or(Value::Null);
            let handed = page.eval("window.__delegation || null").unwrap_or(Value::Null);
            panic!("timed out waiting for {what}; call log {log}; delegation {handed}; {}", explain(h));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The droid's words so far in the call's events (GPT-Live's pieces, or
/// the Realtime API's deltas). Replies are kept apart: a reply cut off
/// mid-word ("Stopping now") is not run into the next ("Four.").
fn droid_words(log: &[Value]) -> String {
    let mut words = String::new();
    let mut reply = None;
    for e in log.iter().filter(|e| {
        matches!(
            e["type"].as_str(),
            Some("output_transcript.added" | "response.output_audio_transcript.delta" | "response.audio_transcript.delta")
        )
    }) {
        let Some(text) = e["text"].as_str() else { continue };
        if reply.is_some_and(|r| r != &e["id"]) {
            words.push(' ');
        }
        reply = Some(&e["id"]);
        words.push_str(text);
    }
    words
}

fn has_number(text: &str, words: &[&str]) -> bool {
    let text = text.to_lowercase();
    words.iter().any(|w| text.split(|c: char| !c.is_alphanumeric()).any(|t| t == *w))
}

#[test]
#[allow(clippy::too_many_lines)]
fn l3_real_codex_is_cut_off_and_answers_again() {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    let voice = voice();
    let droid = droid(voice, false);
    let h = droid.path();
    let count = clip(&synthesize(h, "count", COUNT));
    let question = clip(&synthesize(h, "question", QUESTION));
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &[]);
    let mut page = browser.page();
    page.open_with(&[PROBE, MIC].join("\n"), &droid.url()).unwrap();

    // The call is up: ask for a long reply.
    until(&mut page, h, Duration::from_secs(60), "the call's data channel", |p| {
        p.eval("window.__events && window.__events['(open)'] ? true : null").ok().filter(|v| v == &json!(true))
    });
    page.eval(&format!("window.__say('{count}')")).unwrap();

    // Once the droid is counting (it has said "three"), talk over it.
    until(&mut page, h, Duration::from_secs(60), "the droid to count to three", |p| {
        let log = p.eval("window.__log").ok()?;
        has_number(&droid_words(log.as_array()?), &["three", "3"]).then_some(Value::Null)
    });
    let spoke = page.eval(&format!("window.__say('{question}').then(() => window.__said[1].at)")).unwrap().as_f64().unwrap();

    // The droid answers the question, and the answer ends.
    let answered = until(&mut page, h, Duration::from_secs(60), "the droid's answer", |p| {
        let log = p.eval("window.__log").ok()?;
        let after: Vec<Value> = log.as_array()?.iter().filter(|e| e["at"].as_f64().unwrap_or(0.0) > spoke).cloned().collect();
        let words = droid_words(&after);
        has_number(&words, &["four", "4"]).then(|| json!(after.last().map_or(spoke, |e| e["at"].as_f64().unwrap_or(spoke))))
    })
    .as_f64()
    .unwrap();
    until(&mut page, h, Duration::from_secs(30), "the answer to end", |p| {
        let log = p.eval("window.__log").ok()?;
        let ended = log.as_array()?.iter().any(|e| {
            e["at"].as_f64().unwrap_or(0.0) >= answered
                && (e["type"] == "output_audio_buffer.stopped" || (e["type"] == "turn.done" && e["role"] == "assistant"))
        });
        ended.then_some(Value::Null)
    });
    let probe = page
        .eval("({ log: window.__log, voice: window.__voice, speaking: window.__speaking, lines: window.__lines, said: window.__said })")
        .unwrap();
    let log = probe["log"].as_array().unwrap();
    let at = |e: &Value| e["at"].as_f64().unwrap();

    // The server's cut: on the Realtime API, the audio cleared or the
    // response cancelled; on GPT-Live, which sends no cut event, the
    // counting turn ends after the question started and before it got to
    // thirty.
    let (cut, cut_by) = if voice == "realtime" {
        let e = log
            .iter()
            .find(|e| {
                at(e) > spoke
                    && (e["type"] == "output_audio_buffer.cleared" || (e["type"] == "response.done" && e["status"] == "cancelled"))
            })
            .unwrap_or_else(|| panic!("the server never cut the reply: {probe}"));
        (at(e), format!("{} {}", e["type"].as_str().unwrap(), e["status"].as_str().unwrap_or_default()))
    } else {
        let e = log
            .iter()
            .find(|e| e["type"] == "turn.done" && e["role"] == "assistant" && at(e) > spoke)
            .unwrap_or_else(|| panic!("the counting turn never ended: {probe}"));
        let said = e["text"].as_str().unwrap_or_default();
        assert!(!has_number(said, &["thirty", "30"]), "the counting turn was not cut; it said {said:?}");
        (at(e), format!("turn.done {} fields {}", e["status"].as_str().unwrap_or("-"), e["fields"]))
    };
    let counted = droid_words(&log.iter().filter(|e| at(e) <= cut).cloned().collect::<Vec<_>>());
    eprintln!("the droid counted {counted:?}");
    eprintln!("cut {:.0} ms after the question started ({cut_by})", cut - spoke);
    assert!(cut - spoke < 8000.0, "the cut came {} ms after the question", cut - spoke);

    // The next reply's voice, on the page's clock.
    let next = log
        .iter()
        .find(|e| {
            at(e) > cut
                && matches!(
                    e["type"].as_str(),
                    Some("output_transcript.added" | "output_audio_buffer.started" | "response.output_audio_transcript.delta")
                )
        })
        .map_or(f64::INFINITY, at);

    // The page: `speaking` off at the cut, and no subtitle line from the cut
    // reply after it (a line shown before the next reply would be one).
    let speaking: Vec<(f64, bool)> =
        probe["speaking"].as_array().unwrap().iter().map(|s| (s[0].as_f64().unwrap(), s[1].as_bool().unwrap())).collect();
    let off =
        speaking.iter().find(|(t, on)| !on && *t >= cut - 1.0).unwrap_or_else(|| panic!("speaking never went off after the cut: {probe}"));
    eprintln!("the page posted speaking 0 {:.0} ms after the cut", off.0 - cut);
    assert!(off.0 - cut < 300.0, "the page posted speaking 0 {} ms after the cut", off.0 - cut);
    let lines: Vec<(f64, &str)> =
        probe["lines"].as_array().unwrap().iter().map(|l| (l[0].as_f64().unwrap(), l[1].as_str().unwrap())).collect();
    let late: Vec<&(f64, &str)> = lines.iter().filter(|(t, text)| *t > cut + 100.0 && *t < next && !text.is_empty()).collect();
    assert!(late.is_empty(), "subtitles of the cut reply after the cut: {late:?}");

    // The droid's voice as received: quiet within 1.5 s of the cut, until the
    // next reply starts.
    let quiet_from = cut + 1500.0;
    if next > quiet_from {
        let loud: Vec<&Value> = probe["voice"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| (quiet_from..next).contains(&v[0].as_f64().unwrap()) && v[1].as_f64().unwrap() > 0.02)
            .collect();
        assert!(loud.is_empty(), "the droid's voice went on after the cut: {loud:?}");
    }
    let peak = probe["voice"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v[0].as_f64().unwrap() < cut)
        .map(|v| v[1].as_f64().unwrap())
        .fold(0.0, f64::max);
    assert!(peak > 0.02, "the droid's voice was never heard before the cut (peak level {peak})");

    let answer = droid_words(&log.iter().filter(|e| at(e) > cut).cloned().collect::<Vec<_>>());
    eprintln!("the droid answered {answer:?}");
    eprintln!("subtitles: {:?}", lines.iter().map(|l| l.1).filter(|t| !t.is_empty()).collect::<Vec<_>>());
    eprintln!("passed in {:.1} s", started.elapsed().as_secs_f64());
}

const COLOUR_QUESTION: &str = "What colour do you see?";

/// Added after [`MIC`]: the pictures the page gives the `camera` tool, as
/// their time and mean colour only (`__looks`), and when GPT-Live handed
/// the question to the brain and got its words back (`__delegation`, the
/// event types only).
const LOOKS: &str = r#"
(() => {
  window.__looks = [];
  const fetch1 = window.fetch;
  window.fetch = (u, o) => {
    const path = String(u);
    if (path.startsWith("/v1/look/")) {
      const at = Math.round(performance.now());
      if (!(o && o.body instanceof Blob)) window.__looks.push({ at, picture: null });
      else createImageBitmap(o.body).then((b) => {
        const c = new OffscreenCanvas(b.width, b.height);
        const g = c.getContext("2d");
        g.drawImage(b, 0, 0);
        const d = g.getImageData(0, 0, b.width, b.height).data;
        const sum = [0, 0, 0];
        for (let i = 0; i < d.length; i += 4) { sum[0] += d[i]; sum[1] += d[i + 1]; sum[2] += d[i + 2]; }
        const n = d.length / 4;
        window.__looks.push({ at, picture: { width: b.width, height: b.height, bytes: o.body.size, rgb: sum.map((s) => Math.round(s / n)) } });
      });
    }
    return fetch1(u, o);
  };
  window.__delegation = [];
  const P = window.RTCPeerConnection.prototype;
  const create = P.createDataChannel;
  P.createDataChannel = function (...args) {
    const dc = create.apply(this, args);
    dc.addEventListener("message", (e) => {
      let t;
      try { t = String(JSON.parse(e.data).type); } catch { return; }
      if (t.startsWith("delegation.")) window.__delegation.push([Math.round(performance.now()), t]);
    });
    return dc;
  };
})();
"#;

/// Two 640x480 frames of solid blue (YUV 4:2:0, BT.601), for the fake camera.
fn blue_camera(dir: &Path) -> PathBuf {
    let path = dir.join("blue.y4m");
    let (w, h) = (640usize, 480usize);
    let mut out = format!("YUV4MPEG2 W{w} H{h} F10:1 Ip A1:1 C420jpeg\n").into_bytes();
    for _ in 0..2 {
        out.extend_from_slice(b"FRAME\n");
        out.extend(std::iter::repeat_n(29u8, w * h));
        out.extend(std::iter::repeat_n(255u8, (w / 2) * (h / 2)));
        out.extend(std::iter::repeat_n(107u8, (w / 2) * (h / 2)));
    }
    std::fs::write(&path, out).unwrap();
    path
}

/// The `codex note: camera tool` lines in the daemon's log: one per call
/// of the brain's `camera` tool.
fn camera_calls(h: &Path) -> usize {
    std::fs::read_to_string(h.join("daemon.log")).unwrap_or_default().lines().filter(|l| l.contains("codex note: camera tool")).count()
}

#[test]
fn l3_real_codex_sees_the_colour() {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    let voice = voice();
    let droid = droid(voice, true);
    let h = droid.path();
    let question = clip(&synthesize(h, "colour", COLOUR_QUESTION));
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let extra: Vec<OsString> = vec![format!("--use-file-for-fake-video-capture={}", blue_camera(h).display()).into()];
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &extra);
    let mut page = browser.page();
    page.open_with(&[PROBE, MIC, LOOKS].join("\n"), &droid.url()).unwrap();

    until(&mut page, h, Duration::from_secs(60), "the call's data channel", |p| {
        p.eval("window.__events && window.__events['(open)'] ? true : null").ok().filter(|v| v == &json!(true))
    });
    let up = started.elapsed();
    let spoke = page.eval(&format!("window.__say('{question}').then(() => window.__said[0].at)")).unwrap().as_f64().unwrap();
    let asked = Instant::now();

    // The droid looks, then says what it sees. Each wait prints what the
    // call did before it fails.
    let wait = |page: &mut browser::Cdp, limit: u64, what: &str, mut ready: Ready<'_>| {
        let deadline = Instant::now() + Duration::from_secs(limit);
        loop {
            if let Some(v) = ready(page) {
                return v;
            }
            if Instant::now() >= deadline {
                colour_report(page, h, spoke);
                let log = page.eval("window.__log").unwrap_or(Value::Null);
                panic!("timed out waiting for {what}; call log {log}; {}", explain(h));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    // On GPT-Live the droid sees only through its camera tool. On the
    // Realtime API a frame also goes with the question, so the tool is
    // optional there.
    let looked = (voice != "realtime").then(|| {
        wait(&mut page, 90, "the droid to call its camera tool", Box::new(|_| (camera_calls(h) > 0).then_some(Value::Null)));
        asked.elapsed()
    });
    let said_blue = wait(
        &mut page,
        90,
        "the droid to say blue",
        Box::new(|p| {
            let log = p.eval("window.__log").ok()?;
            let after: Vec<Value> = log.as_array()?.iter().filter(|e| e["at"].as_f64().unwrap_or(0.0) > spoke).cloned().collect();
            let words = droid_words(&after);
            words.to_lowercase().contains("blue").then(|| json!(after.last().map_or(spoke, |e| e["at"].as_f64().unwrap_or(spoke))))
        }),
    )
    .as_f64()
    .unwrap();
    wait(
        &mut page,
        30,
        "the answer to end",
        Box::new(|p| {
            let log = p.eval("window.__log").ok()?;
            let ended = log.as_array()?.iter().any(|e| {
                e["at"].as_f64().unwrap_or(0.0) >= said_blue
                    && (e["type"] == "output_audio_buffer.stopped" || (e["type"] == "turn.done" && e["role"] == "assistant"))
            });
            ended.then_some(Value::Null)
        }),
    );
    let first_word = colour_report(&mut page, h, spoke).unwrap_or(said_blue);
    eprintln!(
        "call up after {:.1} s; after the question started: first word {:.1} s, camera tool by {}, \"blue\" {:.1} s; camera calls {}",
        up.as_secs_f64(),
        (first_word - spoke) / 1000.0,
        looked.map_or_else(|| "-".to_owned(), |l| format!("{:.1} s", l.as_secs_f64())),
        (said_blue - spoke) / 1000.0,
        camera_calls(h),
    );
    eprintln!("passed in {:.1} s", started.elapsed().as_secs_f64());
}

/// Added to the page before its own scripts: each gesture the page plays
/// (`__gestures`: its name, the eyes' animations, whether the VRM character
/// shows), the emote definitions the VRM runtime fetched (`__emotes`), and
/// how many frames the worker's event stream brought (`__frames`).
const GESTURES: &str = r#"
window.__gestures = [];
window.__emotes = [];
window.__frames = 0;
const Source = window.EventSource;
window.EventSource = function (...args) {
  const s = new Source(...args);
  s.addEventListener("message", () => { window.__frames++; });
  return s;
};
const fetch0 = window.fetch;
window.fetch = (u, o) => {
  const r = fetch0(u, o);
  const path = String(u instanceof Request ? u.url : u).replace(location.origin, "").split("?")[0];
  if (path.startsWith("/v1/emotes/")) r.then((x) => window.__emotes.push({ path, status: x.status })).catch(() => {});
  return r;
};
document.addEventListener("DOMContentLoaded", () => {
  new MutationObserver(() => {
    const name = document.body.dataset.gesture;
    if (name) window.__gestures.push({ at: performance.now(), name, vrm: document.body.classList.contains("vrm"),
      animations: document.getAnimations().map((a) => a.animationName).filter(Boolean) });
  }).observe(document.body, { attributes: true, attributeFilter: ["data-gesture"] });
});
"#;

/// The droid's caption bubble, when shown.
const BUBBLE: &str =
    "(() => { const b = document.getElementById('bubble'); return b && b.classList.contains('shown') ? b.textContent : null; })()";

/// The gestures the brain's `gesture` tool showed, from the daemon's log
/// (`codex note: gesture tool <name>`).
fn gesture_calls(h: &Path) -> Vec<String> {
    std::fs::read_to_string(h.join("daemon.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split("codex note: gesture tool ").nth(1).and_then(|n| n.split_whitespace().next()).map(str::to_owned))
        .collect()
}

/// Waits for the page to play gesture `name` after it had played `before`.
fn played(page: &mut browser::Cdp, h: &Path, name: &str, before: usize) -> Value {
    until(page, h, Duration::from_secs(120), &format!("the page to play {name}"), |p| {
        let g = p.eval("window.__gestures").ok()?;
        g.as_array()?.iter().skip(before).find(|x| x["name"] == name).cloned()
    })
}

#[test]
fn l3_real_codex_waves_and_nods() {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    // `PORTOS_L3_VRM`: a character of your own, only read from where it is.
    let vrm = std::env::var_os("PORTOS_L3_VRM").map(PathBuf::from);
    let extra = vrm.as_ref().map_or_else(String::new, |p| format!("vrm = {}\n", toml::Value::String(p.display().to_string())));
    let droid = droid_with("off", false, &extra);
    let h = droid.path();
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &[]);
    let mut page = browser.page();
    page.open_with(GESTURES, &droid.url()).unwrap();
    until(&mut page, h, Duration::from_secs(30), "the page", |p| p.eval("window.__frames > 0 || null").ok().filter(|v| v == &json!(true)));
    if vrm.is_some() {
        until(&mut page, h, Duration::from_secs(60), "the VRM character", |p| {
            p.eval("document.body.classList.contains('vrm') || null").ok().filter(|v| v == &json!(true))
        });
    }
    let up = started.elapsed();

    let mut timings = vec![];
    for (i, (ask, name)) in [("Please wave hello to me.", "wave"), ("Now nod, please.", "nod")].into_iter().enumerate() {
        let asked = Instant::now();
        let body = json!({"initialText": ask}).to_string();
        let o = run(h, &["--no-ephemeral", "devices", "control", "agent/assistant", "assistant-session", "start-session", "--body", &body]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let g = played(&mut page, h, name, i);
        let shown = asked.elapsed();
        // The reply that follows, in the caption bubble.
        let reply = until(&mut page, h, Duration::from_secs(120), "the reply", |p| {
            p.eval(BUBBLE).ok().filter(|v| v.as_str().is_some_and(|t| !t.is_empty() && !t.contains(ask)))
        });
        let replied = asked.elapsed();
        eprintln!(
            "asked {ask:?}: the page played {name} after {:.1} s ({g}); reply after {:.1} s: {reply}",
            shown.as_secs_f64(),
            replied.as_secs_f64()
        );
        timings.push((name, shown, replied));
        // The next reply must be a new one.
        page.eval("document.getElementById('bubble').classList.remove('shown')").unwrap();
    }
    let calls = gesture_calls(h);
    assert!(calls.iter().any(|c| c == "wave") && calls.iter().any(|c| c == "nod"), "gesture tool calls: {calls:?}");
    let gestures = page.eval("window.__gestures").unwrap();
    let emotes = page.eval("window.__emotes").unwrap();
    if vrm.is_some() {
        for name in ["wave", "nod"] {
            let path = format!("/v1/emotes/{name}");
            assert!(
                emotes.as_array().unwrap().iter().any(|e| e["path"] == path.as_str() && e["status"] == 200),
                "{name}: emotes fetched {emotes}"
            );
        }
    }
    eprintln!("gesture tool calls: {calls:?}; page played: {gestures}; emote fetches: {emotes}");
    eprintln!(
        "page up after {:.1} s; {}; passed in {:.1} s",
        up.as_secs_f64(),
        timings
            .iter()
            .map(|(n, s, r)| format!("{n}: played {:.1} s, replied {:.1} s", s.as_secs_f64(), r.as_secs_f64()))
            .collect::<Vec<_>>()
            .join("; "),
        started.elapsed().as_secs_f64()
    );
}

#[test]
fn l3_real_codex_waves_by_voice() {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    let droid = droid(voice(), false);
    let h = droid.path();
    let wave = clip(&synthesize(h, "wave", "Please wave hello to me."));
    let nod = clip(&synthesize(h, "nod", "Please nod your head for me."));
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &[]);
    let mut page = browser.page();
    page.open_with(&[PROBE, MIC, LOOKS, GESTURES].join("\n"), &droid.url()).unwrap();
    until(&mut page, h, Duration::from_secs(60), "the call's data channel", |p| {
        p.eval("window.__events && window.__events['(open)'] ? true : null").ok().filter(|v| v == &json!(true))
    });
    let up = started.elapsed();
    let mut timings = vec![];
    let mut missed = vec![];
    for (i, (clip, name)) in [(wave, "wave"), (nod, "nod")].into_iter().enumerate() {
        let played_so_far = |p: &mut browser::Cdp| p.eval("window.__gestures").ok().and_then(|g| g.as_array().cloned()).unwrap_or_default();
        let before = played_so_far(&mut page).len();
        let asked = Instant::now();
        let spoke = page.eval(&format!("window.__say('{clip}').then(() => window.__said[{i}].at)")).unwrap().as_f64().unwrap();
        // Each request has its own deadline: a miss is reported, and the
        // next request is still asked, so each gesture is measured.
        let deadline = asked + Duration::from_secs(GESTURE_WAIT_SECS);
        let seen = loop {
            if played_so_far(&mut page).iter().skip(before).any(|g| g["name"] == name) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        if seen {
            timings.push(format!("{name} {:.1} s", asked.elapsed().as_secs_f64()));
        } else {
            timings.push(format!("{name} not played in {GESTURE_WAIT_SECS} s"));
            missed.push(name);
        }
        eprintln!("gesture {}", timings.last().unwrap());
        // Let the droid answer and finish talking before the next request.
        until(&mut page, h, Duration::from_secs(60), "the droid to answer and stop talking", |p| {
            let speaking = p.eval("window.__speaking").ok()?;
            let speaking = speaking.as_array()?;
            let spoke_after = speaking.iter().any(|s| s[0].as_f64().unwrap_or(0.0) > spoke && s[1] == true);
            (spoke_after && speaking.last()?[1] == false).then_some(Value::Null)
        });
    }
    let log = page.eval("window.__log").unwrap();
    eprintln!("the droid said {:?}", droid_words(log.as_array().unwrap()));
    eprintln!("gesture tool calls: {:?}; page played: {}", gesture_calls(h), page.eval("window.__gestures").unwrap());
    eprintln!("GPT-Live and the brain: {}", page.eval("window.__delegation").unwrap());
    let daemon = std::fs::read_to_string(h.join("daemon.log")).unwrap_or_default();
    for name in ["wave", "nod"] {
        let by_tool = daemon.matches(&format!("gesture tool {name}")).count();
        let by_words = daemon.matches(&format!("the droid said it makes gesture {name}")).count();
        eprintln!("{name}: by the gesture tool {by_tool}, by the droid's words {by_words}");
    }
    eprintln!(
        "call up after {:.1} s; from the request to the page playing it: {}; passed in {:.1} s",
        up.as_secs_f64(),
        timings.join(", "),
        started.elapsed().as_secs_f64()
    );
    assert!(missed.is_empty(), "the page did not play {missed:?}; the droid said {:?}", droid_words(log.as_array().unwrap()));
}

/// How long a gesture asked for by voice may take to play: the voice model
/// hands it to the brain, which calls its `gesture` tool, or says it makes
/// it.
const GESTURE_WAIT_SECS: u64 = 45;

/// A wait's check: `Some` once what it waits for has happened.
type Ready<'a> = Box<dyn FnMut(&mut browser::Cdp) -> Option<Value> + 'a>;

/// Prints what the droid said after the question (`spoke`, page clock) and
/// when, the pictures the `camera` tool got (mean colour only), and when
/// GPT-Live handed the question over and heard back. Returns when the
/// droid's first word came.
fn colour_report(page: &mut browser::Cdp, h: &Path, spoke: f64) -> Option<f64> {
    let secs = |at: &Value| (at.as_f64().unwrap_or(spoke) - spoke) / 1000.0;
    let log = page.eval("window.__log").unwrap_or(Value::Null);
    let after: Vec<Value> =
        log.as_array().map_or_else(Vec::new, |l| l.iter().filter(|e| e["at"].as_f64().unwrap_or(0.0) > spoke).cloned().collect());
    let words: Vec<&Value> = after
        .iter()
        .filter(|e| matches!(e["type"].as_str(), Some("output_transcript.added" | "response.output_audio_transcript.delta")))
        .collect();
    eprintln!("the droid said {:?}", droid_words(&after));
    let timed: Vec<String> = words.iter().map(|e| format!("{:.1}s{}", secs(&e["at"]), e["text"].as_str().unwrap_or_default())).collect();
    eprintln!("its words: {}", timed.join(" "));
    let looks = page.eval("window.__looks").unwrap_or(Value::Null);
    let looks: Vec<String> =
        looks.as_array().map_or_else(Vec::new, |l| l.iter().map(|l| format!("{:.1}s {}", secs(&l["at"]), l["picture"])).collect());
    eprintln!("the pictures the tool got: {looks:?}");
    let handed = page.eval("window.__delegation").unwrap_or(Value::Null);
    let handed: Vec<String> = handed
        .as_array()
        .map_or_else(Vec::new, |d| d.iter().map(|e| format!("{:.1}s {}", secs(&e[0]), e[1].as_str().unwrap_or_default())).collect());
    eprintln!("GPT-Live and the brain: {handed:?}");
    eprintln!("camera calls {}", camera_calls(h));
    words.first().and_then(|e| e["at"].as_f64())
}

/// The droid's state and the log lines that say where the call stopped;
/// lines that could name the account are left out.
fn explain(h: &Path) -> String {
    let tail = |name: &str, keep: fn(&str) -> bool| {
        let text = std::fs::read_to_string(h.join(name)).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| keep(l) && !l.contains('@')).collect();
        lines[lines.len().saturating_sub(40)..].join(
            "
",
        )
    };
    format!(
        "droid state {}
--- daemon ---
{}
--- browser console ---
{}",
        state(h),
        tail("daemon.log", |l| l.contains("agent") || l.contains("codex")),
        tail("browser.log", |l| l.contains("CONSOLE") || l.contains("ERROR")),
    )
}

const CARD_ASK: &str = "Show me a card with the kitchen light status and a button to turn it off.";

/// The surface tools the brain called, from the daemon's log (names only).
fn surface_calls(h: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(h.join("daemon.log")).unwrap_or_default();
    log.lines()
        .filter_map(|l| l.split_once("codex note: ")?.1.split_whitespace().next())
        .filter(|n| n.ends_with("_surface"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn l3_real_codex_shows_a_card_and_its_button_works() {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    // Text only: no call, so no realtime voice is used.
    let droid = droid("off", false);
    let h = droid.path();
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &[]);
    let mut page = browser.page();
    page.open_with("", &droid.url()).unwrap();

    let ask = json!({"initialText": CARD_ASK}).to_string();
    let o = run(h, &["--no-ephemeral", "devices", "control", "agent/assistant", "assistant-session", "start-session", "--body", &ask]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));

    // The card shows, with a button.
    let buttons = "Array.from(document.querySelectorAll('#a2ui:not([hidden]) .a2ui-body button')).map((b) => b.textContent)";
    let deadline = Instant::now() + Duration::from_secs(180);
    let labels = loop {
        if let Ok(v) = page.eval(buttons)
            && v.as_array().is_some_and(|b| !b.is_empty())
        {
            break v;
        }
        assert!(Instant::now() < deadline, "no card with a button; surface tools {:?}; {}", surface_calls(h), explain(h));
        std::thread::sleep(Duration::from_millis(500));
    };
    let shown = started.elapsed();
    let text = page.eval("document.querySelector('#a2ui .a2ui-body').textContent").unwrap();
    eprintln!("the card: {text}; its buttons: {labels}");
    let o = run(h, &["--no-ephemeral", "--json", "devices", "control", "agent/assistant", "generative-ui", "get-surface", "--body", "{}"]);
    let got: Value = serde_json::from_slice(&o.stdout).unwrap();
    let components = got["response"]["body"]["components"].as_array().cloned().unwrap_or_default();
    assert!(components.iter().any(|c| c["component"] == "Button"), "{got}");
    assert_eq!(light(h), "power = on", "the light went off before the click");

    // The click: once the brain's turn is over, the "off" button.
    let deadline = Instant::now() + Duration::from_secs(120);
    while state(h) == "thinking" {
        assert!(Instant::now() < deadline, "the turn did not end; {}", explain(h));
        std::thread::sleep(Duration::from_millis(250));
    }
    let click = "(() => { const all = Array.from(document.querySelectorAll('#a2ui .a2ui-body button')); \
        const b = all.find((b) => /off/i.test(b.textContent)) || all[0]; b.click(); return b.textContent; })()";
    let clicked = page.eval(click).unwrap();
    let pressed = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(180);
    while light(h) != "power = off" {
        assert!(Instant::now() < deadline, "the light is still on after the click on {clicked}; {}", explain(h));
        std::thread::sleep(Duration::from_millis(500));
    }
    eprintln!(
        "card after {:.1} s, light off {:.1} s after the click on {clicked}; surface tools {:?}; passed in {:.1} s",
        shown.as_secs_f64(),
        pressed.elapsed().as_secs_f64(),
        surface_calls(h),
        started.elapsed().as_secs_f64()
    );
}

const GOODBYE: &str = "Goodbye now, please hang up the call.";

#[test]
fn l3_real_codex_hangs_up_on_goodbye() {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    let droid = droid(voice(), false);
    let h = droid.path();
    let bye = clip(&synthesize(h, "goodbye", GOODBYE));
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &[]);
    let mut page = browser.page();
    page.open_with(
        &[PROBE, MIC].join(
            "
",
        ),
        &droid.url(),
    )
    .unwrap();
    until(&mut page, h, Duration::from_secs(60), "the call's data channel", |p| {
        p.eval("window.__events && window.__events['(open)'] ? true : null").ok().filter(|v| v == &json!(true))
    });
    let up = started.elapsed();
    let asked = Instant::now();
    let spoke = page.eval(&format!("window.__say('{bye}').then(() => window.__said[0].at)")).unwrap().as_f64().unwrap();
    until(&mut page, h, Duration::from_secs(60), "the droid to hang up", |_| (state(h) == "idle").then_some(Value::Null));
    let hung_up = asked.elapsed();
    let log = page.eval("window.__log").unwrap();
    let said = droid_words(log.as_array().unwrap());
    let speaking = page.eval("window.__speaking").unwrap();
    let after: Vec<&Value> = speaking.as_array().unwrap().iter().filter(|s| s[0].as_f64().unwrap_or(0.0) > spoke).collect();
    let daemon = std::fs::read_to_string(h.join("daemon.log")).unwrap_or_default();
    eprintln!("the droid said {said:?}");
    eprintln!(
        "call up after {:.1} s; hung up {:.1} s after the goodbye started; passed in {:.1} s",
        up.as_secs_f64(),
        hung_up.as_secs_f64(),
        started.elapsed().as_secs_f64()
    );
    assert!(daemon.contains("codex note: end_call tool") && daemon.contains("agent: the droid hangs up"), "no end_call; {}", explain(h));
    assert!(!daemon.contains("agent: the user hung up"), "the page hung up, not the droid");
    assert!(after.iter().any(|s| s[1] == true), "the droid said no goodbye: {said:?}");
    assert_eq!(after.last().map(|s| &s[1]), Some(&json!(false)), "hung up while the droid spoke: {after:?}");
}

const DESCRIBE: &str = "Please describe a quiet beach at sunset in four full sentences.";

/// Added after [`MIC`]: the level of the droid's voice as the page plays
/// it, every 10 ms (`__level`: time, RMS of the last 10 ms), and when the
/// page's subtitles were told its voice became audible (`__audible`).
const LEVEL: &str = r#"
(() => {
  window.__level = [];
  window.__audible = [];
  const Peer = window.RTCPeerConnection;
  window.RTCPeerConnection = class extends Peer {
    constructor(...args) {
      super(...args);
      this.addEventListener("track", (e) => {
        if (e.track.kind !== "audio") return;
        const ctx = new AudioContext();
        const analyser = ctx.createAnalyser();
        analyser.fftSize = 512;
        ctx.createMediaStreamSource(e.streams[0] || new MediaStream([e.track])).connect(analyser);
        const data = new Float32Array(480);
        const tick = setInterval(() => {
          if (this.connectionState === "closed") return clearInterval(tick);
          analyser.getFloatTimeDomainData(data);
          let sum = 0;
          for (const x of data) sum += x * x;
          window.__level.push([Math.round(performance.now()), Math.sqrt(sum / data.length)]);
        }, 10);
      });
    }
  };
  let captions;
  Object.defineProperty(window, "DroidCaptions", {
    configurable: true,
    get: () => captions,
    set(v) {
      const create = v.create;
      captions = { ...v, create(...a) {
        const c = create(...a);
        const audible = c.audible;
        c.audible = () => { window.__audible.push(Math.round(performance.now())); return audible(); };
        return c;
      } };
    },
  });
})();
"#;

/// The voice is heard while its level is above this; a pause is longer
/// than this.
const VOICED: f64 = 0.015;
const PAUSE_MS: f64 = 120.0;

/// When each subtitle line of one reply showed against when its first word
/// was heard, in ms (positive: late). Its words are heard at the speaking
/// rate the reply's audio gives (its voiced time over its characters):
/// character `k` is heard once the voice has been audible for `k` times
/// that, so a pause between sentences moves the later words on. A line's
/// first word is taken to be heard where the voice first goes on after a
/// pause once that word arrived (GPT-Live's words run ahead of its voice),
/// if that is within 1.2 s: a sentence or clause most often starts there.
/// An estimate: a line that starts with no pause before it may be matched
/// to a later one, and the rate is the reply's mean. Each line: its text,
/// how late, and with no pause to time it by, how long after its words
/// arrived.
fn subtitle_timing(probe: &Value, from: f64) -> Vec<(String, f64, Option<f64>)> {
    let log = probe["log"].as_array().unwrap();
    let at = |e: &Value| e["at"].as_f64().unwrap();
    let reply: Vec<&Value> = log.iter().filter(|e| at(e) > from).collect();
    // One reply's pieces run together as the page runs them (a piece may
    // be part of a word, or a comma).
    let piece = |e: &&&Value| {
        matches!(
            e["type"].as_str(),
            Some("output_transcript.added" | "response.output_audio_transcript.delta" | "response.audio_transcript.delta")
        )
    };
    let words: String = reply.iter().filter(piece).filter_map(|e| e["text"].as_str()).collect();
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars = f64::from(u32::try_from(words.chars().count()).unwrap());
    let level: Vec<(f64, f64)> = probe["level"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v[0].as_f64().unwrap(), v[1].as_f64().unwrap()))
        .filter(|v| v.0 > from)
        .collect();
    let voiced: Vec<usize> = (0..level.len()).filter(|&i| level[i].1 > VOICED).collect();
    let (Some(&first), Some(&last)) = (voiced.first(), voiced.last()) else { panic!("the droid's voice was never heard: {probe}") };
    let (start, end) = (level[first].0, level[last].0);
    // The voiced time up to each sample.
    let mut spoken = vec![0.0; level.len()];
    for i in 1..level.len() {
        spoken[i] = spoken[i - 1] + if level[i].1 > VOICED { level[i].0 - level[i - 1].0 } else { 0.0 };
    }
    let total = spoken[last];
    let per_char = total / chars;
    let heard = |k: usize| {
        let want = f64::from(u32::try_from(k).unwrap()) * per_char;
        (first..=last).find(|&i| spoken[i] >= want).map_or(end, |i| level[i].0)
    };
    // Where the voice goes on after a pause: a line's first word is most
    // often heard there.
    let pauses: Vec<(f64, f64)> =
        voiced.windows(2).map(|w| (level[w[1]].0, level[w[1]].0 - level[w[0]].0)).filter(|p| p.1 > PAUSE_MS).collect();
    // Where each piece starts in the words (in characters), and when it arrived.
    let mut arrived: Vec<(usize, f64)> = Vec::new();
    let mut said = 0;
    for e in reply.iter().filter(piece) {
        let piece = e["text"].as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(k) = words[said..].find(&piece).map(|k| k + said).filter(|_| !piece.is_empty()) {
            said = k + piece.len();
            arrived.push((words[..k].chars().count(), at(e)));
        }
    }
    // When a line's first word was heard, and if no pause told, when it arrived.
    let line_heard = |k: usize| {
        if k == 0 {
            return (start, None);
        }
        let Some(&(_, came)) = arrived.iter().rev().find(|a| a.0 <= k) else { return (heard(k), Some(f64::NAN)) };
        pauses.iter().map(|p| p.0).find(|&o| o >= came).filter(|&o| o - came <= 1200.0).map_or((heard(k), Some(came)), |o| (o, None))
    };
    let gaps: Vec<String> = pauses.iter().map(|p| format!("{:.0}+{:.0}", p.0 - p.1 - start, p.1)).collect();
    eprintln!(
        "voice {:.0}..{:.0} ms ({:.0} ms, {total:.0} ms voiced), {chars} characters: {per_char:.1} ms a character spoken, {:.1} with pauses; pauses (at+length) {gaps:?}",
        start - from,
        end - from,
        end - start,
        (end - start) / chars
    );
    eprintln!("words: {words:?}");
    // Each piece of words as it arrived, against when it was heard.
    let mut said = 0;
    for e in reply.iter().filter(piece) {
        let text = e["text"].as_str().unwrap_or_default();
        let piece = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(k) = words[said..].find(&piece).map(|k| k + said) {
            said = k + piece.len();
            let k = words[..k].chars().count();
            eprintln!("  piece {:>6.0} ms, heard ~{:>6.0}: {:+6.0} {text:?}", at(e) - start, heard(k) - start, at(e) - heard(k));
        }
    }
    for e in reply.iter().filter(|e| e["type"].as_str().is_some_and(|t| t.starts_with("output_audio_buffer") || t == "turn.done")) {
        eprintln!("  {} {} at {:.0} ms", e["type"].as_str().unwrap(), e["role"].as_str().unwrap_or_default(), at(e) - start);
    }
    // Each line as it first showed: a line that grows word by word is one
    // line, shown with its first words.
    let mut lines: Vec<(f64, String)> = Vec::new();
    for l in probe["lines"].as_array().unwrap().iter().filter(|l| l[0].as_f64().unwrap() > from) {
        let (shown, text) = (l[0].as_f64().unwrap(), l[1].as_str().unwrap());
        match lines.last_mut() {
            _ if text.is_empty() => {}
            Some(last) if text.starts_with(last.1.as_str()) => text.clone_into(&mut last.1),
            _ => lines.push((shown, text.to_owned())),
        }
    }
    let mut out = Vec::new();
    let mut said = 0;
    for (shown, text) in lines {
        let Some(k) = words[said..].find(&text).map(|k| k + said) else {
            eprintln!("  line {:>6.0} ms not in the words: {text:?}", shown - start);
            continue;
        };
        said = k + text.len();
        let k = words[..k].chars().count();
        let (heard, came) = line_heard(k);
        let late = shown - heard;
        let by = came.map_or_else(|| "after a pause".to_owned(), |c| format!("by the rate; {:.0} ms after its words", shown - c));
        eprintln!("  line {:>6.0} ms, heard ~{:>6.0} ({by}): {late:+6.0} {text:?}", shown - start, heard - start);
        out.push((text, late, came.map(|c| shown - c)));
    }
    out
}

#[test]
fn l3_real_codex_subtitles_keep_up_with_the_voice() {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    let voice = voice();
    let droid = droid(voice, false);
    let h = droid.path();
    let ask = clip(&synthesize(h, "describe", DESCRIBE));
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &[]);
    let mut page = browser.page();
    page.open_with(&[PROBE, MIC, LEVEL].join("\n"), &droid.url()).unwrap();
    until(&mut page, h, Duration::from_secs(60), "the call's data channel", |p| {
        p.eval("window.__events && window.__events['(open)'] ? true : null").ok().filter(|v| v == &json!(true))
    });
    let spoke = page.eval(&format!("window.__say('{ask}').then((s) => window.__said[0].at + s * 1000)")).unwrap().as_f64().unwrap();

    // The reply: at least three sentences, then its end, then its voice's.
    let ended = until(&mut page, h, Duration::from_secs(90), "a reply of three sentences to end", |p| {
        let log = p.eval("window.__log").ok()?;
        let log = log.as_array()?;
        let words = droid_words(&log.iter().filter(|e| e["at"].as_f64().unwrap_or(0.0) > spoke).cloned().collect::<Vec<_>>());
        let end = log.iter().find(|e| {
            e["at"].as_f64().unwrap_or(0.0) > spoke
                && (e["type"] == "output_audio_buffer.stopped" || (e["type"] == "turn.done" && e["role"] == "assistant"))
        })?;
        (words.matches(['.', '!', '?']).count() >= 3).then(|| end["at"].clone())
    })
    .as_f64()
    .unwrap();
    until(&mut page, h, Duration::from_secs(30), "the voice to go quiet", |p| {
        let level = p.eval("window.__level").ok()?;
        let level = level.as_array()?;
        let quiet = level.iter().rev().take_while(|v| v[1].as_f64().unwrap_or(0.0) <= VOICED).count();
        (level.last()?[0].as_f64()? > ended && quiet >= 150).then_some(Value::Null)
    });
    let probe = page.eval("({ log: window.__log, level: window.__level, lines: window.__lines, audible: window.__audible })").unwrap();
    // `PORTOS_L3_PROBE_OUT`: the record (the droid's words and levels only), for a closer look.
    if let Some(out) = std::env::var_os("PORTOS_L3_PROBE_OUT") {
        std::fs::write(out, json!({ "from": spoke, "probe": probe }).to_string()).unwrap();
    }
    let timing = subtitle_timing(&probe, spoke);
    assert!(timing.len() >= 3, "fewer than three lines: {timing:?}");
    let paused: Vec<f64> = timing.iter().filter(|t| t.2.is_none()).map(|t| t.1).collect();
    let worst_late = paused.iter().copied().fold(f64::MIN, f64::max);
    let worst_early = paused.iter().copied().fold(f64::MAX, f64::min);
    let close = paused.iter().filter(|l| l.abs() <= 250.0).count();
    eprintln!(
        "lines {}: {} after a pause, {close} of them within 250 ms, latest {worst_late:+.0} ms, earliest {worst_early:+.0} ms",
        timing.len(),
        paused.len()
    );
    // The aim is 250 ms either way. Lines after a pause are within 20 ms or
    // so; the bound leaves room for one matched to the wrong pause. A
    // clause the voice runs on into has no pause to time it by: it shows a
    // second after its words at most. A line shown with its last word was
    // 2.4 to 5.4 s late.
    assert!(worst_late < 600.0 && worst_early > -600.0, "subtitles out of time with the voice: {timing:?}");
    assert!(timing.iter().filter_map(|t| t.2).all(|after| after <= 1100.0), "a line long after its words: {timing:?}");
    eprintln!("passed in {:.1} s", started.elapsed().as_secs_f64());
}
