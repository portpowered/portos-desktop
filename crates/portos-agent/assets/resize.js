// The droid window's size. `portos-avatar` adds this to the avatar page, as
// it adds the frame (window.js); a browser tab showing the page has neither.
// The window is borderless and the OS does not resize it, so:
//
// - The grips in the bottom-left and bottom-right corners scale it: the
//   window keeps its shape, so the character grows or shrinks with the same
//   framing (the image editor's and picture-in-picture's corners).
// - The handle on the bottom edge frames the character: the width (the
//   character's scale) stays and the height shows more or less of the body,
//   from the head down to where the figure ends.
// - Ctrl+scroll (a trackpad pinch) and Ctrl+= / Ctrl+- scale it too, and
//   Ctrl+0 puts back the first size, 360 x 480.
//
// The page works out the size and the window applies it, clamped to its
// limits (portos_agent::window_size), through `window.ipc`:
// "size:se:<w>:<h>" and "size:sw:<w>:<h>" (a corner, the other top corner
// staying), "size:s:<h>" (the bottom edge), "size:end" (a drag or scroll
// ended: remember the size), "zoom:in", "zoom:out", "zoom:reset" and
// "zoom:<factor>". A character pack's framing (characters.js's
// `portos-character-framing` event) becomes "aspect:<min>:<max>", the
// window's shapes from the character's chin to where it ends; "aspect:"
// when there is none.
//
// The grips are for the mouse and hidden from screen readers; the keyboard
// has the shortcuts. A press on a grip is not a window drag and does not
// wake the droid.
// Plain ES2020, no build step.
"use strict";
(() => {
  // The corner grips' hit area (px), and the bottom handle's.
  const CORNER = 16;
  const EDGE_WIDTH = 64;
  const EDGE_HEIGHT = 10;
  // Ctrl+scroll: the factor for one wheel notch (deltaY 100) is e^(100/WHEEL).
  const WHEEL = 1000;
  // A scroll that has stopped this long is over, and the size remembered.
  const SCROLL_END_MS = 400;

  const STYLE = `
.droid-grip {
  position: fixed; z-index: 2147483646; bottom: 0; box-sizing: border-box; touch-action: none;
  -webkit-app-region: no-drag; user-select: none; opacity: 0.45; transition: opacity 150ms ease;
}
.droid-grip:hover, .droid-grip.held { opacity: 1; }
.droid-grip.se, .droid-grip.sw { width: ${CORNER}px; height: ${CORNER}px; }
.droid-grip.se { right: 0; cursor: nwse-resize; }
.droid-grip.sw { left: 0; cursor: nesw-resize; }
.droid-grip.se::before, .droid-grip.sw::before {
  content: ""; position: absolute; inset: 3px;
  background: linear-gradient(var(--grip-angle), transparent 0 46%, rgb(250 250 250 / 0.9) 46% 54%, transparent 54% 70%,
    rgb(250 250 250 / 0.9) 70% 78%, transparent 78%);
  filter: drop-shadow(0 0 1px rgb(0 0 0 / 0.8));
}
.droid-grip.se::before { --grip-angle: 135deg; }
.droid-grip.sw::before { --grip-angle: 225deg; }
.droid-grip.s { left: 50%; width: ${EDGE_WIDTH}px; height: ${EDGE_HEIGHT}px; margin-left: -${EDGE_WIDTH / 2}px; cursor: ns-resize; }
.droid-grip.s::before {
  content: ""; position: absolute; left: 50%; bottom: 3px; width: 32px; height: 3px; margin-left: -16px; border-radius: 2px;
  background: rgb(250 250 250 / 0.9); box-shadow: 0 0 2px rgb(0 0 0 / 0.8);
}
@media (prefers-reduced-motion: reduce) { .droid-grip { transition: none; } }
`;

  const send = (message) => {
    if (window.ipc) window.ipc.postMessage(message);
  };
  const px = (n) => String(Math.round(n * 100) / 100);

  // One grip: a press holds the pointer and every frame sends the size the
  // drag asks for; the release sends the last one and "size:end".
  function grip(dir) {
    const g = document.createElement("div");
    g.className = `droid-grip ${dir}`;
    g.dataset.dir = dir;
    g.setAttribute("aria-hidden", "true");
    let drag = null;
    let frame = 0;
    let pending = null;
    const flush = () => {
      frame = 0;
      if (pending) send(pending);
      pending = null;
    };
    const ask = (message) => {
      pending = message;
      if (!frame) frame = requestAnimationFrame(flush);
    };
    g.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      e.stopPropagation();
      try {
        g.setPointerCapture(e.pointerId);
      } catch {
        /* a synthetic event has no pointer to hold */
      }
      drag = { id: e.pointerId, x: e.screenX, y: e.screenY, w: window.innerWidth, h: window.innerHeight };
      g.classList.add("held");
    });
    g.addEventListener("pointermove", (e) => {
      if (!drag || e.pointerId !== drag.id) return;
      const dx = (e.screenX - drag.x) * (dir === "sw" ? -1 : 1);
      const dy = e.screenY - drag.y;
      if (dir === "s") {
        ask(`size:s:${px(drag.h + dy)}`);
      } else {
        // A corner keeps the shape: the pointer's move along the window's
        // diagonal sets the scale.
        const f = 1 + (dx * drag.w + dy * drag.h) / (drag.w * drag.w + drag.h * drag.h);
        ask(`size:${dir}:${px(drag.w * f)}:${px(drag.h * f)}`);
      }
    });
    const end = (e) => {
      if (!drag || e.pointerId !== drag.id) return;
      drag = null;
      g.classList.remove("held");
      if (frame) cancelAnimationFrame(frame);
      flush();
      send("size:end");
    };
    g.addEventListener("pointerup", end);
    g.addEventListener("pointercancel", end);
    // A press on a grip is not a window drag (window.js), and a click on it
    // does not reach the character (which wakes the droid).
    for (const type of ["mousedown", "click", "dblclick"]) {
      g.addEventListener(type, (e) => {
        e.preventDefault();
        e.stopPropagation();
      });
    }
    return g;
  }

  // Ctrl+scroll and a pinch (which arrives as Ctrl+wheel): a factor per
  // frame, the size remembered once the scroll stops.
  let zoom = 1;
  let zoomFrame = 0;
  let zoomEnd = 0;
  function onWheel(e) {
    if (!e.ctrlKey) return;
    e.preventDefault();
    const unit = e.deltaMode === 1 ? 33 : e.deltaMode === 2 ? 400 : 1;
    zoom *= Math.exp((-e.deltaY * unit) / WHEEL);
    if (!zoomFrame) {
      zoomFrame = requestAnimationFrame(() => {
        zoomFrame = 0;
        if (Math.abs(zoom - 1) > 1e-4) send(`zoom:${zoom.toFixed(4)}`);
        zoom = 1;
      });
    }
    clearTimeout(zoomEnd);
    zoomEnd = setTimeout(() => send("size:end"), SCROLL_END_MS);
  }

  function onKey(e) {
    if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
    const message = { "=": "zoom:in", "+": "zoom:in", "-": "zoom:out", _: "zoom:out", 0: "zoom:reset" }[e.key];
    if (!message) return;
    e.preventDefault();
    e.stopPropagation();
    send(message);
  }

  // A move to a monitor with another scale changes the pixel ratio but not
  // the page's size: tell the character, as a resize does, so it redraws
  // sharp (characters.js calls its resize()).
  function watchScale() {
    if (!window.matchMedia) return;
    const q = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
    const changed = () => {
      q.removeEventListener("change", changed);
      window.dispatchEvent(new Event("resize"));
      watchScale();
    };
    q.addEventListener("change", changed);
  }

  // The character's shapes, from its framing (characters.js).
  document.addEventListener("portos-character-framing", (e) => {
    const f = e.detail;
    if (f && Number.isFinite(f.min) && Number.isFinite(f.max)) send(`aspect:${f.min.toFixed(4)}:${f.max.toFixed(4)}`);
    else send("aspect:");
  });

  function add() {
    if (document.getElementById("droid-grips")) return;
    const style = document.createElement("style");
    style.id = "droid-grips";
    style.textContent = STYLE;
    document.head.appendChild(style);
    for (const dir of ["sw", "s", "se"]) document.body.appendChild(grip(dir));
    window.addEventListener("wheel", onWheel, { passive: false, capture: true });
    window.addEventListener("keydown", onKey, true);
    watchScale();
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", add);
  else add();
})();
