// A fake "script" character pack, for the tests (docs/reference/character-pack.md):
// it draws a box, reads its look from an asset, and keeps what the page asks
// of it in `window.fakeCharacter`. A look with `fail` fails, as a broken pack.
// `fit` is the page's framing of it for the stage's size, at each resize.
"use strict";
(() => {
  window.portosCharacter.define({
    interface: 1,
    mount(o) {
      const log = (window.fakeCharacter = {
        mounted: true,
        reducedMotion: o.reducedMotion,
        frame: o.manifest.frame,
        states: [],
        gestures: [],
        mouth: 0,
        loudest: 0,
        mouthSamples: 0,
        resized: 0,
        fit: null,
        size: null,
        ready: false,
        destroyed: false,
      });
      const box = document.createElement("div");
      box.className = "fake-character";
      box.style.cssText = "position:absolute;inset:12%;border-radius:24px;background:#888";
      o.stage.appendChild(box);
      fetch(o.asset("look.json"))
        .then((r) => r.json())
        .then((look) => {
          if (look.fail) throw new Error(look.fail);
          box.style.background = look.colour;
          log.ready = true;
          o.ready();
        })
        .catch((e) => o.failed(e.message));
      return {
        setState(animation, options) {
          log.states.push({ animation, via: (options && options.via) || null });
        },
        setMouth(level) {
          log.mouth = level;
          log.loudest = Math.max(log.loudest, level);
          log.mouthSamples++;
        },
        gesture(animation) {
          log.gestures.push(animation);
          return true;
        },
        resize() {
          log.resized++;
          log.size = [o.stage.clientWidth, o.stage.clientHeight];
          log.fit = o.fit ? o.fit(o.stage.clientWidth, o.stage.clientHeight) : null;
        },
        setReducedMotion(on) {
          log.reducedMotion = on;
        },
        destroy() {
          log.destroyed = true;
          box.remove();
        },
      };
    },
  });
})();
