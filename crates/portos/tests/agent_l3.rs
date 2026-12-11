//! L3, opt-in (`PORTOS_L3_CODEX=1`): the droid with the real Codex and real
//! audio. A daemon runs the mock light and the droid (`voice = "live"`, or
//! `realtime` with `PORTOS_L3_VOICE=realtime`; the camera with
//! `PORTOS_L3_CAMERA=1`; no window). The avatar page runs in headless Chrome or Edge, whose fake
//! microphone plays a WAV of "turn off the kitchen light"; the call goes to
//! Codex's realtime voice, and the light must go off. The droid's spoken
//! reply must show as a subtitle on the page.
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
    let raw = dir.join("speech-raw.wav");
    let out = dir.join("speech.wav");
    let status = if cfg!(windows) {
        let script = format!(
            "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
             $f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(48000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono); \
             $s.SetOutputToWaveFile('{}', $f); $s.Speak('{SAID}'); $s.Dispose()",
            raw.display()
        );
        Command::new("powershell").args(["-NoProfile", "-Command", &script]).status()
    } else {
        Command::new("say").args(["-o"]).arg(&raw).args(["--data-format=LEI16@48000", SAID]).status()
    };
    assert!(status.is_ok_and(|s| s.success()) && raw.is_file(), "cannot synthesize speech; set PORTOS_L3_WAV");
    pad_with_silence(&raw, &out, Duration::from_secs(10));
    out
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

#[test]
fn l3_real_codex_hears_and_turns_off_the_light() {
    if std::env::var("PORTOS_L3_CODEX").as_deref() != Ok("1") {
        eprintln!("skipped: set PORTOS_L3_CODEX=1 to talk to the real Codex");
        return;
    }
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
    // `PORTOS_L3_VOICE=realtime`: the Realtime API (needs the patched Codex) rather than GPT-Live.
    // `PORTOS_L3_CAMERA=1`: the browser's fake camera too (on `realtime` only; GPT-Live takes no images).
    let voice = if std::env::var("PORTOS_L3_VOICE").as_deref() == Ok("realtime") { "realtime" } else { "live" };
    let camera = std::env::var("PORTOS_L3_CAMERA").as_deref() == Ok("1");
    let body = format!(
        "schema_version = 1\n[instance]\nid = \"agent\"\nplugin = \"agent\"\nversion = \"0.1.0\"\n[config]\navatar = \"none\"\n\
         voice = \"{voice}\"\nwake_engine = \"off\"\nsession_idle_seconds = 120\ncamera = {camera}\ncodex_path = {}\nportos_path = {}\n",
        q(&codex()),
        q(Path::new(PORTOS)),
    );
    std::fs::write(th.home.instances_dir().join("agent.toml"), body).unwrap();

    let log = h.join("daemon.log");
    let _daemon = Kill(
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

    let url = std::fs::read_to_string(th.home.instance_data_dir("agent").join("avatar-url")).unwrap();
    let wav = speech(h);
    let exe = browser::find().expect("no Chrome or Edge; set PORTOS_TEST_BROWSER");
    let extra: Vec<OsString> = vec![format!("--use-file-for-fake-audio-capture={}", wav.display()).into(), "--v=1".into()];
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &extra);
    let mut page = browser.page();
    page.open_with(PROBE, url.trim()).unwrap();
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
