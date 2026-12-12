// The tray's window (see crates/portos-tray/src/page.rs): Port OS starting,
// the agents carousel, Codex, the camera and done. The tray pushes state with
// window.portosSetup(state); the page posts commands with window.ipc.
"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const send = (msg) => window.ipc.postMessage(JSON.stringify(msg));
  const VIEWS = ["setup", "agents", "boot"];
  const asked = new URLSearchParams(location.search).get("view");
  const view = VIEWS.includes(asked) ? asked : "setup";
  const SETUP = ["view-agents", "view-codex", "view-devices", "view-done"];
  const STAGES = ["daemon", "droid", "ready"];

  let step = 0; // the setup view's step, in SETUP
  let boot = { stage: "daemon" };
  let lastStage = "daemon"; // the step a failure happened in
  let ready = false;
  let login = null;
  let agents = [];
  let current = null; // the droid's agent now
  let index = -1; // the agent shown
  let choosing = false;

  // ---- Views ------------------------------------------------------------

  function show(section) {
    document.querySelectorAll("body > section").forEach((s) => s.classList.toggle("on", s.id === section));
  }

  function render() {
    const failed = boot.stage === "failed";
    document.body.classList.toggle("failed", failed);
    const starting = !ready || view === "boot";
    $("progress").hidden = starting || view !== "setup";
    $("footer").hidden = starting;
    if (starting) {
      $("title").textContent = "Port OS";
      $("subtitle").textContent = failed ? "Something went wrong while starting." : ready ? "Ready." : "Starting up. This takes a few seconds.";
      show("view-boot");
      return;
    }
    const agent = agents[index];
    const pick = agent ? (choosing ? `Setting up ${agent.name}...` : `Choose ${agent.name}`) : "Choose";
    if (view === "agents") {
      $("title").textContent = "Choose your agent";
      $("subtitle").textContent = "Who answers when you talk to Port OS.";
      show("view-agents");
      $("back").hidden = true;
      $("next").textContent = pick;
      $("next").disabled = !agent || !agent.installed || choosing;
      return;
    }
    $("title").textContent = "Set up Port OS";
    $("subtitle").textContent = "The droid answers when you talk to it, and when your agents finish.";
    show(SETUP[step]);
    document.querySelectorAll("#progress li").forEach((li, i) => li.classList.toggle("on", i <= step));
    $("back").hidden = step === 0;
    const onAgents = SETUP[step] === "view-agents";
    $("next").textContent = onAgents ? pick : step === SETUP.length - 1 ? "Finish" : "Next";
    $("next").disabled = onAgents && (!agent || !agent.installed || choosing);
  }

  function renderBoot() {
    const failed = boot.stage === "failed";
    const at = STAGES.indexOf(failed ? lastStage : boot.stage);
    document.querySelectorAll("#boot-steps li").forEach((li, i) => {
      li.className = i < at || boot.stage === "ready" ? "done" : i === at ? (failed ? "failed" : "active") : "";
      li.setAttribute("aria-current", i === at && !failed && boot.stage !== "ready" ? "step" : "false");
    });
    $("h-boot").textContent = failed ? "Port OS did not start" : boot.stage === "ready" ? "Port OS is ready" : "Starting Port OS";
    $("boot-error").hidden = !failed;
    if (failed) {
      $("boot-message").textContent = boot.message || "";
      $("boot-reason").textContent = boot.reason || "";
    }
  }

  // ---- The agents carousel ------------------------------------------------

  const stage = $("stage");
  const player = $("player");
  let character = null; // the VRM runtime's or the character pack's handle for the agent shown
  let face = null; // the droid's face, when it is shown
  let mounting = 0;
  let vrmScript = null;
  let packScript = null;

  function loadVrm() {
    vrmScript ??= new Promise((resolve) => {
      const s = document.createElement("script");
      s.src = "vrm.js";
      s.onload = () => resolve(!!window.echoVrm);
      s.onerror = () => resolve(false);
      document.head.appendChild(s);
    });
    return vrmScript;
  }

  // The droid's character pack loader (characters.js), for agents whose
  // character is a pack.
  function loadPacks() {
    packScript ??= new Promise((resolve) => {
      const s = document.createElement("script");
      s.src = "characters.js";
      s.onload = () => resolve(!!window.portosCharacters);
      s.onerror = () => resolve(false);
      document.head.appendChild(s);
    });
    return packScript;
  }

  function monogram(agent, note) {
    const box = document.createElement("div");
    box.className = "monogram";
    const letter = document.createElement("span");
    letter.textContent = agent.name.slice(0, 1);
    box.append(letter);
    if (note) {
      const p = document.createElement("p");
      p.className = "note";
      p.style.cssText = "position:absolute;bottom:8px;margin:0";
      p.textContent = note;
      box.append(p);
    }
    return box;
  }

  function droidFace() {
    const box = document.createElement("div");
    box.className = "face";
    box.innerHTML = '<div class="screen"><span class="eye"></span><span class="eye"></span></div>';
    return box;
  }

  // Shows `agent` on the stage: its VRM or character pack, live, as the
  // droid will draw it; the droid's face; or its initial when the character
  // cannot be shown.
  async function mount(agent) {
    const seq = ++mounting;
    character?.dispose();
    character = null;
    face = null;
    stage.replaceChildren();
    delete stage.dataset.ready;
    if (!agent.model) {
      face = droidFace();
      stage.append(face);
      return;
    }
    if (!agent.installed) {
      stage.append(monogram(agent, "Not installed with this copy of Port OS"));
      return;
    }
    const loading = document.createElement("div");
    loading.className = "loading";
    loading.textContent = `Loading ${agent.name}...`;
    stage.append(loading);
    const pack = agent.format === "character";
    if (!(await (pack ? loadPacks() : loadVrm())) || seq !== mounting) {
      if (seq === mounting) loading.replaceWith(monogram(agent));
      return;
    }
    let dead = false;
    const view = document.createElement("div");
    view.className = "view";
    stage.append(view);
    if (pack) return mountPack(agent, seq, view, loading);
    const handle = window.echoVrm.mount({
      stage: view,
      model: agent.model,
      emote: (name) => `agents/emotes/${encodeURIComponent(name)}`,
      seed: 7,
      ready: () => {
        if (seq !== mounting || dead) return;
        loading.remove();
        stage.dataset.ready = agent.id;
      },
      failed: () => {
        dead = true;
        if (seq === mounting) loading.replaceWith(monogram(agent));
      },
    });
    if (seq !== mounting) return handle.dispose();
    character = dead ? null : handle;
    character?.state("idle");
  }

  async function mountPack(agent, seq, view, loading) {
    const base = agent.model.slice(0, agent.model.lastIndexOf("/") + 1);
    let dead = false;
    const failed = () => {
      dead = true;
      if (seq === mounting) {
        view.remove();
        loading.replaceWith(monogram(agent));
      }
    };
    let handle;
    try {
      handle = await window.portosCharacters.load({
        stage: view,
        file: (path) => base + path.split("/").map(encodeURIComponent).join("/"),
        ready: () => {
          if (seq !== mounting || dead) return;
          loading.remove();
          stage.dataset.ready = agent.id;
        },
        failed,
      });
    } catch {
      return failed();
    }
    if (seq !== mounting) return handle.dispose();
    character = dead ? null : handle;
    character?.state("idle");
  }

  function go(i) {
    if (!agents.length) return;
    const next = (i + agents.length) % agents.length;
    if (next === index) return;
    index = next;
    stop();
    renderAgent(true);
    render();
  }

  function renderAgent(remount) {
    const agent = agents[index];
    if (!agent) return;
    $("agent-name").textContent = agent.name;
    $("agent-about").textContent = agent.about;
    $("agent-current").hidden = agent.id !== current;
    $("agent-voice").textContent = `Hear ${agent.name}:`;
    $("slide").setAttribute("aria-label", `${agent.name}, ${index + 1} of ${agents.length}`);
    $("agents-live").textContent = `${agent.name}, ${index + 1} of ${agents.length}. ${agent.about}${agent.id === current ? " Your agent now." : ""}`;
    const dots = $("dots");
    dots.replaceChildren(
      ...agents.map((a, i) => {
        const b = document.createElement("button");
        b.setAttribute("role", "tab");
        b.setAttribute("aria-selected", String(i === index));
        b.setAttribute("aria-controls", "slide");
        b.setAttribute("aria-label", a.name);
        b.tabIndex = i === index ? 0 : -1;
        b.onclick = () => go(i);
        return b;
      }),
    );
    const lines = $("lines");
    lines.replaceChildren(
      ...agent.lines.map((line, i) => {
        const li = document.createElement("li");
        const b = document.createElement("button");
        b.className = "play";
        const icon = document.createElement("span");
        icon.className = "icon";
        icon.setAttribute("aria-hidden", "true");
        const text = document.createElement("span");
        text.textContent = line.text;
        b.append(icon, text);
        if (line.clip) {
          b.dataset.clip = line.clip;
          b.setAttribute("aria-pressed", "false");
          b.setAttribute("aria-label", `Play ${agent.name} saying: ${line.text}`);
          icon.textContent = "▶";
          b.onclick = () => play(i, b);
        } else {
          // Not recorded yet: the line, without a sample to play.
          b.disabled = true;
          b.title = "No recording yet";
          b.setAttribute("aria-label", `${agent.name} says: ${line.text} (no recording yet)`);
          icon.textContent = "…";
        }
        li.append(b);
        return li;
      }),
    );
    if (remount) mount(agent);
  }

  $("prev").onclick = () => go(index - 1);
  $("next-agent").onclick = () => go(index + 1);
  $("carousel").addEventListener("keydown", (e) => {
    const to = { ArrowLeft: index - 1, ArrowRight: index + 1, Home: 0, End: agents.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    go(to);
  });
  $("dots").addEventListener("keydown", (e) => {
    const to = { ArrowLeft: index - 1, ArrowRight: index + 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    go(to);
    $("dots").querySelector('[aria-selected="true"]')?.focus();
  });

  // ---- Voice samples: played in the agent's voice, its mouth moving -------

  let audio = null; // {ctx, analyser, buf}
  let frame = 0;
  let playing = null; // the line's button

  function meter() {
    if (audio !== null) return audio;
    try {
      const ctx = new AudioContext();
      const analyser = ctx.createAnalyser();
      analyser.fftSize = 1024;
      ctx.createMediaElementSource(player).connect(analyser);
      analyser.connect(ctx.destination);
      audio = { ctx, analyser, buf: new Float32Array(analyser.fftSize) };
    } catch {
      audio = false; // plays without moving the mouth
    }
    return audio;
  }

  function tick() {
    if (audio) {
      audio.analyser.getFloatTimeDomainData(audio.buf);
      let sum = 0;
      for (const v of audio.buf) sum += v * v;
      const level = Math.min(1, Math.sqrt(sum / audio.buf.length) * 6);
      character?.mouth(level > 0.45 ? "open" : level > 0.15 ? "half" : "closed");
      character?.level?.(level);
      face?.style.setProperty("--level", level.toFixed(2));
    }
    frame = requestAnimationFrame(tick);
  }

  function play(i, button) {
    if (playing === button && !player.paused) {
      player.pause();
      return;
    }
    stop();
    playing = button;
    player.src = agents[index].lines[i].clip;
    const m = meter();
    if (m) m.ctx.resume();
    player.play().catch((e) => {
      $("agents-error").textContent = `This sample cannot play here: ${e.message}`;
    });
  }

  function stop() {
    if (!player.paused) player.pause();
    ended();
  }

  function ended() {
    cancelAnimationFrame(frame);
    character?.mouth("closed");
    character?.level?.(0);
    character?.state("idle");
    face?.style.setProperty("--level", "0");
    playing?.setAttribute("aria-pressed", "false");
    playing = null;
  }

  player.addEventListener("playing", () => {
    if (!playing) return;
    playing.setAttribute("aria-pressed", "true");
    playing.dataset.played = "true";
    character?.state("speaking");
    cancelAnimationFrame(frame);
    tick();
  });
  player.addEventListener("pause", ended);
  player.addEventListener("ended", ended);

  // ---- From the tray -------------------------------------------------------

  function setAgents(a) {
    const first = index < 0;
    agents = a.list || [];
    current = a.current ?? null;
    if (first) {
      index = Math.max(0, agents.findIndex((x) => x.id === current));
      renderAgent(true);
    } else {
      renderAgent(false);
    }
    if (a.error) {
      choosing = false;
      $("agents-error").textContent = a.error.message;
    }
    if (a.chosen) {
      choosing = false;
      const chosen = agents.find((x) => x.id === a.chosen);
      $("agents-live").textContent = `${chosen ? chosen.name : a.chosen} is your agent now.`;
      if (view === "agents") send({ cmd: "done" });
      else if (SETUP[step] === "view-agents") step += 1;
    }
  }

  // Called by the tray (see page.rs).
  window.portosSetup = (state) => {
    if (state.boot) {
      boot = state.boot;
      if (STAGES.includes(boot.stage) && boot.stage !== "ready") lastStage = boot.stage;
      ready = boot.stage === "ready";
      renderBoot();
    }
    if (state.codex) {
      const c = state.codex;
      const dot = { "signed-in": "ok", missing: "bad", error: "bad" }[c.state] || "wait";
      $("codex-dot").className = "dot " + dot;
      $("codex-message").textContent = c.message;
      login = c.login;
      $("codex-login").hidden = !login;
      if (login) $("codex-code").textContent = login.code;
    }
    if (typeof state.camera === "boolean") $("camera").checked = state.camera;
    if (typeof state.droid === "boolean") $("camera").disabled = !state.droid;
    if ("cameraError" in state) $("camera-error").textContent = state.cameraError || "";
    if (state.agents) setAgents(state.agents);
    render();
  };

  // ---- To the tray ---------------------------------------------------------

  $("boot-retry").onclick = () => {
    boot = { stage: "daemon" };
    lastStage = "daemon";
    renderBoot();
    render();
    send({ cmd: "retry" });
  };
  $("codex-refresh").onclick = () => {
    $("codex-message").textContent = "Checking Codex...";
    send({ cmd: "refresh" });
  };
  $("codex-droid").onclick = () => send({ cmd: "open-droid" });
  $("codex-link").onclick = () => login && send({ cmd: "open-url", url: login.url });
  $("camera").onchange = (e) => {
    $("camera-error").textContent = "";
    send({ cmd: "camera", on: e.target.checked });
  };
  $("back").onclick = () => {
    step = Math.max(0, step - 1);
    render();
  };
  $("next").onclick = () => {
    const onAgents = view === "agents" || SETUP[step] === "view-agents";
    if (onAgents) {
      const agent = agents[index];
      if (!agent || choosing) return;
      stop();
      choosing = true;
      $("agents-error").textContent = "";
      render();
      send({ cmd: "choose", agent: agent.id });
      return;
    }
    if (step === SETUP.length - 1) send({ cmd: "done" });
    else {
      step += 1;
      render();
    }
  };

  renderBoot();
  render();
  send({ cmd: "refresh" });
})();
