// Tests for resize.js, run in headless Chrome by tests/window_resize.rs (no
// Node needed). Evaluated after the page's stage, a recording `window.ipc`,
// window.js and resize.js, in a 360 x 480 viewport; the value of the last
// expression is the list of failures, empty when all pass.
(async () => {
  const failures = [];
  const eq = (name, got, want) => {
    const g = JSON.stringify(got);
    const w = JSON.stringify(want);
    if (g !== w) failures.push(`${name}: got ${g}, want ${w}`);
  };
  const ok = (name, cond, detail) => {
    if (!cond) failures.push(`${name}${detail === undefined ? "" : `: ${JSON.stringify(detail)}`}`);
  };
  const sent = () => window.__sent.splice(0);
  // Waits for `cond` (the grips send once per animation frame), up to 2 s.
  const until = async (name, cond) => {
    const deadline = performance.now() + 2000;
    while (!cond()) {
      if (performance.now() > deadline) {
        failures.push(`timed out waiting for ${name}`);
        return false;
      }
      await new Promise((r) => setTimeout(r, 5));
    }
    return true;
  };
  const pointer = (el, type, x, y, extra = {}) =>
    el.dispatchEvent(
      new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 7, button: 0, buttons: 1, screenX: x, screenY: y, ...extra }),
    );
  const parse = (m) => m.split(":").map((p) => (Number.isNaN(Number(p)) || p === "" ? p : Number(p)));

  const W = innerWidth;
  const H = innerHeight;
  eq("the viewport", [W, H], [360, 480]);
  const grips = Object.fromEntries([...document.querySelectorAll(".droid-grip")].map((g) => [g.dataset.dir, g]));
  eq("three grips", Object.keys(grips).sort(), ["s", "se", "sw"]);
  if (!grips.se || !grips.sw || !grips.s) return failures;

  // ---- Where they are, and what they look like ---------------------------

  const rect = (g) => g.getBoundingClientRect();
  const r = { se: rect(grips.se), sw: rect(grips.sw), s: rect(grips.s) };
  eq("bottom-right: 16 px in the corner", [r.se.right, r.se.bottom, r.se.width, r.se.height], [W, H, 16, 16]);
  eq("bottom-left: 16 px in the corner", [r.sw.left, r.sw.bottom, r.sw.width, r.sw.height], [0, H, 16, 16]);
  eq("the bottom handle: centred on the bottom edge", [r.s.left + r.s.width / 2, r.s.bottom, r.s.height], [W / 2, H, 10]);
  eq(
    "the resize cursors",
    ["se", "sw", "s"].map((d) => getComputedStyle(grips[d]).cursor),
    ["nwse-resize", "nesw-resize", "ns-resize"],
  );
  for (const d of ["se", "sw", "s"]) {
    eq(`${d}: hidden from screen readers`, grips[d].getAttribute("aria-hidden"), "true");
    eq(`${d}: on top`, document.elementFromPoint(r[d].left + r[d].width / 2, r[d].top + r[d].height / 2), grips[d]);
    const o = Number(getComputedStyle(grips[d]).opacity);
    ok(`${d}: visible but subtle`, o > 0.2 && o < 0.8, o);
    ok(`${d}: draws a glyph`, getComputedStyle(grips[d], "::before").content !== "none");
  }
  eq("the character's middle is still the stage", document.elementFromPoint(W / 2, H / 2).id, "stage");
  eq("just above the handle is the stage", document.elementFromPoint(W / 2, H - 12).id, "stage");

  // ---- A press is not a drag, and does not wake the droid ------------------

  let talked = 0;
  document.getElementById("stage").addEventListener("click", () => talked++);
  sent();
  for (const d of ["se", "sw", "s"]) {
    grips[d].dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0 }));
    grips[d].dispatchEvent(new MouseEvent("mouseup", { bubbles: true, cancelable: true, button: 0 }));
    grips[d].click();
  }
  eq("pressing a grip does not drag the window", sent(), []);
  eq("clicking a grip does not reach the character", talked, 0);

  // ---- Corners scale, keeping the shape -------------------------------------

  pointer(grips.se, "pointerdown", 1000, 800);
  pointer(grips.se, "pointermove", 1036, 848);
  await until("the bottom-right drag", () => window.__sent.length > 0);
  let m = sent();
  eq("one message a frame", m.length, 1);
  let [kind, dir, w, h] = parse(m[0] || "");
  eq("bottom-right: a scale anchored at the top-left", [kind, dir], ["size", "se"]);
  ok("bigger", w > W && h > H, [w, h]);
  ok("the same shape", Math.abs(h / w - H / W) < 0.01, [w, h]);
  pointer(grips.se, "pointerup", 1036, 848);
  eq("the release says the drag ended", sent().slice(-1), ["size:end"]);
  pointer(grips.se, "pointermove", 1100, 900);
  await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  eq("no drag after the release", sent(), []);

  // Bottom-left: moving left and down grows it, the top-right staying.
  pointer(grips.sw, "pointerdown", 500, 500);
  pointer(grips.sw, "pointermove", 470, 540);
  await until("the bottom-left drag", () => window.__sent.length > 0);
  [kind, dir, w, h] = parse(sent()[0] || "");
  eq("bottom-left: a scale anchored at the top-right", [kind, dir], ["size", "sw"]);
  ok("bigger to the left", w > W && Math.abs(h / w - H / W) < 0.01, [w, h]);
  pointer(grips.sw, "pointermove", 560, 430);
  await until("the bottom-left drag inwards", () => window.__sent.length > 0);
  [kind, dir, w, h] = parse(sent()[0] || "");
  ok("smaller to the right and up, the same shape", w < W && Math.abs(h / w - H / W) < 0.01, [w, h]);
  pointer(grips.sw, "pointercancel", 560, 430);
  eq("a cancelled drag ends too", sent().slice(-1), ["size:end"]);

  // ---- The bottom edge frames: only the height ---------------------------------

  pointer(grips.s, "pointerdown", 300, 600);
  pointer(grips.s, "pointermove", 340, 720);
  await until("the bottom drag", () => window.__sent.length > 0);
  eq("down shows more of the body, at the same width", sent(), [`size:s:${H + 120}`]);
  pointer(grips.s, "pointermove", 280, 500);
  await until("the bottom drag up", () => window.__sent.length > 0);
  eq("up shows less", sent(), [`size:s:${H - 100}`]);
  pointer(grips.s, "pointerup", 280, 500);
  eq("released", sent(), ["size:end"]);

  // Only the left button holds a grip.
  pointer(grips.se, "pointerdown", 10, 10, { button: 2, buttons: 2 });
  pointer(grips.se, "pointermove", 90, 90, { buttons: 2 });
  await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  eq("the right button does nothing", sent(), []);

  // ---- The keyboard and Ctrl+scroll ------------------------------------------------

  const key = (k, mods = { ctrlKey: true }) => {
    const e = new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true, ...mods });
    document.body.dispatchEvent(e);
    return e.defaultPrevented;
  };
  ok("Ctrl+= is taken from the webview's zoom", key("="));
  key("+");
  key("-");
  key("0");
  eq("Ctrl+= and Ctrl++ scale up, Ctrl+- down, Ctrl+0 resets", sent(), ["zoom:in", "zoom:in", "zoom:out", "zoom:reset"]);
  key("=", {});
  key("0", { ctrlKey: true, altKey: true });
  key("a");
  eq("other keys are the page's", sent(), []);

  const wheel = (deltaY, ctrlKey) => {
    const e = new WheelEvent("wheel", { deltaY, ctrlKey, bubbles: true, cancelable: true });
    document.getElementById("stage").dispatchEvent(e);
    return e.defaultPrevented;
  };
  ok("a plain scroll is the page's", !wheel(-100, false));
  ok("Ctrl+scroll is taken", wheel(-100, true));
  await until("Ctrl+scroll's zoom", () => window.__sent.length > 0);
  [kind, w] = parse(sent()[0] || "");
  ok("scrolling up scales up", kind === "zoom" && w > 1.05 && w < 1.2, [kind, w]);
  await until("the scroll's end", () => window.__sent.includes("size:end"));
  eq("then the size is remembered", sent(), ["size:end"]);
  wheel(30, true);
  await until("the pinch", () => window.__sent.length > 0);
  [kind, w] = parse(sent()[0] || "");
  ok("pinching in scales down", kind === "zoom" && w < 1 && w > 0.9, [kind, w]);
  await until("the pinch's end", () => window.__sent.includes("size:end"));
  sent();

  // ---- The character's framing ----------------------------------------------------

  document.dispatchEvent(new CustomEvent("portos-character-framing", { detail: { min: 0.859, max: 1.8184 } }));
  document.dispatchEvent(new CustomEvent("portos-character-framing", { detail: null }));
  eq("a pack's shapes, then none", sent(), ["aspect:0.8590:1.8184", "aspect:"]);

  // ---- Added once ---------------------------------------------------------------------

  eq("one set of grips", document.querySelectorAll(".droid-grip").length, 3);

  return failures;
})();
