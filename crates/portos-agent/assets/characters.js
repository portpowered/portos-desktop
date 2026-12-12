// Character packs, on the droid's page and the setup page: reads a pack's
// manifest (character.json, format 1), loads its renderer and drives it
// with the droid's states, mouth and gestures through the manifest's maps.
// Nothing here knows a particular character. A "script" pack's entry calls
// `window.portosCharacter.define({interface: 1, mount})`; mount(options)
// returns the character (docs/reference/character-pack.md):
//   setState(animation, {via}), setMouth(level), gesture(animation | null),
//   resize(), setReducedMotion(on), destroy()
// `load()` returns a handle shaped like the VRM runtime's (state, mouth,
// emotion, dispose) plus level(), so the pages drive either the same way.
// Plain ES2020, no build step.
"use strict";
(() => {
  const FORMAT = 1;
  const INTERFACE = 1;
  const KINDS = ["script"]; // "layered" and "live2d" are reserved
  // Our pack state names (the VRM runtime's) as the manifest's droid states.
  const STATE = { sleeping: "asleep", setup: "setup", idle: "idle", listening: "listening", thinking: "thinking", speaking: "speaking", error: "error" };

  let defining = null; // the entry script being loaded waits for define()
  window.portosCharacter = {
    define(definition) {
      const d = defining;
      defining = null;
      if (d) d(definition);
    },
  };

  function loadEntry(src) {
    return new Promise((resolve, reject) => {
      if (defining) return reject(new Error("another character is loading"));
      defining = resolve;
      const script = document.createElement("script");
      script.src = src;
      script.onload = () => {
        if (defining === resolve) {
          defining = null;
          reject(new Error("the pack's entry did not define a character"));
        }
      };
      script.onerror = () => {
        if (defining === resolve) defining = null;
        reject(new Error("the pack's entry did not load"));
      };
      document.head.appendChild(script);
    });
  }

  // Checks what the page needs of a manifest; the full rules are checked
  // (with the files' hashes) before a pack is installed or served.
  function check(m) {
    if (!m || typeof m !== "object") throw new Error("character.json is not an object");
    if (m.format !== FORMAT) throw new Error(`character pack format ${m.format} is not ${FORMAT}`);
    if (!KINDS.includes(m.kind)) throw new Error(`character pack kind ${JSON.stringify(m.kind)} is not supported`);
    if (typeof m.entry !== "string" || !m.entry.endsWith(".js")) throw new Error("character pack has no script entry");
    if (!m.states || typeof m.states.idle !== "string") throw new Error("character pack maps no idle state");
    return m;
  }

  const reduceQuery = window.matchMedia ? window.matchMedia("(prefers-reduced-motion: reduce)") : null;

  // Loads the pack whose files `file(path)` gives URLs for, into `stage`.
  // `ready()` runs once its first frame is drawn; `failed(reason)` when it
  // cannot run (then the page shows its fallback). Rejects when the pack
  // cannot load at all.
  async function load({ stage, file, ready, failed, cpu }) {
    const response = await fetch(file("character.json"), { cache: "no-store" });
    if (!response.ok) throw new Error(`character.json: ${response.status}`);
    const manifest = check(await response.json());
    const definition = await loadEntry(file(manifest.entry));
    if (!definition || definition.interface !== INTERFACE || typeof definition.mount !== "function") {
      throw new Error(`the pack's entry is not character interface ${INTERFACE}`);
    }
    const states = manifest.states;
    const gestures = manifest.gestures || {};
    let dead = false;
    let last = null; // the droid state last shown
    const fail = (reason) => {
      if (dead) return;
      dead = true;
      if (reduceQuery) reduceQuery.removeEventListener?.("change", onReduce);
      failed?.(String(reason || "failed"));
    };
    const character = definition.mount({
      stage,
      manifest,
      asset: (path) => file(path),
      reducedMotion: !!reduceQuery?.matches,
      cpu: !!cpu,
      ready: () => {
        if (!dead) ready?.();
      },
      failed: fail,
    });
    if (!character || typeof character.setState !== "function") throw new Error("the pack's mount returned no character");
    const guard = (f) => {
      if (dead) return undefined;
      try {
        return f();
      } catch (err) {
        fail(err && err.message ? err.message : err);
        return undefined;
      }
    };
    function onReduce() {
      guard(() => character.setReducedMotion?.(!!reduceQuery.matches));
    }
    reduceQuery?.addEventListener?.("change", onReduce);
    const onResize = () => guard(() => character.resize?.());
    window.addEventListener("resize", onResize);

    return {
      manifest,
      // A droid state (or the VRM runtime's name for one): its animation,
      // through `waking` when it leaves sleep for anything but speaking.
      state(name) {
        const droid = STATE[name] || name;
        const animation = states[droid] || states.idle;
        const via = last === "asleep" && droid !== "asleep" && droid !== "speaking" ? states.waking : undefined;
        last = droid;
        guard(() => character.setState(animation, via ? { via } : undefined));
      },
      mouth() {
        /* the level drives the mouth */
      },
      // How open the mouth is, 0 to 1, as often as the voice is measured.
      level(n) {
        guard(() => character.setMouth(Math.min(1, Math.max(0, Number(n) || 0))));
      },
      // A gesture by the droid's name; one the pack does not map stops the
      // one playing and shows nothing. `undefined` ends it.
      emotion(name) {
        const animation = name ? gestures[name] : null;
        guard(() => character.gesture(animation || null));
      },
      inspect: () => guard(() => character.inspect?.()),
      dispose() {
        dead = true;
        reduceQuery?.removeEventListener?.("change", onReduce);
        window.removeEventListener("resize", onResize);
        try {
          character.destroy?.();
        } catch {
          /* already gone */
        }
      },
    };
  }

  window.portosCharacters = { load, FORMAT, INTERFACE };
})();
