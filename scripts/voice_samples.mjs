// Records the setup page's voice samples: each agent's lines in
// `assets/agents/agents.json`, spoken in that agent's voice by the same
// GPT-Live (realtime v3) call the droid makes, and saves them as
// `assets/agents/<id>/line-<n>.webm` (Opus, mono).
//
//     node scripts/voice_samples.mjs [--only <agent id>] [--codex <codex>]
//
// Needs Node 22 or later, Codex (`codex` on PATH, 0.171 or later), Chrome or
// Edge, and ffmpeg on PATH; and a Codex signed in to ChatGPT. It talks to
// OpenAI through Codex, as the droid does: run it only when the lines or the
// voices change, and commit the clips.
//
// Your Codex sign-in (`$CODEX_HOME/auth.json`, by default
// `~/.codex/auth.json`) is copied into a temporary Codex home that is deleted
// at the end; nothing else of yours is read, and the account is never
// printed. Each line is checked against the call's transcript and recorded
// again (up to three times) when the voice said something else.

import { spawn, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const AGENTS = join(REPO, "assets", "agents");
const TRIES = 3;
const PROMPT =
  "You are a voice actor recording lines for a product's setup screen. Each time you are given a line, " +
  "say exactly that line, word for word, warmly and naturally. Do not add, change, answer or comment on anything.";
const ASK = (line) => `Please say exactly this line out loud, word for word, and nothing else: "${line}"`;

function args() {
  const out = { only: null, codex: "codex" };
  const a = process.argv.slice(2);
  for (let i = 0; i < a.length; i++) {
    if (a[i] === "--only") out.only = a[++i];
    else if (a[i] === "--codex") out.codex = a[++i];
    else {
      console.error("usage: node scripts/voice_samples.mjs [--only <agent id>] [--codex <codex>]");
      process.exit(2);
    }
  }
  return out;
}

function browserPath() {
  const candidates = process.env.CHROME
    ? [process.env.CHROME]
    : process.platform === "win32"
      ? ["C:/Program Files/Google/Chrome/Application/chrome.exe", "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe"]
      : process.platform === "darwin"
        ? ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"]
        : ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser"];
  const found = candidates.find((p) => existsSync(p));
  if (!found) throw new Error("no Chrome or Edge found; set CHROME to its path");
  return found;
}

const words = (text) => text.toLowerCase().replace(/[^a-z0-9' ]+/g, " ").split(/\s+/).filter(Boolean).join(" ");

/** `codex app-server` over stdio: requests, and a stream of notifications. */
class Codex {
  constructor(program, home) {
    // On Windows `codex` is a .cmd shim, which only a shell runs.
    const shell = process.platform === "win32";
    this.child = spawn(shell ? `"${program}" app-server` : program, shell ? [] : ["app-server"], {
      env: { ...process.env, CODEX_HOME: home },
      stdio: ["pipe", "pipe", "ignore"],
      shell,
    });
    this.next = 1;
    this.pending = new Map();
    this.listeners = new Set();
    createInterface({ input: this.child.stdout }).on("line", (line) => {
      let m;
      try {
        m = JSON.parse(line);
      } catch {
        return;
      }
      if (m.id != null && this.pending.has(m.id) && (m.result !== undefined || m.error)) {
        const { ok, fail } = this.pending.get(m.id);
        this.pending.delete(m.id);
        m.error ? fail(new Error(`${m.error.code}: ${m.error.message}`)) : ok(m.result);
      } else if (m.method) {
        for (const l of this.listeners) l(m);
      }
    });
  }
  request(method, params) {
    return new Promise((ok, fail) => {
      const id = this.next++;
      this.pending.set(id, { ok, fail });
      this.child.stdin.write(JSON.stringify({ id, method, params }) + "\n");
    });
  }
  notify(method, params) {
    this.child.stdin.write(JSON.stringify({ method, params }) + "\n");
  }
  /** The first notification `pick` accepts, within `ms`. */
  when(pick, ms) {
    return new Promise((ok, fail) => {
      const listener = (m) => {
        if (pick(m)) {
          clearTimeout(timer);
          this.listeners.delete(listener);
          ok(m);
        }
      };
      const timer = setTimeout(() => {
        this.listeners.delete(listener);
        fail(new Error("Codex did not answer in time"));
      }, ms);
      this.listeners.add(listener);
    });
  }
}

/** A headless browser page over the DevTools protocol. */
async function browser(profile) {
  const child = spawn(browserPath(), ["--headless=new", "--no-first-run", "--autoplay-policy=no-user-gesture-required", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
  const portFile = join(profile, "DevToolsActivePort");
  const deadline = Date.now() + 20000;
  while (!existsSync(portFile) || !readFileSync(portFile, "utf8").includes("\n")) {
    if (Date.now() > deadline) throw new Error("the browser did not start");
    await new Promise((r) => setTimeout(r, 100));
  }
  const port = readFileSync(portFile, "utf8").split("\n")[0].trim();
  const page = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()).find((t) => t.type === "page");
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r, j) => {
    ws.onopen = r;
    ws.onerror = j;
  });
  let id = 0;
  const pending = new Map();
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.id && pending.has(m.id)) {
      pending.get(m.id)(m);
      pending.delete(m.id);
    }
  };
  const evaluate = (expression) =>
    new Promise((ok, fail) => {
      const n = ++id;
      pending.set(n, (m) => {
        const r = m.result;
        if (!r || r.exceptionDetails) fail(new Error(JSON.stringify(r?.exceptionDetails ?? m.error).slice(0, 300)));
        else ok(r.result.value);
      });
      ws.send(JSON.stringify({ id: n, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
    });
  return { evaluate, close: () => (ws.close(), child.kill()) };
}

// In the page: a peer connection that sends silence and records what comes back.
const OFFER = `(async () => {
  window.pc?.close();
  const pc = (window.pc = new RTCPeerConnection());
  const ctx = (window.ctx ??= new AudioContext());
  const dest = ctx.createMediaStreamDestination();
  const quiet = ctx.createGain();
  quiet.gain.value = 0;
  const tone = ctx.createOscillator();
  tone.connect(quiet).connect(dest);
  tone.start();
  pc.addTrack(dest.stream.getAudioTracks()[0], dest.stream);
  window.dc = pc.createDataChannel("oai-events");
  window.chunks = [];
  window.level = 0;
  pc.ontrack = (e) => {
    const stream = new MediaStream([e.track]);
    const sink = new Audio();
    sink.srcObject = stream;
    sink.muted = true;
    sink.play().catch(() => {});
    window.rec = new MediaRecorder(stream, { mimeType: "audio/webm;codecs=opus" });
    window.rec.ondataavailable = (ev) => window.chunks.push(ev.data);
    window.rec.start(250);
    const meter = ctx.createAnalyser();
    meter.fftSize = 2048;
    ctx.createMediaStreamSource(stream).connect(meter);
    const buf = new Float32Array(2048);
    setInterval(() => {
      meter.getFloatTimeDomainData(buf);
      let s = 0;
      for (const v of buf) s += v * v;
      window.level = Math.sqrt(s / buf.length);
    }, 50);
  };
  await pc.setLocalDescription(await pc.createOffer());
  await new Promise((r) => {
    if (pc.iceGatheringState === "complete") return r();
    pc.onicegatheringstatechange = () => pc.iceGatheringState === "complete" && r();
    setTimeout(r, 3000);
  });
  return pc.localDescription.sdp;
})()`;

const QUIET = `new Promise((r) => {
  let quietSince = Date.now();
  const t = setInterval(() => {
    if (window.level > 0.01) quietSince = Date.now();
    if (Date.now() - quietSince > 1200) { clearInterval(t); r(true); }
  }, 50);
  setTimeout(() => { clearInterval(t); r(false); }, 15000);
})`;

const SAVE = `new Promise((r) => {
  window.rec.onstop = async () => {
    const bytes = new Uint8Array(await new Blob(window.chunks).arrayBuffer());
    let s = "";
    for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    r(btoa(s));
  };
  window.rec.stop();
})`;

/** One line in `voice`: the recorded WebM's bytes and what the voice said. */
async function record(codex, page, voice, line) {
  const thread = (await codex.request("thread/start", { ephemeral: true })).thread.id;
  const offer = await page.evaluate(OFFER);
  const answer = codex.when((m) => m.method === "thread/realtime/sdp" && m.params.threadId === thread, 30000);
  await codex.request("thread/realtime/start", {
    threadId: thread,
    outputModality: "audio",
    transport: { type: "webrtc", sdp: offer },
    version: "v3",
    voice,
    prompt: PROMPT,
    includeStartupContext: false,
    clientManagedHandoffs: true,
  });
  const sdp = (await answer).params.sdp;
  await page.evaluate(`window.pc.setRemoteDescription({ type: "answer", sdp: ${JSON.stringify(sdp)} }).then(() => true)`);
  await page.evaluate(`new Promise((r) => { const t = setInterval(() => window.dc.readyState === "open" && (clearInterval(t), r(true)), 100); setTimeout(() => r(false), 10000); })`);
  const said = codex.when((m) => m.method === "thread/realtime/transcript/done" && m.params.threadId === thread, 30000);
  await codex.request("thread/realtime/appendText", { threadId: thread, text: ASK(line) });
  const transcript = (await said).params.text ?? "";
  await page.evaluate(QUIET);
  const webm = Buffer.from(await page.evaluate(SAVE), "base64");
  await codex.request("thread/realtime/stop", { threadId: thread }).catch(() => {});
  return { webm, transcript: transcript.trim() };
}

/** Trims the silence at both ends and encodes small mono Opus. */
function encode(raw, out) {
  const r = spawnSync(
    "ffmpeg",
    ["-v", "error", "-y", "-i", raw, "-af",
      "silenceremove=start_periods=1:start_threshold=-45dB:start_silence=0.08,areverse,silenceremove=start_periods=1:start_threshold=-45dB:start_silence=0.25,areverse",
      "-ac", "1", "-c:a", "libopus", "-b:a", "32k", "-map_metadata", "-1", "-fflags", "+bitexact", out],
    { stdio: "inherit" },
  );
  if (r.status !== 0) throw new Error(`ffmpeg failed on ${raw}`);
}

async function main() {
  const opts = args();
  const catalog = JSON.parse(readFileSync(join(AGENTS, "agents.json"), "utf8"));
  const agents = catalog.agents.filter((a) => !opts.only || a.id === opts.only);
  if (agents.length === 0) throw new Error(`no agent ${opts.only}`);

  const work = mkdtempSync(join(tmpdir(), "portos-voice-samples-"));
  const codexHome = join(work, "codex");
  mkdirSync(codexHome);
  const auth = join(process.env.CODEX_HOME || join(homedir(), ".codex"), "auth.json");
  if (!existsSync(auth)) throw new Error("Codex is not signed in: run `codex login` first");
  copyFileSync(auth, join(codexHome, "auth.json"));

  const codex = new Codex(opts.codex, codexHome);
  const page = await browser(join(work, "profile"));
  try {
    await codex.request("initialize", { clientInfo: { name: "portos-voice-samples", title: "Port OS voice samples", version: "1" }, capabilities: { experimentalApi: true } });
    codex.notify("initialized", {});
    for (const agent of agents) {
      for (const [i, line] of agent.lines.entries()) {
        const out = join(AGENTS, agent.id, `line-${i + 1}.webm`);
        mkdirSync(dirname(out), { recursive: true });
        let done = false;
        for (let attempt = 1; attempt <= TRIES && !done; attempt++) {
          const { webm, transcript } = await record(codex, page, agent.voice, line);
          if (words(transcript) !== words(line)) {
            console.log(`${agent.id} ${i + 1}: said "${transcript}", again (${attempt}/${TRIES})`);
            continue;
          }
          const raw = join(work, `${agent.id}-${i + 1}.webm`);
          writeFileSync(raw, webm);
          encode(raw, out);
          console.log(`${agent.id} ${i + 1}: ${agent.voice}: "${line}"`);
          done = true;
        }
        if (!done) throw new Error(`${agent.id} ${i + 1}: the voice did not say the line`);
      }
    }
  } finally {
    page.close();
    codex.child.kill();
    await new Promise((r) => setTimeout(r, 1000));
    rmSync(work, { recursive: true, force: true });
  }
}

main().catch((e) => {
  console.error(`voice_samples: ${e.message}`);
  process.exit(1);
});
