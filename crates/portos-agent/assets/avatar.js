// The droid's page: shows the character (Echo's VRM runtime, or glowing eyes
// when there is no model), follows the worker's state over SSE, and carries
// the voice call over WebRTC. During a call it reads the realtime events on
// the `oai-events` data channel: the droid's transcript becomes subtitles
// (captions.js), and when the server cuts the droid off because the user
// talked over it (barge-in), its mouth closes and the rest of the cut reply
// is dropped. Both the Realtime API's events (`voice = "realtime"`) and
// GPT-Live's (`voice = "live"`) are read. With the `camera` setting the call
// also opens the camera: the brain's `camera` tool asks for what it sees
// now (a `look` event; the page posts a JPEG back), and on a Realtime API
// call the page also shows the model a frame each time the user starts
// speaking. The brain's `gesture` tool has the character play a gesture (a
// `gesture` event): the VRM runtime plays the emote of that name, which it
// fetches from /v1/emotes/<name>, or the eyes play a CSS animation of it.
// `body[data-gesture]` names the gesture playing, and `data-gestures`
// counts those played (for tests and the curious).
// Plain ES2020, no build step.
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
  const subtitle = document.getElementById("subtitle");
  const captions = window.DroidCaptions.create();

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

  // ---- Gestures ----------------------------------------------------------------

  const GESTURE_NAME = /^[a-z][a-z0-9_]{0,31}$/; // as the runtime's emote names
  let gestureTimer = 0;
  let gestures = 0; // gestures played
  // Plays gesture `name` for `ms` (one pass), then lets the character go
  // back to its state. A new gesture replaces the one playing.
  function gesture(name, ms) {
    if (typeof name !== "string" || !GESTURE_NAME.test(name)) return;
    ms = Math.min(Math.max(Number(ms) || 1500, 300), 8000);
    clearTimeout(gestureTimer);
    // Restart the eyes' animation even for the same gesture twice.
    delete document.body.dataset.gesture;
    void eyes.offsetWidth;
    eyes.style.setProperty("--gesture-ms", `${ms}ms`);
    document.body.dataset.gesture = name;
    document.body.dataset.gestures = String(++gestures);
    try {
      (character || mounting)?.emotion(name);
    } catch {
      /* the eyes still play it */
    }
    gestureTimer = setTimeout(() => {
      delete document.body.dataset.gesture;
      try {
        (character || mounting)?.emotion(undefined);
      } catch {
        /* nothing to stop */
      }
    }, ms);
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
  let captionSpoken = false; // it is the call's transcript of the droid's voice
  let notice = null; // a local message, e.g. a blocked microphone
  let noticeTimer = 0;

  function renderCaption() {
    // During a call whose events carry the droid's words, the subtitles show
    // them in time with its voice; the worker's transcript caption would
    // repeat them. Any other caption (a text reply, an error) shows.
    const text = notice || (call && call.captioned && captionSpoken ? null : caption);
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
  const SPEAKING_AGAIN_MS = 30000;

  let call = null; // the one call, from its first step to teardown
  let refused = null; // a session whose call failed: no retry for it
  let camera = false; // the `camera` setting, from the worker's frame
  let cameraStills = false; // also frames on the data channel (Realtime API)

  // A camera frame for the model: at most this often, this large, as JPEG
  // of this quality; smaller and lower only to fit the data channel.
  const FRAME_EVERY_MS = 3000;
  const FRAME_MAX_SIDE = 640;
  const FRAME_MIN_SIDE = 160;
  const FRAME_QUALITIES = [0.7, 0.55, 0.4];
  // The largest data-channel message when the answer names none (RFC 8841).
  const DEFAULT_MESSAGE_MAX = 65536;
  const KEEP_FRAMES = 2;
  const FRAME_LABEL = "Camera view, for context only; not a request.";
  // A picture for the `camera` tool: the worker's cap (MAX_PICTURE), and how
  // long a camera that has just opened may take to show its first frame.
  const PICTURE_MAX = 65536;
  const LOOK_WAIT_MS = 3000;
  // GPT-Live answers what it cannot see itself unless told that its agent
  // can look: then it hands such questions over, and the agent's `camera`
  // tool takes the picture.
  const LIVE_CAMERA_NOTE =
    "This computer's camera is on. You cannot see it yourself, but your agent can: it has a camera tool that shows it " +
    "what the camera sees now. Whenever the person asks what you see, what colour or what thing is in front of you, or " +
    "shows you something, hand the question to your agent at once. Until its answer comes, say only that you are " +
    "looking: never name a colour or a thing it has not told you, and never say you cannot see.";
  // Likewise its gestures: GPT-Live waves "hello" in words unless told that
  // its agent can move the character.
  const LIVE_GESTURE_NOTE =
    "Background, not a request; do not answer it. You have a character on this computer's screen. You cannot move " +
    "it yourself, but your agent can: it has a " +
    "gesture tool that plays wave, nod, shake_head, thumbs_up, happy, sad, surprised or thinking on it. Whenever the " +
    "person asks you to wave, nod, shake your head, give a thumbs up or make any other gesture or face, hand the " +
    "request to your agent at once; saying hello is not waving. Then say a few words, and never say you cannot move.";
  let frameCount = 0; // item ids stay unique across calls
  let replyCount = 0;

  // ---- Subtitles ---------------------------------------------------------------

  // The strip's type: as large as fits two rows, down to the smallest, past
  // which the strip grows. No word is ever clipped.
  const SUBTITLE_PX = 30;
  const SUBTITLE_MIN_PX = 20;

  function fitSubtitle() {
    let size = SUBTITLE_PX;
    subtitle.style.fontSize = `${size}px`;
    // The strip's height less its 8px top and bottom padding, in rows.
    const rows = () => (subtitle.clientHeight - 16) / (size * 1.3);
    while (rows() > 2.2 && size > SUBTITLE_MIN_PX) {
      size -= 2;
      subtitle.style.fontSize = `${size}px`;
    }
  }

  let subtitleTimer = 0;
  function renderSubtitle() {
    clearTimeout(subtitleTimer);
    const view = captions.view();
    if (subtitle.textContent !== view.text) {
      subtitle.textContent = view.text;
      if (view.text) fitSubtitle();
    }
    subtitle.classList.toggle("shown", !!view.text);
    if (view.next !== null) subtitleTimer = setTimeout(renderSubtitle, Math.max(0, view.next - performance.now()));
  }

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

  // The microphone, and the camera when the setting is on. A blocked camera
  // leaves the call voice only.
  async function openMedia(c) {
    const audio = { echoCancellation: true, noiseSuppression: true, autoGainControl: true };
    if (c.camera) {
      try {
        return await navigator.mediaDevices.getUserMedia({
          audio,
          video: { width: { ideal: FRAME_MAX_SIDE }, height: { ideal: 480 }, facingMode: "user" },
        });
      } catch (err) {
        if (err && err.name === "NotAllowedError" && !c.closed) showNotice("Camera blocked");
        c.camera = false;
      }
    }
    try {
      return await navigator.mediaDevices.getUserMedia({ audio });
    } catch (err) {
      showNotice("Microphone blocked");
      throw err;
    }
  }

  async function startCall(session) {
    const c = {
      session,
      closed: false,
      camera,
      stills: cameraStills,
      mic: null,
      video: null,
      canvas: null,
      lastFrame: -Infinity,
      frames: [], // the ids of the frames still in the conversation
      framing: false, // a frame is being encoded
      reply: null, // GPT-Live: the droid's current reply (this page's id)
      pc: null,
      channel: null,
      audio: null,
      raf: 0,
      speaking: false,
      again: 0, // sends the speaking flag again while it is on
      since: 0,
      events: false, // the channel reports the droid's audio: it, not the level, sets the speaking flag
      hush: false, // cut off: the mouth stays closed until the next reply
      captioned: false, // the channel carries the droid's words
    };
    call = c;
    captions.reset();
    renderSubtitle();
    try {
      c.mic = await openMedia(c);
      // The worker ended the session while the user was asked for the mic.
      if (c.closed) return c.mic.getTracks().forEach((t) => t.stop());
      const cam = c.mic.getVideoTracks()[0];
      if (cam) {
        // Frames are drawn from this element when needed; it is never shown.
        c.video = document.createElement("video");
        c.video.muted = true;
        c.video.playsInline = true;
        c.video.srcObject = new MediaStream([cam]);
        c.video.play().catch(() => undefined);
      }
      const pc = new RTCPeerConnection();
      c.pc = pc;
      pc.ontrack = (e) => hear(c, e.streams[0] || new MediaStream([e.track]));
      pc.onconnectionstatechange = () => {
        if (pc.connectionState === "failed" || pc.connectionState === "closed") endCall(c, true);
      };
      // Only the voice goes over WebRTC; the camera is sent as still frames.
      for (const track of c.mic.getAudioTracks()) pc.addTrack(track, c.mic);
      c.channel = pc.createDataChannel("oai-events");
      c.channel.onmessage = (e) => realtimeEvent(c, e.data);
      c.channel.onopen = () => {
        // GPT-Live (no stills): only text context. The gestures always, the
        // camera only with a camera.
        if (c.stills || c.closed) return;
        const note = (text) => c.channel.send(JSON.stringify({ type: "session.context.append", content: [{ type: "input_text", text }] }));
        note(LIVE_GESTURE_NOTE);
        if (c.video) note(LIVE_CAMERA_NOTE);
      };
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
    clearInterval(c.again);
    try {
      c.mic?.getTracks().forEach((t) => t.stop());
      c.pc?.close();
      c.audio?.close();
    } catch {
      /* teardown is best effort */
    }
    if (c.video) c.video.srcObject = null;
    if (c.canvas) c.canvas.width = c.canvas.height = 0;
    c.video = c.canvas = null;
    voice.srcObject = null;
    setMouth(undefined, 0);
    captions.ended();
    renderSubtitle();
    renderCaption();
    if (report) post("/v1/ended");
  }

  // Whether the droid is audible, to the worker (its "speaking" state).
  // While it is, the flag is sent again every SPEAKING_AGAIN_MS: the worker
  // gives up on a voice it has had no news of for two minutes (a page that
  // went away), and a long reply is still news.
  function setSpeaking(c, on) {
    if (c.speaking === on) return;
    c.speaking = on;
    c.since = 0;
    clearInterval(c.again);
    if (on) c.again = setInterval(() => post("/v1/speaking", "1", "text/plain"), SPEAKING_AGAIN_MS);
    post("/v1/speaking", on ? "1" : "0", "text/plain");
  }

  // The server cut the droid off because the user talked over it (it
  // cancels the reply and clears its audio itself; no `response.cancel`
  // from here). The mouth closes, the cut reply's later lines never show,
  // and the worker hears the voice stop.
  function bargeIn(c, id) {
    captions.cut(id);
    // Until the next reply starts (only known when the channel reports the
    // droid's audio; otherwise the level closes the mouth as the voice stops).
    c.hush = c.events;
    setMouth("closed", 0);
    setSpeaking(c, false);
  }

  // One server event from the `oai-events` channel. Both the current and the
  // older (`response.audio_transcript.*`) names of the transcript events.
  function realtimeEvent(c, data) {
    if (c.closed || typeof data !== "string") return;
    let e;
    try {
      e = JSON.parse(data);
    } catch {
      return;
    }
    switch (e && e.type) {
      case "response.output_audio_transcript.delta":
      case "response.audio_transcript.delta":
        c.captioned = true;
        captions.delta(e.response_id || e.item_id, e.delta);
        break;
      case "response.output_audio_transcript.done":
      case "response.audio_transcript.done":
        c.captioned = true;
        captions.done(e.response_id || e.item_id, e.transcript);
        break;
      case "output_audio_buffer.started":
        c.events = true;
        c.hush = false;
        captions.started(e.response_id);
        setSpeaking(c, true);
        break;
      case "output_audio_buffer.stopped":
        c.events = true;
        captions.stopped(e.response_id);
        setSpeaking(c, false);
        break;
      // The server cut the reply off: it cleared the droid's audio, or
      // cancelled the response. Either may come; the second does nothing.
      case "output_audio_buffer.cleared":
        c.events = true;
        bargeIn(c, e.response_id);
        break;
      case "response.done":
        if (e.response && e.response.status === "cancelled") bargeIn(c, e.response.id);
        break;
      // The user started speaking. That alone cuts nothing: the server may
      // not cancel (a cough, `interrupt_response` off), and then the droid
      // talks on. Only with no audio events on the channel does the voice
      // level stand in for them.
      case "input_audio_buffer.speech_started":
        if (!c.events && c.speaking) bargeIn(c);
        sendFrame(c);
        break;
      // GPT-Live (`voice = "live"`, realtime v3): the droid's words arrive
      // as they are said, each piece its own item, and turns, not audio
      // buffers, mark who talks. A reply runs from its first piece (which
      // comes before its `turn.created`) to the assistant's `turn.done`,
      // which also ends a reply the user cut off: its words stop with its
      // voice. GPT-Live sends no barge-in event and takes no images.
      case "output_transcript.added":
        c.events = true;
        c.captioned = true;
        if (!c.reply) c.reply = `live_${++replyCount}`;
        captions.spoken(c.reply, e.item && e.item.text);
        setSpeaking(c, true);
        break;
      case "turn.done":
        if (e.turn && e.turn.role === "assistant" && c.reply) {
          captions.done(c.reply, e.turn.transcript);
          c.reply = null;
          setSpeaking(c, false);
        }
        break;
      default:
        return;
    }
    renderSubtitle();
    renderCaption();
  }

  // Shows the model what the camera sees now, as a user image item labelled
  // as context (as Echo does). At most one every FRAME_EVERY_MS; only the
  // newest KEEP_FRAMES stay in the conversation, because the model reads
  // (and bills) every image in it again at each reply. The frame is sent,
  // never kept here. One message must fit the data channel's largest
  // (`maxMessageSize`, 64 KiB when the answer names none), so a frame that
  // does not steps its quality down, then its size. The JPEG is encoded off
  // the page's thread (`toBlob`), so the call's events (a barge-in) are not
  // held up while it is made.
  async function sendFrame(c) {
    const v = c.video;
    if (!c.stills || c.framing || !v || !v.videoWidth || !c.channel || c.channel.readyState !== "open") return;
    const now = performance.now();
    if (now - c.lastFrame < FRAME_EVERY_MS) return;
    c.lastFrame = now;
    c.framing = true;
    try {
      const largest = c.pc && c.pc.sctp && c.pc.sctp.maxMessageSize;
      const limit = Number.isFinite(largest) && largest > 0 ? largest : DEFAULT_MESSAGE_MAX;
      const id = `droid_cam_${++frameCount}`;
      // The message less its image: the envelope and the data URL's prefix.
      const envelope = frameItem(id, "").length + JPEG_URL.length;
      c.canvas = c.canvas || document.createElement("canvas");
      // Start from the size that fitted last time: the camera's picture
      // changes little, and each try is an encode. Bytes, as the channel
      // counts them (the JSON is ASCII; base64 is 4/3).
      const fit = await encode(c, c.canvas, c.frameSide || FRAME_MAX_SIDE, (blob, side) => {
        const fits = envelope + 4 * Math.ceil(blob.size / 3) <= limit;
        if (fits) c.frameSide = side;
        return fits;
      });
      if (c.closed) return;
      if (!fit) {
        console.warn("droid: no camera frame fits the data channel");
        return;
      }
      const message = frameItem(id, await dataUrl(fit));
      if (c.closed || c.channel.readyState !== "open") return;
      c.channel.send(message);
      c.frames.push(id);
      while (c.frames.length > KEEP_FRAMES) {
        c.channel.send(JSON.stringify({ type: "conversation.item.delete", item_id: c.frames.shift() }));
      }
    } catch (err) {
      console.warn("droid: no camera frame:", err);
    } finally {
      c.framing = false;
    }
  }

  // The call's camera picture as a JPEG that `fits`: from `start` pixels on
  // its long side, each quality in turn, then smaller. Null when none fits
  // or the call closed.
  async function encode(c, canvas, start, fits) {
    const v = c.video;
    let side = Math.min(start, Math.max(v.videoWidth, v.videoHeight));
    while (side >= FRAME_MIN_SIDE) {
      if (c.closed || !c.video) return null;
      const scale = side / Math.max(v.videoWidth, v.videoHeight);
      canvas.width = Math.max(1, Math.round(v.videoWidth * scale));
      canvas.height = Math.max(1, Math.round(v.videoHeight * scale));
      canvas.getContext("2d").drawImage(v, 0, 0, canvas.width, canvas.height);
      for (const quality of FRAME_QUALITIES) {
        const blob = await jpeg(canvas, quality);
        if (c.closed) return null;
        if (blob && fits(blob, side)) return blob;
      }
      side = Math.floor(side * 0.75);
    }
    return null;
  }

  // Waits until the camera has shown a frame, for at most `ms`.
  function videoReady(v, ms) {
    if (v.videoWidth) return Promise.resolve();
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        v.removeEventListener("loadeddata", done);
        v.removeEventListener("resize", done);
        resolve();
      };
      const timer = setTimeout(done, ms);
      v.addEventListener("loadeddata", done);
      v.addEventListener("resize", done);
    });
  }

  // The `camera` tool's request `id` (a `look` event): what the call's camera
  // sees now, as a JPEG within the worker's cap, or "none" when no camera is
  // open (no call, the setting off, or the camera blocked or missing). The
  // picture is sent and dropped, never kept or logged.
  async function look(id) {
    if (!Number.isSafeInteger(id) || id < 0) return;
    const c = call;
    let picture = null;
    if (c && !c.closed && c.video) {
      const canvas = document.createElement("canvas");
      try {
        await videoReady(c.video, LOOK_WAIT_MS);
        if (!c.closed && c.video && c.video.videoWidth) {
          picture = await encode(c, canvas, FRAME_MAX_SIDE, (blob) => blob.size <= PICTURE_MAX);
        }
      } catch (err) {
        console.warn("droid: no camera picture:", err);
      } finally {
        canvas.width = canvas.height = 0;
      }
    }
    if (picture) post(`/v1/look/${id}`, picture, "image/jpeg");
    else post(`/v1/look/${id}/none`);
  }

  const JPEG_URL = "data:image/jpeg;base64,";

  function jpeg(canvas, quality) {
    return new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg", quality));
  }

  function dataUrl(blob) {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result));
      reader.onerror = () => reject(reader.error);
      reader.readAsDataURL(blob);
    });
  }

  // The user item that shows the model one frame.
  function frameItem(id, image) {
    return JSON.stringify({
      type: "conversation.item.create",
      item: {
        id,
        type: "message",
        role: "user",
        content: [
          { type: "input_text", text: FRAME_LABEL },
          { type: "input_image", image_url: image },
        ],
      },
    });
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
        const next = c.hush || smooth < HALF_AT ? "closed" : smooth < OPEN_AT ? "half" : "open";
        setMouth(next, c.hush ? 0 : Math.min(1, smooth / (OPEN_AT * 2)));
        speaking(c, rms >= SPEAK_AT, now);
      };
      c.raf = requestAnimationFrame(frame);
    } catch (err) {
      console.warn("droid: no voice analyser:", err);
    }
  }

  // Hysteresis: on after SPEAK_ON_MS above the threshold, off after
  // SPEAK_OFF_MS below it. Only while the channel has not reported the
  // droid's audio itself (`output_audio_buffer.*`), which is exact.
  function speaking(c, loud, now) {
    if (c.events) return;
    if (loud === c.speaking) {
      c.since = 0;
      return;
    }
    if (!c.since) c.since = now;
    if (now - c.since < (loud ? SPEAK_ON_MS : SPEAK_OFF_MS)) return;
    setSpeaking(c, loud);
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
    camera = frame.camera === true;
    cameraStills = camera && frame.camera_stills === true;
    setState(frame.state);
    caption = typeof frame.caption === "string" && frame.caption ? frame.caption : null;
    captionSpoken = frame.caption_spoken === true;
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
    events.addEventListener("gesture", (e) => {
      try {
        const g = JSON.parse(e.data);
        gesture(g.name, g.ms);
      } catch (err) {
        console.warn("droid: bad gesture:", err);
      }
    });
    events.addEventListener("look", (e) => {
      try {
        look(JSON.parse(e.data).id);
      } catch (err) {
        console.warn("droid: bad look request:", err);
      }
    });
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
