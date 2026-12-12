// Draws a character pack's still, `assets/agents/<id>/poster.png`: a frame of
// the pack's own renderer (its real script and art) in the state the Choose
// agent window rests it in (`crates/portos-tray/assets/poses.js`), with a
// transparent background, over the art's crop (`frame.crop`) at `--scale`
// pixels to one of the art's. The window shows it, placed as the live
// character is, until the character's first frame is drawn. Then it brings the sizes and
// SHA-256s the pack's `character.json` lists, and the manifest's in
// `assets/agents/agents.json` and `NOTICE.md`, up to date.
//
//     node scripts/character_poster.mjs [--agent claudia] [--scale 2]
//
// Run it when the pack's renderer or art changes, and commit the poster.
// Needs Node 22 or later, Chrome or Edge (or CHROME set to one), and the
// pack's art from Git LFS (`git lfs pull`).

import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const AGENTS = join(REPO, "assets", "agents");
const POSTER = "poster.png";
const LFS_POINTER = "version https://git-lfs.github.com/spec/";
const TYPES = { ".js": "text/javascript", ".json": "application/json", ".png": "image/png", ".webp": "image/webp", ".jpg": "image/jpeg" };

function args() {
  const out = { agent: "claudia", scale: 2 };
  const a = process.argv.slice(2);
  for (let i = 0; i < a.length; i++) {
    if (a[i] === "--agent") out.agent = a[++i];
    else if (a[i] === "--scale") out.scale = Number(a[++i]);
    else {
      console.error("usage: node scripts/character_poster.mjs [--agent <id>] [--scale <pixels to one of the art's>]");
      process.exit(2);
    }
  }
  if (!(out.scale > 0 && out.scale <= 4)) throw new Error("--scale must be more than 0 and at most 4");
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

/** A headless browser page over the DevTools protocol. */
async function browser(profile) {
  const child = spawn(browserPath(), ["--headless=new", "--no-first-run", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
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
  const call = (method, params = {}) =>
    new Promise((ok, fail) => {
      const n = ++id;
      pending.set(n, (m) => (m.error ? fail(new Error(`${method}: ${m.error.message}`)) : ok(m.result)));
      ws.send(JSON.stringify({ id: n, method, params }));
    });
  const evaluate = async (expression) => {
    const r = await call("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails).slice(0, 400));
    return r.result.value;
  };
  return { call, evaluate, close: () => (ws.close(), child.kill()) };
}

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const ext = (path) => path.slice(path.lastIndexOf(".")).toLowerCase();
const dataUrl = (bytes, path) => `data:${TYPES[ext(path)] || "application/octet-stream"};base64,${bytes.toString("base64")}`;
const writeJson = (path, value) => writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`);

// The state the Choose agent window rests `agent` in.
function restState(agent) {
  const poses = readFileSync(join(REPO, "crates", "portos-tray", "assets", "poses.js"), "utf8");
  const window = {};
  new Function("window", poses)(window);
  return window.portosPoses?.[agent]?.state || "idle";
}

async function main() {
  const opts = args();
  const pack = join(AGENTS, opts.agent);
  const manifestPath = join(pack, "character.json");
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  const files = {};
  for (const a of manifest.assets) {
    if (a.path === POSTER) continue;
    const bytes = readFileSync(join(pack, a.path));
    if (bytes.subarray(0, LFS_POINTER.length).toString() === LFS_POINTER) throw new Error(`${a.path} is a Git LFS pointer; run \`git lfs pull\` first`);
    files[a.path] = dataUrl(bytes, a.path);
  }
  files["character.json"] = dataUrl(readFileSync(manifestPath), "character.json");
  const state = restState(opts.agent);

  const work = mkdtempSync(join(tmpdir(), "portos-character-poster-"));
  const page = await browser(join(work, "profile"));
  let png;
  try {
    await page.call("Emulation.setDeviceMetricsOverride", { width: 800, height: 600, deviceScaleFactor: 1, mobile: false });
    await page.call("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
    await page.evaluate(readFileSync(join(REPO, "crates", "portos-agent", "assets", "characters.js"), "utf8"));
    await page.evaluate(readFileSync(join(REPO, "scripts", "character_poster.js"), "utf8"));
    const url = await page.evaluate(`window.portosPoster(${JSON.stringify({ files, state, scale: opts.scale })})`);
    png = Buffer.from(url.slice(url.indexOf(",") + 1), "base64");
  } finally {
    page.close();
    await new Promise((r) => setTimeout(r, 500)); // the browser lets go of its profile
    rmSync(work, { recursive: true, force: true });
  }
  writeFileSync(join(pack, POSTER), png);

  // The pack's sizes and hashes, the poster listed after the art (so a
  // Port OS that does not know posters keeps showing the art).
  if (!manifest.assets.some((a) => a.path === POSTER)) manifest.assets.push({ path: POSTER, bytes: 0, sha256: "" });
  for (const a of manifest.assets) {
    const bytes = readFileSync(join(pack, a.path));
    a.bytes = bytes.length;
    a.sha256 = sha256(bytes);
  }
  writeJson(manifestPath, manifest);
  const manifestBytes = readFileSync(manifestPath);
  const catalogPath = join(AGENTS, "agents.json");
  const catalog = JSON.parse(readFileSync(catalogPath, "utf8"));
  const entry = catalog.agents.find((a) => a.id === opts.agent);
  const old = entry.model.sha256;
  entry.model.bytes = manifestBytes.length;
  entry.model.sha256 = sha256(manifestBytes);
  writeJson(catalogPath, catalog);
  const notice = join(AGENTS, "NOTICE.md");
  writeFileSync(notice, readFileSync(notice, "utf8").replaceAll(old, entry.model.sha256));
  console.log(`${opts.agent}: ${POSTER}, ${state}, ${png.length} bytes`);
}

main().catch((e) => {
  console.error(`character_poster: ${e.message}`);
  process.exit(1);
});
