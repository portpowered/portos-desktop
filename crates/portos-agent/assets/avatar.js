// The droid's page: shows the character (Echo's VRM runtime, or glowing eyes
// when there is no model), follows the worker's state over SSE, and carries
// the voice call over WebRTC. Plain ES2020, no build step.
"use strict";
(() => {
  const token = new URLSearchParams(location.search).get("t") || "";
  const url = (path) => `${path}?t=${encodeURIComponent(token)}`;
  const post = (path, body, type) =>
    fetch(url(path), {
      method: "POST",
      body: body === undefined ? "" : body,
      headers: type ? { "Content-Type": type } : {},
      cache: "no-store",
    }).catch(() => undefined);

  const stage = document.getElementById("stage");
  const eyes = stage.querySelector(".eyes");
  const bubble = document.getElementById("bubble");
  const login = document.getElementById("login");
  const voice = document.getElementById("voice");

  // Our states as Echo's pack state names (packs/player.ts stateName; the VRM
  // runtime maps them to poses in vrm/pose.ts). "setup" is Echo's link-code
  // state: an idle pose while the sign-in code shows.
  const PACK_STATE = {
    setup: "setup",
    idle: "idle",
    listening: "listening",
    thinking: "thinking",
    speaking: "speaking",
    error: "error",
  };

  // ---- Character ----------------------------------------------------------

  let state = "idle";
  let character; // the VRM character once its first frame is drawn
  let mounting; // the VRM character while it loads

  // Fallback eyes blink at random intervals.
  (function blink() {
    eyes.classList.add("blink");
    setTimeout(() => eyes.classList.remove("blink"), 120);
    setTimeout(blink, 2500 + Math.random() * 4000);
  })();

  function setState(name) {
    state = PACK_STATE[name] ? name : "idle";
    document.body.dataset.state = state;
    try {
      (character || mounting)?.state(PACK_STATE[state]);
    } catch {
      /* the eyes still show the state */
    }
  }

  let shape; // the mouth shape last sent to the character
  function setMouth(next, level) {
    stage.style.setProperty("--level", level.toFixed(3));
    if (next === shape) return;
    shape = next;
    try {
      character?.mouth(next);
    } catch {
      /* a mouth that fails leaves the rest */
    }
  }

  function showEyes(reason) {
    if (reason) console.warn("droid: VRM unavailable:", reason);
    const failed = character || mounting;
    character = mounting = undefined;
    document.body.classList.remove("vrm");
    try {
      failed?.dispose();
    } catch {
      /* already gone */
    }
  }

  function loadScript(src) {
    return new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = src;
      script.onload = resolve;
      script.onerror = () => reject(new Error("vrm.js"));
      document.head.appendChild(script);
    });
  }

  // The VRM character, when a model is configured; the eyes stay until its
  // first frame is drawn, and come back if WebGL or the model fails.
  async function mountVrm() {
    try {
      const head = await fetch(url("/v1/model.vrm"), { method: "HEAD", cache: "no-store" });
      if (!head.ok) return; // no model: the eyes are the droid
      await loadScript(url("/vrm.js"));
      if (!window.echoVrm) return showEyes("no runtime");
      // `failed` may run inside mount() itself (no WebGL), before `pending` is set.
      let pending;
      let dead = false;
      pending = window.echoVrm.mount({
        stage,
        model: url("/v1/model.vrm"),
        emote: (name) => url(`/v1/emotes/${encodeURIComponent(name)}`),
        seed: (Math.random() * 1e9) | 0,
        ready: () => {
          if (dead || mounting !== pending) return;
          character = pending;
          mounting = undefined;
          document.body.classList.add("vrm");
          character.mouth(shape);
        },
        failed: (reason) => {
          dead = true;
          if (pending && (mounting === pending || character === pending)) showEyes(reason);
        },
      });
      if (dead) {
        mounting = pending;
        return showEyes("webgl");
      }
      mounting = pending;
      pending.state(PACK_STATE[state]);
    } catch (err) {
      showEyes(String(err && err.message ? err.message : err));
    }
  }

  stage.addEventListener("click", () => post("/v1/wake"));

  // ---- Caption and sign-in -------------------------------------------------

  let caption = null; // the worker's caption
  let notice = null; // a local message, e.g. a blocked microphone
  let noticeTimer = 0;

  function renderCaption() {
    const text = notice || caption;
    if (text) bubble.textContent = text;
    bubble.classList.toggle("shown", !!text);
  }

  function showNotice(text) {
    notice = text;
    clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => {
      notice = null;
      renderCaption();
    }, 6000);
    renderCaption();
  }

  function renderLogin(info) {
    const on = !!(info && info.url);
    login.hidden = !on;
    document.body.classList.toggle("login", on);
    if (!on) return;
    document.getElementById("login-url").textContent = info.url;
    document.getElementById("login-code").textContent = info.code || "";
  }

  // ---- Voice call ------------------------------------------------------------

  // Mouth thresholds on the remote voice's RMS (0..1), and the hysteresis for
  // telling the worker the droid is audible.
  const HALF_AT = 0.02;
  const OPEN_AT = 0.07;
  const SPEAK_AT = 0.015;
  const SPEAK_ON_MS = 120;
  const SPEAK_OFF_MS = 600;

  let call = null; // the one call, from its first step to teardown
  let refused = null; // a session whose call failed: no retry for it

  function iceGathered(pc, ms) {
    if (pc.iceGatheringState === "complete") return Promise.resolve();
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        pc.removeEventListener("icegatheringstatechange", check);
        resolve();
      };
      const check = () => pc.iceGatheringState === "complete" && done();
      const timer = setTimeout(done, ms);
      pc.addEventListener("icegatheringstatechange", check);
    });
  }

  async function startCall(session) {
    const c = { session, closed: false, mic: null, pc: null, audio: null, raf: 0, speaking: false, since: 0 };
    call = c;
    try {
      try {
        c.mic = await navigator.mediaDevices.getUserMedia({
          audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
        });
      } catch (err) {
        showNotice("Microphone blocked");
        throw err;
      }
      // The worker ended the session while the user was asked for the mic.
      if (c.closed) return c.mic.getTracks().forEach((t) => t.stop());
      const pc = new RTCPeerConnection();
      c.pc = pc;
      pc.ontrack = (e) => hear(c, e.streams[0] || new MediaStream([e.track]));
      pc.onconnectionstatechange = () => {
        if (pc.connectionState === "failed" || pc.connectionState === "closed") endCall(c, true);
      };
      for (const track of c.mic.getAudioTracks()) pc.addTrack(track, c.mic);
      pc.createDataChannel("oai-events");
      await pc.setLocalDescription(await pc.createOffer());
      await iceGathered(pc, 2000);
      if (c.closed) return;
      const res = await fetch(url("/v1/call"), {
        method: "POST",
        headers: { "Content-Type": "application/sdp" },
        body: pc.localDescription.sdp,
        cache: "no-store",
      });
      const text = await res.text();
      if (!res.ok) throw new Error(`call ${res.status}: ${text}`);
      if (c.closed) return;
      await pc.setRemoteDescription({ type: "answer", sdp: text });
    } catch (err) {
      console.warn("droid: call failed:", err);
      if (!c.closed) refused = session;
      endCall(c, true);
    }
  }

  // Close a call. `report` tells the worker the call ended on our side; a
  // call the worker ended (idle, no session) is closed silently.
  function endCall(c, report) {
    if (!c || c.closed) return;
    c.closed = true;
    if (call === c) call = null;
    cancelAnimationFrame(c.raf);
    try {
      c.mic?.getTracks().forEach((t) => t.stop());
      c.pc?.close();
      c.audio?.close();
    } catch {
      /* teardown is best effort */
    }
    voice.srcObject = null;
    setMouth(undefined, 0);
    if (report) post("/v1/ended");
  }

  // Play the droid's voice and drive the mouth and the speaking flag from it.
  function hear(c, stream) {
    if (c.closed || c.audio) return;
    voice.srcObject = stream;
    voice.play().catch(() => undefined);
    try {
      const Ctx = window.AudioContext || window.webkitAudioContext;
      const audio = new Ctx();
      c.audio = audio;
      audio.resume().catch(() => undefined);
      const analyser = audio.createAnalyser();
      analyser.fftSize = 1024;
      // Not connected to the destination: the <audio> element plays it.
      audio.createMediaStreamSource(stream).connect(analyser);
      const data = new Float32Array(analyser.fftSize);
      let smooth = 0;
      const frame = (now) => {
        if (c.closed) return;
        c.raf = requestAnimationFrame(frame);
        analyser.getFloatTimeDomainData(data);
        let sum = 0;
        for (let i = 0; i < data.length; i++) sum += data[i] * data[i];
        const rms = Math.sqrt(sum / data.length);
        // Fast attack, slower release, so the mouth does not flutter.
        smooth = rms > smooth ? rms : smooth * 0.8 + rms * 0.2;
        const next = smooth < HALF_AT ? "closed" : smooth < OPEN_AT ? "half" : "open";
        setMouth(next, Math.min(1, smooth / (OPEN_AT * 2)));
        speaking(c, rms >= SPEAK_AT, now);
      };
      c.raf = requestAnimationFrame(frame);
    } catch (err) {
      console.warn("droid: no voice analyser:", err);
    }
  }

  // Hysteresis: on after SPEAK_ON_MS above the threshold, off after
  // SPEAK_OFF_MS below it.
  function speaking(c, loud, now) {
    if (loud === c.speaking) {
      c.since = 0;
      return;
    }
    if (!c.since) c.since = now;
    if (now - c.since < (loud ? SPEAK_ON_MS : SPEAK_OFF_MS)) return;
    c.speaking = loud;
    c.since = 0;
    post("/v1/speaking", loud ? "1" : "0", "text/plain");
  }

  // ---- Replies to other agents ----------------------------------------------

  // The reply to a session another agent started ("your code just
  // finished"): bring the window forward (the native window listens for
  // "show"; a browser tab has no window.ipc) and, when aloud, say it with the
  // system's own voice, no network.
  let said = 0; // the last reply said, by id
  function say(s) {
    if (!s || typeof s.id !== "number" || s.id <= said) return;
    said = s.id;
    try {
      window.ipc?.postMessage("show");
    } catch {
      /* no native window */
    }
    if (!s.aloud || !("speechSynthesis" in window) || call) return;
    const u = new SpeechSynthesisUtterance(String(s.text || ""));
    let open = false;
    u.onstart = () => post("/v1/speaking", "1", "text/plain");
    u.onboundary = () => {
      open = !open;
      setMouth(open ? "open" : "half", open ? 0.5 : 0.2);
    };
    u.onend = u.onerror = () => {
      setMouth("closed", 0);
      post("/v1/speaking", "0", "text/plain");
    };
    speechSynthesis.cancel();
    speechSynthesis.speak(u);
  }

  // ---- Coming forward ---------------------------------------------------------

  // `show-avatar` (the tray's click): a new number each time; the native
  // window listens for "show" and comes forward, even if minimized.
  let shown = 0;
  function show(n) {
    if (typeof n !== "number" || n <= shown) return;
    shown = n;
    try {
      window.ipc?.postMessage("show");
    } catch {
      /* no native window */
    }
  }

  // ---- Events from the worker ----------------------------------------------

  function apply(frame) {
    show(frame.show);
    say(frame.say);
    setState(frame.state);
    caption = typeof frame.caption === "string" && frame.caption ? frame.caption : null;
    renderCaption();
    renderLogin(frame.login);
    const session = frame.session || null;
    // The worker ended the session (or moved to another): close quietly.
    if (call && (frame.state === "idle" || !session || session !== call.session)) endCall(call, false);
    if (!session) refused = null;
    if (frame.voice === true && frame.state === "listening" && session && !call && refused !== session) {
      startCall(session);
    }
  }

  let backoff = 1000;
  function listen() {
    const events = new EventSource(url("/v1/events"));
    events.onopen = () => {
      backoff = 1000;
    };
    events.onmessage = (e) => {
      try {
        apply(JSON.parse(e.data));
      } catch (err) {
        console.warn("droid: bad frame:", err);
      }
    };
    // EventSource retries network errors itself; a refused stream is closed
    // for good, so reopen it with a backoff.
    events.onerror = () => {
      if (events.readyState !== EventSource.CLOSED) return;
      setTimeout(listen, backoff);
      backoff = Math.min(backoff * 2, 30000);
    };
  }

  setState("idle");
  mountVrm();
  listen();
})();
