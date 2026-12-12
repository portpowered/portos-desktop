// A probe for a character's canvas, for the droid window's resize tests
// (browser::CANVAS_PROBE). Setting a canvas's size clears it; a character
// that draws again only at its next frame leaves the window blank for a
// frame or more: the character flickers while the window is dragged.
//
// `__canvasProbe.watch(canvas)` looks at the canvas at the end of every
// frame in which its size changed (a ResizeObserver made after the
// character's own runs after them, before the frame is painted) and keeps
// what it holds in `samples`. `__canvasProbe.next(canvas)` is what the
// next frame of a VRM character (vrm.js counts them in `data-frames`)
// holds, read as it is drawn.
//
// What the canvas holds, in the part of it inside the window: `drawn`
// pixels (not transparent), and the boxes of the red and blue ones (the
// tests' VRM figure's head and torso) in CSS pixels from the window's
// top-left, with their counts.
"use strict";
(() => {
  const probe = (window.__canvasProbe = { samples: [] });

  function pixels(canvas) {
    const w = canvas.width;
    const h = canvas.height;
    const gl = canvas.getContext("webgl2") || canvas.getContext("webgl");
    if (gl) {
      const data = new Uint8Array(w * h * 4);
      gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, data);
      return { data, flipped: true };
    }
    return { data: canvas.getContext("2d").getImageData(0, 0, w, h).data, flipped: false };
  }

  function look(canvas) {
    const w = canvas.width;
    const h = canvas.height;
    const rect = canvas.getBoundingClientRect();
    const k = w / Math.max(1, rect.width);
    const { data, flipped } = pixels(canvas);
    const box = () => ({ count: 0, top: Infinity, bottom: -Infinity, left: Infinity, right: -Infinity });
    const red = box();
    const blue = box();
    let drawn = 0;
    let shown = 0;
    // Only the rows and columns inside the window.
    const y0 = Math.max(0, Math.floor(-rect.top * k));
    const y1 = Math.min(h, Math.ceil((innerHeight - rect.top) * k));
    const x0 = Math.max(0, Math.floor(-rect.left * k));
    const x1 = Math.min(w, Math.ceil((innerWidth - rect.left) * k));
    for (let y = y0; y < y1; y++) {
      const row = flipped ? h - 1 - y : y;
      for (let x = x0; x < x1; x++) {
        const i = (row * w + x) * 4;
        shown++;
        if (data[i + 3] === 0) continue;
        drawn++;
        const [r, g, b] = [data[i], data[i + 1], data[i + 2]];
        const which = r > 150 && g < 90 && b < 90 ? red : b > 150 && r < 90 && g < 90 ? blue : null;
        if (!which) continue;
        which.count++;
        const cx = rect.left + x / k;
        const cy = rect.top + y / k;
        which.top = Math.min(which.top, cy);
        which.bottom = Math.max(which.bottom, cy + 1 / k);
        which.left = Math.min(which.left, cx);
        which.right = Math.max(which.right, cx + 1 / k);
      }
    }
    const out = (b) => (b.count ? b : { count: 0 });
    return { window: [innerWidth, innerHeight], canvas: [w, h], shown, drawn, red: out(red), blue: out(blue) };
  }

  probe.look = look;

  probe.watch = (canvas) => {
    let size = [canvas.width, canvas.height];
    new ResizeObserver(() => {
      if (canvas.width === size[0] && canvas.height === size[1]) return;
      size = [canvas.width, canvas.height];
      probe.samples.push(look(canvas));
    }).observe(canvas);
    return true;
  };

  probe.next = (canvas) =>
    new Promise((resolve) => {
      const seen = new MutationObserver(() => {
        seen.disconnect();
        resolve(look(canvas));
      });
      seen.observe(canvas, { attributes: true, attributeFilter: ["data-frames"] });
    });
})();
